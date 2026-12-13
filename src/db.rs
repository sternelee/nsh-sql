//! The connection pools, their per-URL cache, and the queries.
//!
//! Portions adapted from `tauri-plugin-sql` (MIT OR Apache-2.0),
//! Copyright 2019-2023 Tauri Programme within The Commons Conservancy.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use nsh_core::JsonValue;

use crate::error::{Error, redact};
use crate::js::ExecuteResult;

#[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
use sqlx::{Column as _, Row as _};

/// A pool per driver. The cache below holds one per URL, as
/// `tauri-plugin-sql`'s `DbInstances` does, and every handle of a URL runs
/// its queries on the pool the last `Database.load` of that URL opened.
#[derive(Clone)]
pub(crate) enum DbPool {
    #[cfg(feature = "sqlite")]
    Sqlite(sqlx::SqlitePool),
    #[cfg(feature = "mysql")]
    MySql(sqlx::MySqlPool),
    #[cfg(feature = "postgres")]
    Postgres(sqlx::PgPool),
    #[cfg(not(any(feature = "sqlite", feature = "mysql", feature = "postgres")))]
    None,
}

/// Every pool by the URL it was opened for, as `tauri-plugin-sql` keeps its
/// instances.
fn pools() -> &'static Mutex<HashMap<String, DbPool>> {
    static POOLS: OnceLock<Mutex<HashMap<String, DbPool>>> = OnceLock::new();
    POOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Opens `url` and makes its pool the one its handles use, creating the
/// database first unless `auto_create` is false. A pool opened for the URL
/// before is replaced, and closes when its last running query ends.
pub(crate) async fn load(url: &str, auto_create: bool) -> Result<(), Error> {
    let key = normalize(url)?;
    let pool = connect(&key, url, auto_create).await?;
    let previous = pools()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, pool);
    drop(previous);
    Ok(())
}

/// The pool `Database.load` opened for `url`, which a handle's queries run
/// on.
pub(crate) fn lookup(url: &str) -> Result<DbPool, Error> {
    let key = normalize(url)?;
    pools()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned()
        .ok_or_else(|| Error::DatabaseNotLoaded(redact(url)))
}

/// Closes one URL's pool, or fails when `Database.load` never opened it.
pub(crate) async fn close_one(url: &str) -> Result<(), Error> {
    let key = normalize(url)?;
    let pool = pools()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&key)
        .ok_or_else(|| Error::DatabaseNotLoaded(redact(url)))?;
    pool.close().await;
    Ok(())
}

/// Closes every pool.
pub(crate) async fn close_all() {
    let all: Vec<DbPool> = pools()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .drain()
        .map(|(_, pool)| pool)
        .collect();
    for pool in all {
        pool.close().await;
    }
}

/// The URL with a SQLite path made absolute against the app's data
/// directory and spelled one way, so the same file is one cache entry however
/// it was written; a `postgresql:` URL gains the scheme sqlx knows.
fn normalize(url: &str) -> Result<String, Error> {
    let (scheme, _) = url
        .split_once(':')
        .ok_or_else(|| Error::InvalidUrl(url.to_string()))?;
    match scheme {
        #[cfg(feature = "sqlite")]
        "sqlite" => sqlite_url(url),
        #[cfg(not(feature = "sqlite"))]
        "sqlite" => Err(Error::DriverDisabled("sqlite")),
        #[cfg(feature = "mysql")]
        "mysql" => Ok(url.to_string()),
        #[cfg(not(feature = "mysql"))]
        "mysql" => Err(Error::DriverDisabled("mysql")),
        #[cfg(feature = "postgres")]
        "postgres" => Ok(url.to_string()),
        #[cfg(feature = "postgres")]
        "postgresql" => Ok(format!("postgres{}", &url["postgresql".len()..])),
        #[cfg(not(feature = "postgres"))]
        "postgres" | "postgresql" => Err(Error::DriverDisabled("postgres")),
        _ => Err(Error::InvalidUrl(url.to_string())),
    }
}

/// `sqlite:<path>`: a relative path, also one written as a `file:` URI, is the
/// app's data directory's, and reduced to one spelling. `:memory:` and
/// in-memory `file:` URIs stay as they are, and a `file:` URI's own parameters
/// (`mode=ro`, `cache=shared`) are kept.
#[cfg(feature = "sqlite")]
fn sqlite_url(url: &str) -> Result<String, Error> {
    let rest = url.strip_prefix("sqlite:").unwrap_or(url);
    if rest.is_empty() {
        return Err(Error::InvalidUrl(url.to_string()));
    }
    if in_memory(rest) {
        return Ok(format!("sqlite:{rest}"));
    }

    let rest = rest.strip_prefix("file:").unwrap_or(rest);
    let (path, query) = match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    };
    if path.is_empty() {
        return Err(Error::InvalidUrl(url.to_string()));
    }
    let path = std::path::Path::new(path);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let dir = nsh_core::data_dir().ok_or(Error::NoDataDir)?;
        dir.join(path)
    };
    // `.` components and repeated separators make a second spelling of one
    // file; collapse them so both spellings share a pool.
    let path: std::path::PathBuf = path.components().collect();
    let mut url = format!("sqlite:{}", path.display());
    if let Some(query) = query {
        url.push('?');
        url.push_str(query);
    }
    Ok(url)
}

/// Whether a SQLite URL names an in-memory database, which has no path to
/// resolve.
#[cfg(feature = "sqlite")]
fn in_memory(rest: &str) -> bool {
    let (path, query) = match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    };
    path == ":memory:"
        || path == "file::memory:"
        || query.is_some_and(|query| query.split('&').any(|pair| pair == "mode=memory"))
}

/// The file a normalized `sqlite:` URL names, or `None` for an in-memory
/// database.
#[cfg(feature = "sqlite")]
fn sqlite_path(key: &str) -> Option<std::path::PathBuf> {
    let rest = key.strip_prefix("sqlite:").unwrap_or(key);
    if in_memory(rest) {
        return None;
    }
    let (path, _) = rest.split_once('?').unwrap_or((rest, ""));
    Some(std::path::PathBuf::from(path))
}

async fn connect(key: &str, display: &str, auto_create: bool) -> Result<DbPool, Error> {
    let scheme = key.split_once(':').map(|(scheme, _)| scheme).unwrap_or("");
    match scheme {
        #[cfg(feature = "sqlite")]
        "sqlite" => {
            use std::str::FromStr as _;

            if let Some(path) = sqlite_path(key) {
                if auto_create {
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                } else if !path.exists() {
                    return Err(Error::DatabaseDoesNotExist(redact(display)));
                }
            }
            let options =
                sqlx::sqlite::SqliteConnectOptions::from_str(key)?.create_if_missing(auto_create);
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .connect_with(options)
                .await?;
            Ok(DbPool::Sqlite(pool))
        }
        #[cfg(feature = "mysql")]
        "mysql" => {
            ensure_database::<sqlx::MySql>(key, display, auto_create).await?;
            Ok(DbPool::MySql(sqlx::MySqlPool::connect(key).await?))
        }
        #[cfg(feature = "postgres")]
        "postgres" => {
            use std::str::FromStr as _;

            ensure_database::<sqlx::Postgres>(key, display, auto_create).await?;
            // sqlx caches a prepared statement per SQL text, and PostgreSQL
            // fixes a parameter's type when it is prepared. A later call with
            // the same SQL but another JS type (a string where a number bound
            // before) would then decode against the old type and fail with
            // "insufficient data left in message". Preparing per call keeps
            // each bind's type honest; the extra round trip is the cost.
            let options =
                sqlx::postgres::PgConnectOptions::from_str(key)?.statement_cache_capacity(0);
            let pool = sqlx::postgres::PgPoolOptions::new()
                .connect_with(options)
                .await?;
            Ok(DbPool::Postgres(pool))
        }
        #[cfg(not(any(feature = "sqlite", feature = "mysql", feature = "postgres")))]
        _ => {
            let _ = (display, auto_create);
            Ok(DbPool::None)
        }
        #[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
        _ => Err(Error::InvalidUrl(redact(display))),
    }
}

/// Creates the database `key` names when it does not exist yet, or fails with
/// [`Error::DatabaseDoesNotExist`] (naming `display`, the URL the app passed)
/// when `auto_create` is false. An error of the existence check itself
/// (unreachable server, bad credentials) is returned as it is, not as a
/// missing database, unless it may be created.
#[cfg(any(feature = "mysql", feature = "postgres"))]
async fn ensure_database<DB>(key: &str, display: &str, auto_create: bool) -> Result<(), Error>
where
    DB: sqlx::migrate::MigrateDatabase,
{
    match DB::database_exists(key).await {
        Ok(true) => Ok(()),
        // When the check fails, creating reports the actual error (or fixes it).
        Ok(false) | Err(_) if auto_create => Ok(DB::create_database(key).await?),
        Ok(false) => Err(Error::DatabaseDoesNotExist(redact(display))),
        Err(error) => Err(error.into()),
    }
}

/// Binds JS values as the driver's own types: integers as integers, floats as
/// floats, booleans as booleans, arrays and objects as JSON, and `null` as a
/// text NULL, so PostgreSQL takes it for a text column or through a cast
/// (`$1::timestamp`) and never insists on a JSON column.
#[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
macro_rules! bind {
    ($query:expr, $values:expr) => {{
        let mut query = $query;
        for value in $values {
            query = if value.is_null() {
                query.bind(None::<String>)
            } else if let Some(text) = value.as_str() {
                query.bind(text.to_owned())
            } else if let Some(flag) = value.as_bool() {
                query.bind(flag)
            } else if let Some(number) = value.as_i64() {
                query.bind(number)
            } else if let Some(number) = value.as_u64() {
                // Above i64: JS numbers are f64 anyway.
                query.bind(number as f64)
            } else if let Some(number) = value.as_f64() {
                query.bind(number)
            } else {
                query.bind(value)
            };
        }
        query
    }};
}

impl DbPool {
    pub(crate) async fn execute(
        &self,
        query: &str,
        values: Vec<JsonValue>,
    ) -> Result<ExecuteResult, Error> {
        #[cfg(not(any(feature = "sqlite", feature = "mysql", feature = "postgres")))]
        {
            let _ = (query, values);
            return Err(Error::DriverDisabled("any"));
        }
        #[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
        Ok(match self {
            #[cfg(feature = "sqlite")]
            DbPool::Sqlite(pool) => {
                let result = bind!(sqlx::query(query), values).execute(pool).await?;
                ExecuteResult {
                    rows_affected: result.rows_affected(),
                    last_insert_id: Some(result.last_insert_rowid()),
                }
            }
            #[cfg(feature = "mysql")]
            DbPool::MySql(pool) => {
                let result = bind!(sqlx::query(query), values).execute(pool).await?;
                ExecuteResult {
                    rows_affected: result.rows_affected(),
                    last_insert_id: i64::try_from(result.last_insert_id()).ok(),
                }
            }
            #[cfg(feature = "postgres")]
            DbPool::Postgres(pool) => {
                let result = bind!(sqlx::query(query), values).execute(pool).await?;
                // PostgreSQL reports inserted row ids through RETURNING only.
                ExecuteResult {
                    rows_affected: result.rows_affected(),
                    last_insert_id: None,
                }
            }
        })
    }

    pub(crate) async fn select(
        &self,
        query: &str,
        values: Vec<JsonValue>,
    ) -> Result<Vec<JsonValue>, Error> {
        #[cfg(not(any(feature = "sqlite", feature = "mysql", feature = "postgres")))]
        {
            let _ = (query, values);
            return Err(Error::DriverDisabled("any"));
        }
        #[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
        Ok(match self {
            #[cfg(feature = "sqlite")]
            DbPool::Sqlite(pool) => {
                let rows = bind!(sqlx::query(query), values).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for row in rows {
                    let mut object = serde_json::Map::new();
                    for (i, column) in row.columns().iter().enumerate() {
                        let name = column.name();
                        object.insert(
                            name.to_string(),
                            crate::decode::sqlite::to_json(row.try_get_raw(i)?, name)?,
                        );
                    }
                    out.push(JsonValue::Object(object));
                }
                out
            }
            #[cfg(feature = "mysql")]
            DbPool::MySql(pool) => {
                let rows = bind!(sqlx::query(query), values).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for row in rows {
                    let mut object = serde_json::Map::new();
                    for (i, column) in row.columns().iter().enumerate() {
                        let name = column.name();
                        object.insert(
                            name.to_string(),
                            crate::decode::mysql::to_json(row.try_get_raw(i)?, name)?,
                        );
                    }
                    out.push(JsonValue::Object(object));
                }
                out
            }
            #[cfg(feature = "postgres")]
            DbPool::Postgres(pool) => {
                let rows = bind!(sqlx::query(query), values).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for row in rows {
                    let mut object = serde_json::Map::new();
                    for (i, column) in row.columns().iter().enumerate() {
                        let name = column.name();
                        object.insert(
                            name.to_string(),
                            crate::decode::postgres::to_json(row.try_get_raw(i)?, name)?,
                        );
                    }
                    out.push(JsonValue::Object(object));
                }
                out
            }
        })
    }

    pub(crate) async fn close(&self) {
        match self {
            #[cfg(feature = "sqlite")]
            DbPool::Sqlite(pool) => pool.close().await,
            #[cfg(feature = "mysql")]
            DbPool::MySql(pool) => pool.close().await,
            #[cfg(feature = "postgres")]
            DbPool::Postgres(pool) => pool.close().await,
            #[cfg(not(any(feature = "sqlite", feature = "mysql", feature = "postgres")))]
            DbPool::None => {}
        }
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::{close_one, load, lookup, normalize};
    use crate::error::Error;
    use nsh_core::JsonValue;

    /// An absolute SQLite URL for a fresh file, so no test needs the app's
    /// data directory (`data_dir()` is None under `cargo test`).
    fn temp_url(name: &str) -> (String, std::path::PathBuf) {
        let path =
            std::env::temp_dir().join(format!("nsh-sql-test-{}-{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        (format!("sqlite:{}", path.display()), path)
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn postgresql_scheme_is_normalized() {
        assert_eq!(
            normalize("postgresql://localhost/db").unwrap(),
            "postgres://localhost/db"
        );
    }

    #[test]
    fn sqlite_paths_have_one_spelling() {
        let dir = std::env::temp_dir();
        let plain = normalize(&format!("sqlite:{}/a.db", dir.display())).unwrap();
        let dotted = normalize(&format!("sqlite:{}/./a.db", dir.display())).unwrap();
        assert_eq!(plain, dotted);
    }

    #[test]
    fn sqlite_file_uri_resolves_like_a_plain_path() {
        let dir = std::env::temp_dir();
        let file = normalize(&format!("sqlite:file:{}/b.db", dir.display())).unwrap();
        let plain = normalize(&format!("sqlite:{}/b.db", dir.display())).unwrap();
        assert_eq!(file, plain);
    }

    #[test]
    fn sqlite_memory_stays_as_it_is() {
        assert_eq!(normalize("sqlite::memory:").unwrap(), "sqlite::memory:");
        assert_eq!(
            normalize("sqlite:file::memory:?cache=shared").unwrap(),
            "sqlite:file::memory:?cache=shared"
        );
        assert_eq!(
            normalize("sqlite:file:memdb?mode=memory").unwrap(),
            "sqlite:file:memdb?mode=memory"
        );
    }

    #[tokio::test]
    async fn a_handle_needs_its_url_loaded() {
        let (url, path) = temp_url("not-loaded");
        assert!(matches!(lookup(&url), Err(Error::DatabaseNotLoaded(_))));
        load(&url, true).await.unwrap();
        assert!(lookup(&url).is_ok());
        close_one(&url).await.unwrap();
        assert!(matches!(lookup(&url), Err(Error::DatabaseNotLoaded(_))));
        assert!(matches!(
            close_one(&url).await,
            Err(Error::DatabaseNotLoaded(_))
        ));
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn load_without_auto_create_needs_the_file() {
        let (url, path) = temp_url("auto-create");
        assert!(matches!(
            load(&url, false).await,
            Err(Error::DatabaseDoesNotExist(_))
        ));
        load(&url, true).await.unwrap();
        load(&url, false).await.unwrap();
        close_one(&url).await.unwrap();
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn sqlite_round_trip() {
        let (url, path) = temp_url("round-trip");
        load(&url, true).await.unwrap();
        let pool = lookup(&url).unwrap();

        pool.execute(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, body TEXT, score REAL, data BLOB)",
            Vec::new(),
        )
        .await
        .unwrap();
        let inserted = pool
            .execute(
                "INSERT INTO t (body, score) VALUES (?, ?)",
                vec![JsonValue::from("hello"), JsonValue::from(1.5)],
            )
            .await
            .unwrap();
        assert_eq!(inserted.rows_affected, 1);
        assert_eq!(inserted.last_insert_id, Some(1));

        pool.execute(
            "INSERT INTO t (body, data) VALUES (?, X'010203')",
            vec![JsonValue::from("blob")],
        )
        .await
        .unwrap();
        let rows = pool
            .select(
                "SELECT id, body, score, data FROM t ORDER BY id",
                Vec::new(),
            )
            .await
            .unwrap();

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["body"], JsonValue::from("hello"));
        assert_eq!(rows[0]["score"], JsonValue::from(1.5));
        assert_eq!(rows[1]["data"], JsonValue::from(vec![1u8, 2, 3]));
        assert_eq!(rows[1]["score"], JsonValue::Null);

        close_one(&url).await.unwrap();
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn undefined_values_are_empty() {
        let (url, path) = temp_url("empty");
        load(&url, true).await.unwrap();
        let pool = lookup(&url).unwrap();
        // A row with no columns still reads: the empty statement path works.
        pool.execute("CREATE TABLE e (v)", Vec::new())
            .await
            .unwrap();
        pool.execute("INSERT INTO e (v) VALUES (X'00')", Vec::new())
            .await
            .unwrap();
        let rows = pool.select("SELECT v FROM e", Vec::new()).await.unwrap();
        assert_eq!(rows[0]["v"], JsonValue::from(vec![0u8]));
        close_one(&url).await.unwrap();
        let _ = std::fs::remove_file(path);
    }
}
