//! The App Builder add-on server.
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        None => {}
        Some("--version") => {
            let stand_in = if supervise::STAND_IN { " stand-in" } else { "" };
            println!("app-builder {}{stand_in}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("app-builder: unknown argument {other}");
            return ExitCode::from(2);
        }
    }
    // The warden's channel is taken off standard input before anything can start a child, and
    // the options come from the warden: the options file holds Home Assistant's token.
    let options = match supervise::connect().and_then(|()| supervise::options()) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(e) => {
            eprintln!("app-builder: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cfg = builder::Config::from_env(options);
    tracing_subscriber::fmt()
        .with_max_level(cfg.log_level)
        .with_target(false)
        .init();
    match builder::run(cfg).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            tracing::error!("{message}");
            ExitCode::FAILURE
        }
    }
}
