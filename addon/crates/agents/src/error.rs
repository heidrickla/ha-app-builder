use std::io;
use std::time::Duration;

/// Failures of the agent runners, the MCP server and sign-in. Messages never carry a
/// credential.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not start {program}: {source}")]
    Spawn { program: String, source: io::Error },
    #[error("the agent closed its connection before the turn ended")]
    Closed,
    #[error("unexpected message from the agent: {0}")]
    Protocol(String),
    #[error("the agent answered with an error: {0}")]
    Rpc(String),
    #[error("no answer within {0:?}")]
    Timeout(Duration),
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Runs blocking file work off the async executor; a panic or cancel in it is an [`Error`].
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    rootfs::blocking::run(work)
        .await
        .map_err(|e| Error::Unavailable(format!("File work did not finish: {e}")))
}
