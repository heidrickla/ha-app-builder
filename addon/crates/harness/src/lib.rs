//! The App Builder check harness: page composition, a mock home with the integration's
//! enforcement, and headless Chromium running the render, accessibility and acceptance checks.
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod assets;
pub mod browser;
pub mod cdp;
pub mod fixtures;
pub mod history;
pub mod icons;
pub mod mock;
pub mod page;
pub mod run;
pub mod session;
pub mod side;
pub mod suite;
pub mod time;

pub use page::ComposeError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Chromium would not start or refused a command.
    #[error("browser: {0}")]
    Browser(String),
    /// The page threw while the harness read it.
    #[error("page: {0}")]
    Page(String),
    #[error("compose: {0}")]
    Compose(#[from] ComposeError),
    #[error("{0}")]
    Other(String),
}
