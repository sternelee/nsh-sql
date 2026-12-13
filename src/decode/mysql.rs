//! MySQL values as JSON.

use nsh_core::JsonValue;
use sqlx::mysql::MySqlValueRef;
use sqlx::{TypeInfo as _, Value as _, ValueRef};

use crate::decode;
use crate::error::Error;

/// One MySQL column value as JSON.
pub(crate) fn to_json(value: MySqlValueRef<'_>, column: &str) -> Result<JsonValue, Error> {
    if value.is_null() {
        return Ok(JsonValue::Null);
    }
    let ty = value.type_info().name().to_string();
    let owned = ValueRef::to_owned(&value);
    let decoded = match ty.as_str() {
        "CHAR" | "VARCHAR" | "TINYTEXT" | "TEXT" | "MEDIUMTEXT" | "LONGTEXT" | "ENUM" => {
            owned.try_decode::<String>().map(JsonValue::from)
        }
        "FLOAT" => owned
            .try_decode::<f32>()
            .map(|number| decode::float(f64::from(number))),
        "DOUBLE" => owned.try_decode::<f64>().map(decode::float),
        "TINYINT" | "SMALLINT" | "INT" | "MEDIUMINT" | "BIGINT" => {
            owned.try_decode::<i64>().map(JsonValue::from)
        }
        "TINYINT UNSIGNED" | "SMALLINT UNSIGNED" | "INT UNSIGNED" | "MEDIUMINT UNSIGNED"
        | "BIGINT UNSIGNED" | "YEAR" => owned.try_decode::<u64>().map(JsonValue::from),
        "BOOLEAN" => owned.try_decode::<bool>().map(JsonValue::from),
        "DATE" => owned
            .try_decode::<time::Date>()
            .map(|date| JsonValue::from(date.to_string())),
        "TIME" => owned
            .try_decode::<time::Time>()
            .map(|time| JsonValue::from(time.to_string())),
        "DATETIME" => owned
            .try_decode::<time::PrimitiveDateTime>()
            .map(|date_time| JsonValue::from(date_time.to_string())),
        "TIMESTAMP" => owned
            .try_decode::<time::OffsetDateTime>()
            .map(|date_time| JsonValue::from(date_time.to_string())),
        "JSON" => owned.try_decode::<JsonValue>(),
        "DECIMAL" => owned
            .try_decode::<rust_decimal::Decimal>()
            .map(decode::decimal),
        "BINARY" | "VARBINARY" | "BIT" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB"
        | "GEOMETRY" | "SET" => owned
            .try_decode::<Vec<u8>>()
            .map(|bytes| decode::bytes(bytes.as_slice())),
        // A type this crate has no reading for: its text is better than a
        // failed row.
        _ => owned.try_decode_unchecked::<String>().map(JsonValue::from),
    };
    decoded.map_err(|error| Error::decode(column, &ty, error))
}
