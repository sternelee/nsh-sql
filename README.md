# nsh-sql

SQL databases for [NSH](https://nsh.dev) apps: SQLite, MySQL and PostgreSQL,
behind the API of [`tauri-plugin-sql`](https://github.com/tauri-apps/plugins-workspace/tree/v2/plugins/sql).

An nshm is one crate: NSH builds it into the app, generates its TypeScript
declarations from the Rust sources, and hands the app a class to import.

```tsx
import { Database } from "nsh-sql";

const db = await Database.load("sqlite:app.db");
await db.execute("CREATE TABLE IF NOT EXISTS notes (id INTEGER PRIMARY KEY, body TEXT)");
await db.execute("INSERT INTO notes (body) VALUES ($1)", ["hello"]);
const rows = (await db.select("SELECT id, body FROM notes")) as Note[];
```

## Install

```sh
nsh add nsh-sql --features sqlite
```

The drivers are Cargo features, so an app carries only the client libraries it
uses:

| Feature    | URL scheme       | Crate pulls in                      |
| ---------- | ---------------- | ----------------------------------- |
| `sqlite`   | `sqlite:<path>`  | `libsqlite3` (bundled, no system)   |
| `mysql`    | `mysql://…`      | a MySQL client over TLS             |
| `postgres` | `postgres://…`   | a PostgreSQL client over TLS        |

An app with no driver feature installed fails `Database.load` with
`ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` and a message naming the feature to add.
The module compiles on every platform NSH builds for. On the web there is no
database to open: `Database.load` rejects with that code, since a database
lives outside the browser's sandbox.

## API

### `Database.load(url)`

```ts
const db = await Database.load("sqlite:app.db");
```

`url` is one of:

- `sqlite:<path>`: a relative path is under the app's data directory
  (`process.dataDir`, created as needed), an absolute path is used as is, and
  `sqlite::memory:` is an in-memory database. The file is created if missing.
  A `file:` URI is resolved the same way (`sqlite:file:app.db` and
  `sqlite:app.db` are one file), and its own parameters are kept
  (`sqlite:app.db?mode=ro` opens read-only).
- `mysql://user:…@host:3306/db`
- `postgres://user:…@host:5432/db`, or the `postgresql://` spelling

A second `load` of the same URL, from anywhere in the app, returns the
connection already open to it: one pool per URL, so two components do not open
the same file twice. `close` closes that shared pool.

`load` rejects with a `TypeError` for a URL it cannot read and with an
`Error` carrying the database's own message when connecting fails.

### `execute(query, values?)`

```ts
const { rowsAffected, lastInsertId } = await db.execute(
  "INSERT INTO notes (body, score) VALUES ($1, $2)",
  ["hello", 1.5],
);
```

Runs a statement that returns no rows. `values` bind to its placeholders: `?`
or `$1` for SQLite, `?` for MySQL, `$1` for PostgreSQL. A string binds as text,
a number as an integer or a float, a boolean as such, `null` as a text NULL,
and an array or object as JSON (SQLite and MySQL store it as
JSON text; PostgreSQL sends `jsonb`). A failed statement rejects with the
driver's own error message, such as `no such table: notes`.

Keep one statement per call: SQLite runs every statement in the string, while
MySQL and PostgreSQL prepare one and reject a `;`-separated pair.

PostgreSQL infers each placeholder's type from the bound value. A number binds
as a 64-bit integer and a boolean as a boolean, which PostgreSQL assigns to the
integer, float, `NUMERIC` and `BOOLEAN` column types as-is. A string binds as
text, so it fills `TEXT`/`VARCHAR` directly and needs a cast for anything else:

```ts
await db.execute("INSERT INTO notes (at) VALUES ($1::timestamp)", ["2024-01-02 03:04:05"]);
```

A `null` value binds as text, so it fills a text column directly and other
columns through a cast (`$1::timestamp`, `$1::uuid`).

`lastInsertId` is the row the statement inserted, as the driver reports it for
the connection that ran it. A statement that inserts nothing (`UPDATE`, DDL)
returns `0` or the id of an earlier `INSERT` on that pooled connection, and
PostgreSQL always returns `null` because it reports the id only through
`RETURNING`.

### `select(query, values?)`

```ts
const rows = (await db.select("SELECT id, body FROM notes WHERE id > ?", [0])) as Note[];
```

Runs a statement that returns rows and returns one plain object per row, keyed
by column name. Declarations give `unknown[]`: TypeScript cannot check what a
query returns, so the row type is the app's to declare.

Values arrive as JSON:

| Column type                        | JS value                                  |
| ---------------------------------- | ----------------------------------------- |
| `INTEGER`, `BIGINT` (signed)       | `number`                                  |
| `REAL`, `FLOAT`, `DOUBLE`          | `number` (`NaN` and infinities as text)   |
| `DECIMAL`, `NUMERIC`               | `number`, or its exact text when too big  |
| `TEXT`, `CHAR`, `VARCHAR`          | `string`                                  |
| `BOOLEAN`                          | `boolean`                                 |
| `DATE`, `TIME`, `DATETIME`, `TIMESTAMP` | text, formatted by the driver     |
| `JSON`, `JSONB`                    | the parsed value                          |
| `BLOB`, `BYTEA`                    | `number[]`, one per byte                  |
| `NULL`                             | `null`                                    |
| enums, domains                     | their text                                |

A column that cannot be read fails the whole `select` rather than turning into
`null`, so a bad row is never mistaken for a null one. PostgreSQL arrays,
ranges, `INTERVAL`, `MONEY`, `INET`/`CIDR`, geometry and `TIMETZ` are not read:
asking for one rejects with the column name instead of returning its bytes as a
string.

### `close()`

```ts
await db.close();
```

Closes the connection and forgets it, so a later `load` opens it again. A query
already running finishes; a later one on any holder of that URL rejects.

## Errors

`execute` and `select` reject with an `Error` whose message is the database's
own, which is what an app branches on:

```ts
try {
  await db.execute("INSERT INTO notes (id) VALUES (1)");
} catch (error) {
  if (String(error).includes("UNIQUE constraint failed")) {
    // a note with that id is already there
  }
}
```

A URL this module cannot read rejects with a `TypeError`. A build without the
needed driver rejects with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`.

## Coming from `tauri-plugin-sql`

The API is the plugin's, with three differences:

- **Install** is `nsh add nsh-sql --features sqlite` instead of adding the
  plugin to `Cargo.toml` and initializing it in Rust. There is no builder and no
  migration list: run `CREATE TABLE IF NOT EXISTS …` when the app starts, or
  bring a migration library.
- **`select` is not generic**: it returns `unknown[]`, so cast the result to
  the row type. Rust cannot hand TypeScript a type parameter on a class method.
- **Field names stay camelCase** (`rowsAffected`, `lastInsertId`), as in the
  plugin.

SQLite behavior carries over: one connection per URL, the same value mapping
(blobs as byte arrays, dates as text), and the driver's own error messages.
PostgreSQL arrays and other binary-only types reject instead of decoding, which
the plugin likewise does not support.

## Development

```sh
cargo check --features sqlite
cargo check --features "sqlite mysql postgres"
cargo test --features sqlite
cargo test --features "sqlite mysql postgres"
cargo clippy --features "sqlite mysql postgres" --all-targets -- -D warnings
cargo check --target wasm32-unknown-unknown
```

To run the tests end to end, make an app, add this crate by path, and run
`nsh test`:

```sh
nsh init /tmp/sql-app --template ts
cd /tmp/sql-app
nsh add --path /path/to/nsh-sql --features sqlite
```

`nsh test` runs headless with no data directory, so a test's SQLite URL is an
absolute path or `sqlite::memory:`.

## License

MIT. Portions of the connection and decoding code are adapted from
`tauri-plugin-sql`, MIT OR Apache-2.0, Copyright 2019-2023 Tauri Programme
within The Commons Conservancy.
