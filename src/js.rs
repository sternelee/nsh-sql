//! The `Database` class: what the app holds and calls.

use nsh_core::JsonValue;
use nsh_core::prelude::*;

#[cfg(not(target_arch = "wasm32"))]
use crate::db as pools;
#[cfg(target_arch = "wasm32")]
use nsh_core::element::codes;

/// What `execute` returns.
#[derive(JsObject)]
pub(crate) struct ExecuteResult {
    /// How many rows the statement changed.
    pub rows_affected: u64,
    /// The row id the statement inserted, as the driver reports it for the
    /// connection that ran it: a statement that inserts nothing returns `0` or
    /// the id of an earlier `INSERT` on the same pooled connection. PostgreSQL
    /// reports it only through `RETURNING`, so it is `null` there.
    pub last_insert_id: Option<i64>,
}

/// Options for `Database.load`.
#[derive(JsObject)]
pub(crate) struct LoadOptions {
    /// Whether to create the database when it does not exist yet. Defaults to
    /// `true`.
    pub auto_create: Option<bool>,
}

/// A database handle for a connection string such as `sqlite:app.db`,
/// `mysql://…` or `postgres://…`. `Database.load` connects it; a handle of a
/// URL nobody loaded fails its first query.
#[class]
pub(crate) struct Database {
    path: String,
}

#[class]
impl Database {
    /// A handle for `path` without connecting. Use `Database.load` to open the
    /// database, or `Database.get` for one that is already loaded.
    pub(crate) fn new(path: String) -> Self {
        Self { path }
    }

    /// The connection string this handle names.
    #[getter]
    pub(crate) fn path(&self) -> String {
        self.path.clone()
    }

    /// Connects to `url` and returns a handle for it, or takes over the
    /// connection already open to it.
    ///
    /// `url` is `sqlite:<path>` (relative to the app's data directory, or
    /// absolute, or `sqlite::memory:`), `mysql://…` or `postgres://…`. The
    /// database is created unless `options.autoCreate` is `false`, in which
    /// case a missing one rejects with `database <url> does not exist`. A
    /// server URL's credentials are used, never handed back.
    pub(crate) async fn load(
        url: String,
        options: Option<LoadOptions>,
    ) -> Result<Instance<Database>, JsError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let auto_create = options
                .and_then(|options| options.auto_create)
                .unwrap_or(true);
            pools::load(&url, auto_create).await?;
            Ok(Instance::new(Database { path: url }))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (url, options);
            Err(unavailable())
        }
    }

    /// A handle for a database already opened with `Database.load`, without
    /// connecting again. Its queries fail with `database <url> is not loaded`
    /// until a `load` of that URL runs.
    pub(crate) fn get(path: String) -> Instance<Database> {
        Instance::new(Database { path })
    }

    /// Runs a statement that returns no rows, like `INSERT`, `UPDATE` or
    /// `CREATE TABLE`.
    ///
    /// `values` are bound to the statement's placeholders: `?` or `$1` for
    /// SQLite, `?` for MySQL, `$1`, `$2`… for PostgreSQL.
    pub(crate) async fn execute(
        this: Instance<Database>,
        query: String,
        values: Option<Vec<JsonValue>>,
    ) -> Result<ExecuteResult, JsError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Copied out before the await: the instance must not be touched
            // while the statement runs.
            let path = this.with(|database| database.path.clone());
            let pool = pools::lookup(&path)?;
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
            let path = this.with(|database| database.path.clone());
            let pool = pools::lookup(&path)?;
            Ok(pool.select(&query, values.unwrap_or_default()).await?)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (this, query, values);
            Err(unavailable())
        }
    }

    /// Closes the connection pools: the one for `db` when it is given, every
    /// pool otherwise (a handle's URL when the app has only one). Rejects when
    /// `db` names a URL that is not loaded; a query already running finishes
    /// first.
    pub(crate) async fn close(
        this: Instance<Database>,
        db: Option<String>,
    ) -> Result<bool, JsError> {
        let _ = this;
        #[cfg(not(target_arch = "wasm32"))]
        {
            match db {
                Some(url) => pools::close_one(&url).await?,
                None => pools::close_all().await,
            }
            Ok(true)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = db;
            Ok(true)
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
