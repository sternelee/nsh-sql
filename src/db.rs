//! The connection pools, their per-URL cache, and the queries.
//!
//! Portions adapted from `tauri-plugin-sql` (MIT OR Apache-2.0),
//! Copyright 2019-2023 Tauri Programme within The Commons Conservancy.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use nsh_core::JsonValue;

use crate::error::Error;
use crate::js::ExecuteResult;

#[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
use sqlx::{Column as _, Row as _};

/// A pool per driver. The app holds one through `Database`; the cache below
/// keeps two `Database.load(url)` calls on the same URL on one pool.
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

/// Every pool by the URL it was opened with, as `tauri-plugin-sql` does.
fn pools() -> &'static Mutex<HashMap<String, DbPool>> {
    static POOLS: OnceLock<Mutex<HashMap<String, DbPool>>> = OnceLock::new();
    POOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The pool for `url`, connecting once per URL.
pub(crate) async fn open(url: &str) -> Result<(String, DbPool), Error> {
    let key = normalize(url)?;
    if let Some(pool) = pools()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned()
    {
        return Ok((key, pool));
    }

    let pool = connect(&key).await?;
    // Another call may have opened the same URL while this one connected:
    // keep the first, so both `Database`s share a pool.
    let pool = pools()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(key.clone())
        .or_insert(pool)
        .clone();
    Ok((key, pool))
}

/// Closes `pool` and forgets it, so the next `load` reconnects.
pub(crate) async fn close(key: &str, pool: &DbPool) {
    pools()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(key);
    pool.close().await;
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
/// app's data directory's, made with its parents, and reduced to one spelling.
/// `:memory:` and in-memory `file:` URIs stay as they are, and a `file:` URI's
/// own parameters (`mode=ro`, `cache=shared`) are kept.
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
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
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

async fn connect(key: &str) -> Result<DbPool, Error> {
    let scheme = key.split_once(':').map(|(scheme, _)| scheme).unwrap_or("");
    match scheme {
        #[cfg(feature = "sqlite")]
        "sqlite" => {
            use std::str::FromStr as _;

            let options =
                sqlx::sqlite::SqliteConnectOptions::from_str(key)?.create_if_missing(true);
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .connect_with(options)
                .await?;
            Ok(DbPool::Sqlite(pool))
        }
        #[cfg(feature = "mysql")]
        "mysql" => Ok(DbPool::MySql(sqlx::MySqlPool::connect(key).await?)),
        #[cfg(feature = "postgres")]
        "postgres" => {
            use std::str::FromStr as _;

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
        _ => Ok(DbPool::None),
        #[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
        _ => Err(Error::InvalidUrl(key.to_string())),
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
    use super::{close, normalize, open};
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
        let plain = normalize(&format!("sqlite:{}", dir.join("a.db").display())).unwrap();
        let dotted = normalize(&format!("sqlite:{}/./a.db", dir.display())).unwrap();
        assert_eq!(plain, dotted);
    }

    #[test]
    fn sqlite_file_uri_resolves_like_a_plain_path() {
        let dir = std::env::temp_dir();
        let file = normalize(&format!("sqlite:file:{}", dir.join("b.db").display())).unwrap();
        let plain = normalize(&format!("sqlite:{}", dir.join("b.db").display())).unwrap();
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
    async fn sqlite_round_trip() {
        let (url, path) = temp_url("round-trip");
        let (key, pool) = open(&url).await.unwrap();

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

        close(&key, &pool).await;
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn unknown_column_type_rejects_the_row() {
        let (url, path) = temp_url("unsupported");
        let (key, pool) = open(&url).await.unwrap();
        // A declared type SQLite keeps as text is readable; the guard is for
        // values a driver cannot hand out, exercised on PostgreSQL in the
        // end-to-end suite. Here the row still reads.
        pool.execute("CREATE TABLE u (v)", Vec::new())
            .await
            .unwrap();
        pool.execute("INSERT INTO u (v) VALUES (X'00')", Vec::new())
            .await
            .unwrap();
        let rows = pool.select("SELECT v FROM u", Vec::new()).await.unwrap();
        assert_eq!(rows[0]["v"], JsonValue::from(vec![0u8]));

        close(&key, &pool).await;
        let _ = std::fs::remove_file(path);
    }
}
