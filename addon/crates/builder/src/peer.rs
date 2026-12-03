//! Supervisor's ingress proxy is the only peer allowed in Supervisor mode (architecture
//! section 2); a container install takes any peer and relies on the sign-in.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

pub const SUPERVISOR_PEER: Ipv4Addr = Ipv4Addr::new(172, 30, 32, 2);

/// Whether a connection from `ip` may reach the builder.
#[must_use]
pub fn allowed(supervisor_mode: bool, ip: IpAddr) -> bool {
    !supervisor_mode || ip.to_canonical() == IpAddr::V4(SUPERVISOR_PEER)
}

pub async fn guard(
    State(supervisor_mode): State<bool>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    if allowed(supervisor_mode, peer.ip()) {
        next.run(request).await
    } else {
        (
            StatusCode::FORBIDDEN,
            "Only Home Assistant's Supervisor may reach the builder.",
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_supervisor_passes_in_supervisor_mode() {
        let supervisor: IpAddr = "172.30.32.2".parse().unwrap();
        let mapped: IpAddr = "::ffff:172.30.32.2".parse().unwrap();
        let other: IpAddr = "172.30.32.3".parse().unwrap();
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        assert!(allowed(true, supervisor));
        assert!(allowed(true, mapped));
        assert!(!allowed(true, other));
        assert!(!allowed(true, loopback));
        assert!(allowed(false, other));
    }
}
