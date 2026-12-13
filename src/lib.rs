//! SQL databases for NSH apps: SQLite, MySQL and PostgreSQL.
//!
//! The API is the one of `tauri-plugin-sql` v2, with an `nshm` in its place:
//!
//! ```tsx
//! import { Database } from "nsh-sql";
//!
//! const db = await Database.load("sqlite:app.db");
//! await db.execute(
//!   "CREATE TABLE IF NOT EXISTS notes (id INTEGER PRIMARY KEY, body TEXT NOT NULL)"
//! );
//! await db.execute("INSERT INTO notes (body) VALUES ($1)", ["hello"]);
//! const rows = await db.select<{ id: number; body: string }>("SELECT * FROM notes");
//! await db.close();
//! ```
//!
//! `load` takes `sqlite:<path>` (relative to the app's data directory, or
//! absolute, or `sqlite::memory:`), `mysql://…` or `postgres://…`. Each
//! driver is a Cargo feature (`sqlite`, `mysql`, `postgres`) so an app pays
//! for the client libraries it uses only.
//!
//! Statements are passed through as written: placeholders are the driver's
//! (`?` or `$1` for SQLite, `?` for MySQL, `$1` for PostgreSQL), and
//! `execute` returns the changed row count and, where the driver reports one,
//! the last inserted row id. `select` returns one plain object per row, keyed
//! by column name.

mod error;
mod js;

#[cfg(not(target_arch = "wasm32"))]
mod db;
#[cfg(not(target_arch = "wasm32"))]
mod decode;

use nsh_core::prelude::*;

/// The class this crate exports to TSX, imported from `nsh-sql`.
#[native_module("nsh-sql")]
fn native(registry: &mut Registry) {
    registry.class::<js::Database>();
}
