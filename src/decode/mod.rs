//! Driver values as JSON.
//!
//! SQL has many more column types than JSON, and a row is handed to JS as an
//! object of JSON values. Each driver module turns its own types into JSON
//! the way `tauri-plugin-sql` does, so an app ported from it sees the same
//! shapes: integers as numbers, blobs as arrays of numbers, dates and times
//! as their ISO 8601 text.

#[cfg(feature = "mysql")]
pub(crate) mod mysql;
#[cfg(feature = "postgres")]
pub(crate) mod postgres;
#[cfg(feature = "sqlite")]
pub(crate) mod sqlite;

/// A blob as an array of its byte values.
#[allow(dead_code)]
pub(crate) fn bytes(value: &[u8]) -> nsh_core::JsonValue {
    nsh_core::JsonValue::Array(value.iter().map(|byte| (*byte).into()).collect())
}

/// A float as a JSON number; NaN and the infinities have no JSON number, so
/// they keep their textual form instead of failing the whole row.
#[allow(dead_code)]
pub(crate) fn float(value: f64) -> nsh_core::JsonValue {
    match serde_json::Number::from_f64(value) {
        Some(number) => nsh_core::JsonValue::Number(number),
        None => nsh_core::JsonValue::String(value.to_string()),
    }
}

/// A decimal as a number, or, when it is too big or too precise for one, as
/// its exact text.
#[cfg(any(feature = "mysql", feature = "postgres"))]
pub(crate) fn decimal(value: rust_decimal::Decimal) -> nsh_core::JsonValue {
    use rust_decimal::prelude::ToPrimitive as _;

    match value.to_f64().and_then(serde_json::Number::from_f64) {
        Some(number) => nsh_core::JsonValue::Number(number),
        None => nsh_core::JsonValue::String(value.to_string()),
    }
}
