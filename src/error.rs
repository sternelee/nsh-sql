//! What a call fails with, and how it reaches JS.

use std::fmt;

use nsh_core::element::codes;
use nsh_core::prelude::JsError;

/// A failure of this nshm.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) enum Error {
    /// The URL is not one of the schemes this crate knows.
    InvalidUrl(String),
    /// The scheme is known, but its Cargo feature is off.
    #[cfg_attr(
        all(feature = "sqlite", feature = "mysql", feature = "postgres"),
        allow(dead_code)
    )]
    DriverDisabled(&'static str),
    /// A relative SQLite path, but the app has no data directory.
    #[cfg_attr(not(feature = "sqlite"), allow(dead_code))]
    NoDataDir,
    /// A handle's URL that `Database.load` never opened.
    DatabaseNotLoaded(String),
    /// The database does not exist and `Database.load` was told not to
    /// create it.
    #[cfg_attr(
        not(any(feature = "sqlite", feature = "mysql", feature = "postgres")),
        allow(dead_code)
    )]
    DatabaseDoesNotExist(String),
    /// The SQLite file's folder could not be made.
    Io(std::io::Error),
    /// sqlx failed: connecting, preparing, executing or decoding a row.
    #[cfg(not(target_arch = "wasm32"))]
    Sqlx(sqlx::Error),
    /// A column holds a type this crate cannot hand to JS.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        not(any(feature = "sqlite", feature = "mysql", feature = "postgres")),
        allow(dead_code)
    )]
    Decode {
        column: String,
        ty: String,
        message: String,
    },
}

impl Error {
    /// A column that could not be read, with what it holds.
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "sqlite", feature = "mysql", feature = "postgres")
    ))]
    pub(crate) fn decode(column: &str, ty: &str, message: impl fmt::Display) -> Self {
        Error::Decode {
            column: column.to_string(),
            ty: ty.to_string(),
            message: message.to_string(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidUrl(url) => write!(
                f,
                "invalid database URL `{}`: expected `sqlite:<path>`, `mysql://…` or `postgres://…`",
                redact(url)
            ),
            Error::DriverDisabled(driver) => write!(
                f,
                "nsh-sql was built without the `{driver}` driver: enable its Cargo feature"
            ),
            Error::NoDataDir => write!(
                f,
                "a relative SQLite path needs the app's data directory, which this app has none of; use an absolute path"
            ),
            Error::DatabaseNotLoaded(url) => write!(
                f,
                "database `{url}` is not loaded: call `Database.load` first"
            ),
            Error::DatabaseDoesNotExist(url) => {
                write!(f, "database {url} does not exist")
            }
            Error::Io(e) => write!(f, "the SQLite file's folder could not be made: {e}"),
            #[cfg(not(target_arch = "wasm32"))]
            Error::Sqlx(e) => write!(f, "{e}"),
            #[cfg(not(target_arch = "wasm32"))]
            Error::Decode {
                column,
                ty,
                message,
            } => write!(f, "column `{column}` ({ty}) could not be read: {message}"),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            #[cfg(not(target_arch = "wasm32"))]
            Error::Sqlx(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        Error::Sqlx(e)
    }
}

impl From<Error> for JsError {
    fn from(e: Error) -> Self {
        let message = e.to_string();
        match e {
            // The app is fine: this build of the nshm has no such driver.
            Error::DriverDisabled(_) => JsError::Error(message).with_code(codes::UNAVAILABLE),
            Error::InvalidUrl(_) | Error::NoDataDir => JsError::Type(message),
            // A database failure: the message is the driver's own ("no such
            // table: notes"), which is what the app branches on.
            _ => JsError::Error(message).with_code("ERR_SQL"),
        }
    }
}

/// A connection URL with the credentials in its authority masked, so an
/// error message can name the connection.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn redact(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    match rest[..authority_end].rsplit_once('@') {
        Some((userinfo, _)) => match userinfo.split_once(':') {
            Some((user, _)) => {
                format!("{scheme}://{user}:***@{}", &rest[userinfo.len() + 1..])
            }
            None => url.to_string(),
        },
        None => url.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn credentials_are_masked() {
        assert_eq!(
            redact("postgres://user:hunter2@host/db"),
            "postgres://user:***@host/db"
        );
        assert_eq!(
            redact("postgres://user:hunter2@host/db?sslmode=require"),
            "postgres://user:***@host/db?sslmode=require"
        );
        // The last `@` separates the authority; a credential may contain one.
        assert_eq!(
            redact("postgres://user:p@ss@host/db"),
            "postgres://user:***@host/db"
        );
    }

    #[test]
    fn urls_without_credentials_stay() {
        assert_eq!(redact("postgres://user@host/db"), "postgres://user@host/db");
        assert_eq!(
            redact("postgres://host/db?user=a@b"),
            "postgres://host/db?user=a@b"
        );
        assert_eq!(redact("sqlite:app.db"), "sqlite:app.db");
    }
}
