//! The App Builder add-on server: the HTTP API, the build loop that drives the agents and the
//! checks, publishing through the integration, and the health check.
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod accounting;
pub mod asks;
pub mod auth;
pub mod build;
pub mod checks_engine;
pub mod config;
pub mod error;
pub mod events;
pub mod fsx;
pub mod ha_handle;
pub mod health;
pub mod library;
pub mod ownership;
pub mod peer;
pub mod plan;
pub mod preview;
pub mod providers;
pub mod publish;
pub mod qualification;
pub mod qualifier;
pub mod readback;
pub mod regression;
pub mod routes;
pub mod routes_settings;
pub mod skills;
pub mod sse;
pub mod state;
pub mod summary;
pub mod ui;
pub mod util;
pub mod workspace;

use std::net::SocketAddr;
use std::sync::{Arc, Once};

use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

pub use config::Config;
pub use routes::router;
pub use state::Core;

/// Installs the TLS provider once; `reqwest` and the Home Assistant client both need it.
pub fn init_tls() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Another provider installed first is fine.
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Serves `core` on `listener` until `stop` is cancelled.
///
/// # Errors
/// The listener fails.
pub async fn serve(
    core: Arc<Core>,
    listener: TcpListener,
    stop: CancellationToken,
) -> std::io::Result<()> {
    axum::serve(
        listener,
        router(core).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move { stop.cancelled().await })
    .await
}

/// Starts everything and runs until SIGTERM or Ctrl-C.
///
/// # Errors
/// The data directory, the MCP server or the listener cannot be set up.
pub async fn run(cfg: Config) -> Result<(), String> {
    let listen = cfg.listen;
    let mode = cfg.mode;
    let qualifier = Arc::new(qualification::LocalQualifier::new());
    if cfg.run_as.is_some() {
        // A browser left by an earlier run of the add-on would still hold uid 1002.
        let _ = rootfs::blocking::run(|| {
            supervise::sweep_uid(
                harness::browser::CHROMIUM_ID,
                std::time::Duration::from_secs(5),
            )
        })
        .await;
    }
    let core = Core::new(cfg, qualifier.clone()).await?;
    attach_broker(&core).await;
    qualifier.attach(&core).await;
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|e| format!("cannot listen on {listen}: {e}"))?;
    tracing::info!(
        "app-builder {} listening on {listen} ({} mode)",
        env!("CARGO_PKG_VERSION"),
        if mode == ha::Mode::Supervisor {
            "supervisor"
        } else {
            "container"
        }
    );
    let stop = CancellationToken::new();
    let health = tokio::spawn(health::run(core.clone(), stop.clone()));
    let signal = stop.clone();
    tokio::spawn(async move {
        shutdown().await;
        signal.cancel();
    });
    let served = serve(core, listener, stop.clone()).await;
    stop.cancel();
    let _ = health.await;
    served.map_err(|e| format!("server stopped: {e}"))
}

/// Takes the builder's channel to the HA broker from the warden. Without it the builder still
/// serves, and says that Home Assistant cannot be reached.
async fn attach_broker(core: &Core) {
    let client = supervise::broker()
        .await
        .and_then(|(fd, _pid)| ha::broker::Client::from_fd(fd));
    match client {
        Ok(client) => core.ha.attach(client),
        Err(e) => {
            tracing::error!("there is no channel to the HA broker: {e}");
            *core
                .connect_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(format!("there is no channel to the HA broker: {e}"));
        }
    }
}

/// Resolves on SIGTERM (Supervisor stop) or Ctrl-C.
async fn shutdown() {
    use tokio::signal::unix::{SignalKind, signal};

    let term = async {
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        () = term => {},
        _ = tokio::signal::ctrl_c() => {},
    }
}
