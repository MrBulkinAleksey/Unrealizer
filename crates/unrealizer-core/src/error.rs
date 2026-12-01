//! Library-wide error type. Every parse path returns `Result`; nothing panics on
//! malformed input. Errors carry the byte offset where parsing failed so callers
//! can pinpoint the corrupt region of a package.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ParseError {
    #[error(
        "unexpected end of input at offset {offset}: needed {needed} byte(s), had {available}"
    )]
    UnexpectedEof {
        offset: u64,
        needed: usize,
        available: usize,
    },

    #[error("invalid data at offset {offset}: {message}")]
    InvalidData { offset: u64, message: String },

    #[error("unsupported package version {version} at offset {offset}")]
    UnsupportedVersion { offset: u64, version: i32 },

    #[error("compact index at offset {offset} exceeds maximum encoded length (5 bytes)")]
    CompactIndexTooLong { offset: u64 },

    #[error("string at offset {offset} has an invalid or excessive length: {length}")]
    InvalidStringLength { offset: u64, length: i64 },

    #[error("string at offset {offset} is not valid UTF-16: {message}")]
    InvalidStringEncoding { offset: u64, message: String },

    #[error("compression codec not implemented: {codec}")]
    UnsupportedCompression { codec: &'static str },

    #[error("unsupported: {0}")]
    Unsupported(String),

    #[error("decompression failed at offset {offset}: {message}")]
    DecompressionFailed { offset: u64, message: String },

    #[error("table index {index} out of range at offset {offset}: table has {len} entries")]
    IndexOutOfRange { offset: u64, index: i64, len: usize },

    #[error("export `{name}` not found in package")]
    MissingExport { name: String },

    #[error("not implemented: {message}")]
    NotImplemented { offset: u64, message: String },

    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, ParseError>;
