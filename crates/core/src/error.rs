//! What went wrong: a message for people, a kind for programs, and sometimes a
//! hint about what may help.

use std::fmt;
use std::io;

/// What sort of thing went wrong, for programs that want to react to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Settings that make no sense, or not together.
    Usage,
    /// A database, backup, file or host does not exist.
    NotFound,
    PermissionDenied,
    /// A wrong password or key, or none.
    Authentication,
    /// The other side cannot be reached, or the connection broke for good.
    Connection,
    /// A program that is needed, such as `pg_dump`, is not there.
    ToolMissing,
    /// Such a program failed.
    ToolFailed,
    /// Versions that do not fit together.
    Incompatible,
    /// Something is in the way, such as data in the database to restore into.
    Conflict,
    /// Another drain works at the same place.
    Busy,
    /// Contents do not match their checksum.
    Corrupt,
    /// A file with a schema is not written as it has to be.
    Syntax,
    DiskFull,
    /// Stopped by the caller, or by the time limit.
    Cancelled,
    #[default]
    Other,
}

const KINDS: [(ErrorKind, &str); 15] = [
    (ErrorKind::Usage, "usage"),
    (ErrorKind::NotFound, "not_found"),
    (ErrorKind::PermissionDenied, "permission_denied"),
    (ErrorKind::Authentication, "authentication"),
    (ErrorKind::Connection, "connection"),
    (ErrorKind::ToolMissing, "tool_missing"),
    (ErrorKind::ToolFailed, "tool_failed"),
    (ErrorKind::Incompatible, "incompatible"),
    (ErrorKind::Conflict, "conflict"),
    (ErrorKind::Busy, "busy"),
    (ErrorKind::Corrupt, "corrupt"),
    (ErrorKind::Syntax, "syntax"),
    (ErrorKind::DiskFull, "disk_full"),
    (ErrorKind::Cancelled, "cancelled"),
    (ErrorKind::Other, "other"),
];

impl ErrorKind {
    /// The name in lower case, such as `not_found`. It never changes.
    pub fn as_str(self) -> &'static str {
        let entry = KINDS.iter().find(|(kind, _)| *kind == self);
        entry.map_or("other", |(_, name)| name)
    }

    fn of_io(e: &io::Error) -> Self {
        use io::ErrorKind::*;
        match e.kind() {
            NotFound => Self::NotFound,
            PermissionDenied | ReadOnlyFilesystem => Self::PermissionDenied,
            StorageFull | QuotaExceeded => Self::DiskFull,
            ConnectionRefused | ConnectionReset | ConnectionAborted | NotConnected | TimedOut
            | HostUnreachable | NetworkUnreachable | NetworkDown => Self::Connection,
            NotADirectory | IsADirectory | AlreadyExists | DirectoryNotEmpty => Self::Conflict,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    message: String,
    kind: ErrorKind,
    hint: Option<String>,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: ErrorKind::Other,
            hint: None,
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// What may help. Not every error has one.
    pub fn hint(&self) -> Option<&str> {
        self.hint.as_deref()
    }

    /// `{"code":"not_found","message":"…","hint":null}`
    pub fn to_json(&self) -> String {
        self.as_json().to_string()
    }

    pub(crate) fn as_json(&self) -> serde_json::Value {
        serde_json::json!({
            "code": self.kind.as_str(),
            "message": self.message,
            "hint": self.hint,
        })
    }

    pub(crate) fn of(self, kind: ErrorKind) -> Self {
        Self { kind, ..self }
    }

    pub(crate) fn with_hint(self, hint: impl Into<String>) -> Self {
        Self {
            hint: Some(hint.into()),
            ..self
        }
    }

    pub(crate) fn context(self, context: impl fmt::Display) -> Self {
        Self {
            message: format!("{context}: {}", self.message),
            ..self
        }
    }

    /// For the way through `Read` and `Write`; `From<io::Error>` takes it out again.
    pub(crate) fn into_io(self) -> io::Error {
        io::Error::other(self)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        if let Some(ours) = e.get_ref().and_then(|e| e.downcast_ref::<Error>()) {
            return ours.clone();
        }
        Self::new(e.to_string()).of(ErrorKind::of_io(&e))
    }
}

impl From<dsync::ErrorKind> for ErrorKind {
    fn from(kind: dsync::ErrorKind) -> Self {
        match kind {
            dsync::ErrorKind::Usage => Self::Usage,
            dsync::ErrorKind::NotFound => Self::NotFound,
            dsync::ErrorKind::PermissionDenied => Self::PermissionDenied,
            dsync::ErrorKind::Authentication => Self::Authentication,
            dsync::ErrorKind::Connection => Self::Connection,
            dsync::ErrorKind::NotInstalled => Self::ToolMissing,
            dsync::ErrorKind::Incompatible => Self::Incompatible,
            dsync::ErrorKind::Conflict => Self::Conflict,
            dsync::ErrorKind::Corrupt => Self::Corrupt,
            dsync::ErrorKind::DiskFull => Self::DiskFull,
            dsync::ErrorKind::Cancelled => Self::Cancelled,
            _ => Self::Other,
        }
    }
}

impl From<dsync::Error> for Error {
    fn from(e: dsync::Error) -> Self {
        Self {
            message: e.to_string(),
            kind: e.kind().into(),
            hint: e.hint().map(str::to_string),
        }
    }
}

pub(crate) trait Context<T> {
    fn context(self, context: impl fmt::Display) -> Result<T>;
}

impl<T, E: Into<Error>> Context<T> for Result<T, E> {
    fn context(self, context: impl fmt::Display) -> Result<T> {
        self.map_err(|e| e.into().context(context))
    }
}

macro_rules! err {
    ($kind:ident, $($t:tt)*) => {
        $crate::error::Error::new(format!($($t)*)).of($crate::ErrorKind::$kind)
    };
}

macro_rules! bail {
    ($kind:ident, $($t:tt)*) => { return Err($crate::error::err!($kind, $($t)*)) };
}

pub(crate) use {bail, err};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_io() {
        let e = err!(Corrupt, "bad {}", 1).with_hint("look");
        let back = Error::from(e.clone().into_io());
        assert_eq!(back, e);
        assert_eq!(back.context("x").to_string(), "x: bad 1");
        let missing = std::fs::File::open("does/not/exist").context("open");
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::NotFound);
        for (kind, name) in KINDS {
            assert_eq!(kind.as_str(), name);
        }
    }
}
