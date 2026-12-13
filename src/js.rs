//! The `Database` class: what the app holds and calls.

use nsh_core::JsonValue;
use nsh_core::prelude::*;

#[cfg(not(target_arch = "wasm32"))]
use crate::db::{self, DbPool};

#[cfg(target_arch = "wasm32")]
use nsh_core::element::codes;

/// What `execute` returns.
#[derive(JsObject)]
pub(crate) struct ExecuteResult {
    /// How many rows the statement changed.
    pub rows_affected: u64,
    /// The row id an `INSERT` inserted, where the database reports one.
    /// PostgreSQL reports it only through `RETURNING`, so it is `null` there.
    pub last_insert_id: Option<i64>,
}

/// A database connection, from `Database.load(url)`.
#[class]
pub(crate) struct Database {
    #[cfg(not(target_arch = "wasm32"))]
    key: String,
    #[cfg(not(target_arch = "wasm32"))]
    pool: DbPool,
}

#[class]
impl Database {
    /// Opens the database at `url`, or returns the connection already open to
    /// it.
    ///
    /// `url` is `sqlite:<path>` (relative to the app's data directory, which
    /// is created as needed, or `sqlite::memory:`), `mysql://…` or
    /// `postgres://…`. A server URL's credentials are used, never handed back.
    pub(crate) async fn load(url: String) -> Result<Instance<Database>, JsError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (key, pool) = db::open(&url).await?;
            Ok(Instance::new(Database { key, pool }))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = url;
            Err(unavailable())
        }
    }

    /// Runs a statement that returns no rows, like `INSERT`, `UPDATE` or
    /// `CREATE TABLE`.
    ///
    /// `values` are bound to the statement's placeholders: `?` for SQLite and
    /// MySQL, `$1`, `$2`… for PostgreSQL.
    pub(crate) async fn execute(
        this: Instance<Database>,
        query: String,
        values: Option<Vec<JsonValue>>,
    ) -> Result<ExecuteResult, JsError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Copied out before the await: the instance must not be touched
            // while the statement runs.
            let pool = this.with(|database| database.pool.clone());
            Ok(pool.execute(&query, values.unwrap_or_default()).await?)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (this, query, values);
            Err(unavailable())
        }
    }

    /// Runs a statement that returns rows, like `SELECT`, and hands them out
    /// as objects of column name to value.
    pub(crate) async fn select(
        this: Instance<Database>,
        query: String,
        values: Option<Vec<JsonValue>>,
    ) -> Result<Vec<JsonValue>, JsError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let pool = this.with(|database| database.pool.clone());
            Ok(pool.select(&query, values.unwrap_or_default()).await?)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (this, query, values);
            Err(unavailable())
        }
    }

    /// Closes the connection. Closing a connection somebody else still holds
    /// only forgets it: they keep working, and a later `load` reconnects.
    pub(crate) async fn close(this: Instance<Database>) -> Result<bool, JsError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (key, pool) = this.with(|database| (database.key.clone(), database.pool.clone()));
            db::close(&key, &pool).await;
            Ok(true)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = this;
            Err(unavailable())
        }
    }
}

/// A database on a platform without one.
#[cfg(target_arch = "wasm32")]
fn unavailable() -> JsError {
    JsError::Error(
        "`nsh-sql` needs a native platform: a database lives outside the browser's sandbox"
            .to_string(),
    )
    .with_code(codes::UNAVAILABLE)
}
