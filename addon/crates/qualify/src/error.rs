use std::io;

/// A fault in running the qualification itself, as opposed to a requirement the model
/// missed (that is a refusal inside the [`crate::Qualification`]).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("{0}")]
    Setup(String),
    #[error("io: {0}")]
    Io(#[from] io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
