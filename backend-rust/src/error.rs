use serde::Serialize;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Serialize)]
pub struct Violation {
    pub field: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub enum Error {
    Invalid,
    Conversion(String),
    Parameters(Vec<Violation>),
    Malformed,
    Missing(&'static str),
    MissingKeyword,
    MediaType(String),
    NotAcceptable,
    Method(String),
    BodyLimit,
    Precondition,
    Rule(String),
    Unauthorized(&'static str),
    WechatRejected(i32),
    Wechat(&'static str, &'static str),
    NotFound(String),
    Conflict(&'static str),
    Contention,
    DataConflict,
    Timeout,
    UploadTimeout,
    OcrStorage,
    OcrAssist(&'static str),
    Limited(u64),
    Internal,
}

impl Error {
    pub fn rule(detail: impl Into<String>) -> Self {
        Self::Rule(detail.into())
    }
    pub fn bill(id: i64) -> Self {
        Self::NotFound(format!("Bill {id} does not exist"))
    }
    pub fn conversion(name: &str, value: &str) -> Self {
        let field = name.rsplit('.').next().unwrap_or(name);
        Self::Conversion(format!("Failed to convert '{field}' with value: '{value}'"))
    }
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        use sqlx::Error::*;
        // Never log bind values, SQL, connection URLs or database error details.
        match error {
            Database(db) => match db.code().as_deref() {
                Some("55P03" | "40P01" | "40001") => Self::Contention,
                Some("57014") => Self::Timeout,
                Some(s) if s.starts_with("23") => Self::DataConflict,
                _ => Self::Internal,
            },
            PoolTimedOut => Self::Timeout,
            _ => Self::Internal,
        }
    }
}
