//! PostgreSQL values as JSON.

use nsh_core::JsonValue;
use sqlx::postgres::PgValueRef;
use sqlx::{TypeInfo as _, Value as _, ValueRef};

use crate::decode;
use crate::error::Error;

/// One PostgreSQL column value as JSON.
///
/// Types this crate has no reading for come in two shapes: enums and domains
/// travel as text, so they fall back to a string, while arrays, ranges,
/// `INTERVAL`, `MONEY`, `INET`, geometry and time-with-zone hold binary that
/// is not UTF-8 text. Reading those unchecked would hand JS a NUL-filled
/// string, so they fail the row instead.
pub(crate) fn to_json(value: PgValueRef<'_>, column: &str) -> Result<JsonValue, Error> {
    if value.is_null() {
        return Ok(JsonValue::Null);
    }
    let ty = value.type_info().name().to_string();
    let owned = ValueRef::to_owned(&value);
    let decoded = match ty.as_str() {
        "CHAR" | "VARCHAR" | "TEXT" | "NAME" | "BPCHAR" | "UNKNOWN" => {
            owned.try_decode::<String>().map(JsonValue::from)
        }
        "UUID" => owned
            .try_decode::<uuid::Uuid>()
            .map(|uuid| JsonValue::from(uuid.to_string())),
        "FLOAT4" => owned
            .try_decode::<f32>()
            .map(|number| decode::float(f64::from(number))),
        "FLOAT8" => owned.try_decode::<f64>().map(decode::float),
        "INT2" | "SMALLINT" => owned.try_decode::<i16>().map(JsonValue::from),
        "INT4" | "INT" => owned.try_decode::<i32>().map(JsonValue::from),
        "INT8" | "BIGINT" => owned.try_decode::<i64>().map(JsonValue::from),
        "OID" => owned
            .try_decode::<sqlx::postgres::types::Oid>()
            .map(|oid| JsonValue::from(oid.0)),
        "BOOL" | "BOOLEAN" => owned.try_decode::<bool>().map(JsonValue::from),
        "DATE" => owned
            .try_decode::<time::Date>()
            .map(|date| JsonValue::from(date.to_string())),
        "TIME" => owned
            .try_decode::<time::Time>()
            .map(|time| JsonValue::from(time.to_string())),
        "TIMESTAMP" => owned
            .try_decode::<time::PrimitiveDateTime>()
            .map(|date_time| JsonValue::from(date_time.to_string())),
        "TIMESTAMPTZ" => owned
            .try_decode::<time::OffsetDateTime>()
            .map(|date_time| JsonValue::from(date_time.to_string())),
        "JSON" | "JSONB" => owned.try_decode::<JsonValue>(),
        "NUMERIC" | "DECIMAL" => owned
            .try_decode::<rust_decimal::Decimal>()
            .map(decode::decimal),
        "BYTEA" => owned
            .try_decode::<Vec<u8>>()
            .map(|bytes| decode::bytes(bytes.as_slice())),
        // An array (its name ends in `[]`) or a binary-only type: reading it
        // as text would hand JS its bytes, so refuse the row.
        _ if binary(&ty) => {
            return Err(Error::decode(column, &ty, "unsupported column type"));
        }
        // An enum, a domain, or another type whose wire format is text.
        _ => owned.try_decode_unchecked::<String>().map(JsonValue::from),
    };
    decoded.map_err(|error| Error::decode(column, &ty, error))
}

/// Whether PostgreSQL sends `ty` as binary this crate cannot read as text.
fn binary(ty: &str) -> bool {
    ty.ends_with("[]")
        || matches!(
            ty,
            "INTERVAL"
                | "TIMETZ"
                | "MONEY"
                | "BIT"
                | "VARBIT"
                | "RECORD"
                | "INET"
                | "CIDR"
                | "MACADDR"
                | "MACADDR8"
                | "JSONPATH"
                | "POINT"
                | "LSEG"
                | "PATH"
                | "BOX"
                | "POLYGON"
                | "LINE"
                | "CIRCLE"
                | "INT4RANGE"
                | "INT8RANGE"
                | "NUMRANGE"
                | "TSRANGE"
                | "TSTZRANGE"
                | "DATERANGE"
        )
}
