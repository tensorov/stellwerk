use std::fmt;

#[derive(Debug)]
pub enum RegistryError {
    Unavailable(String),
    Sqlite(String),
    Io(String),
    NotFound(String),
    Invalid(String),
    Unsupported(String),
    SignalFailed(String),
    NoLog(String),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(detail) => write!(f, "RunRegistryUnavailable: {detail}"),
            Self::Sqlite(detail) => write!(f, "RunRegistrySqlite: {detail}"),
            Self::Io(detail) => write!(f, "RunRegistryIo: {detail}"),
            Self::NotFound(detail) => write!(f, "RunNotFound: {detail}"),
            Self::Invalid(detail) => write!(f, "RunRegistryInvalid: {detail}"),
            Self::Unsupported(detail) => write!(f, "RunCancelUnsupported: {detail}"),
            Self::SignalFailed(detail) => write!(f, "RunCancelSignalFailed: {detail}"),
            Self::NoLog(detail) => write!(f, "RunNoLog: {detail}"),
        }
    }
}

impl std::error::Error for RegistryError {}

impl From<rusqlite::Error> for RegistryError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value.to_string())
    }
}
