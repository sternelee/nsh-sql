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
/// directory, so the same file is one cache entry however it was spelled.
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
        #[cfg(not(feature = "postgres"))]
        "postgres" => Err(Error::DriverDisabled("postgres")),
        _ => Err(Error::InvalidUrl(url.to_string())),
    }
}

/// `sqlite:<path>`: a relative path is the app's data directory's, made with
/// its parents; `:memory:` and `file:` URIs are left as they are.
#[cfg(feature = "sqlite")]
fn sqlite_url(url: &str) -> Result<String, Error> {
    let rest = url.strip_prefix("sqlite:").unwrap_or(url);
    if rest.is_empty() {
        return Err(Error::InvalidUrl(url.to_string()));
    }
    if rest == ":memory:" || rest.starts_with("file:") {
        return Ok(format!("sqlite:{rest}"));
    }

    let (path, query) = match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    };
    let path = std::path::Path::new(path);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let dir = nsh_core::data_dir().ok_or(Error::NoDataDir)?;
        dir.join(path)
    };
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
        "postgres" => Ok(DbPool::Postgres(sqlx::PgPool::connect(key).await?)),
        #[cfg(not(any(feature = "sqlite", feature = "mysql", feature = "postgres")))]
        _ => Ok(DbPool::None),
        #[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
        _ => Err(Error::InvalidUrl(key.to_string())),
    }
}

/// Binds JS values as the driver's own types: integers as integers (so a
/// PostgreSQL `int4` parameter takes them), floats as floats, booleans as
/// booleans, and arrays and objects as JSON.
#[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
macro_rules! bind {
    ($query:expr, $values:expr) => {{
        let mut query = $query;
        for value in $values {
            query = if value.is_null() {
                query.bind(None::<JsonValue>)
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
