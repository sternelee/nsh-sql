//! SQLite values as JSON.

use nsh_core::JsonValue;
use sqlx::sqlite::SqliteValueRef;
use sqlx::{TypeInfo as _, Value as _, ValueRef};

use crate::decode;
use crate::error::Error;

/// One SQLite column value as JSON.
///
/// SQLite has five storage classes, and the value's own type is the class the
/// file actually holds, however the column was declared: an `INTEGER` column
/// holding `1.5` reads back as `REAL`.
pub(crate) fn to_json(value: SqliteValueRef<'_>, column: &str) -> Result<JsonValue, Error> {
    if value.is_null() {
        return Ok(JsonValue::Null);
    }
    let ty = value.type_info().name().to_string();
    let owned = ValueRef::to_owned(&value);
    let decoded = match ty.as_str() {
        "INTEGER" => owned.try_decode::<i64>().map(JsonValue::from),
        "REAL" => owned.try_decode::<f64>().map(decode::float),
        "TEXT" => owned.try_decode::<String>().map(JsonValue::from),
        "BLOB" => owned
            .try_decode::<Vec<u8>>()
            .map(|bytes| decode::bytes(bytes.as_slice())),
        // BOOLEAN, DATE and DATETIME read back as INTEGER or TEXT, so this
        // only catches a type this crate has no reading for.
        _ => owned.try_decode_unchecked::<String>().map(JsonValue::from),
    };
    decoded.map_err(|error| Error::decode(column, &ty, error))
}
