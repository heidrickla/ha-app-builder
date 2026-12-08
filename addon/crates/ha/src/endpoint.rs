//! Where Home Assistant is and how to sign in: the two run modes of architecture section 2.

use std::fmt;

use protocol::supervisor::Connector;

use crate::error::{Error, Result};

/// An access token. It prints as its length so that no log line or error can leak it.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({} chars)", self.0.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Inside Supervisor: the app's Unix socket and Core proxy routes.
    Supervisor,
    /// Standalone: a URL and a long-lived access token of an admin user.
    Container,
}

#[derive(Debug, Clone)]
pub struct Endpoint {
    pub mode: Mode,
    /// Base of the REST API, ending in `/api`.
    pub rest_base: String,
    pub ws_url: String,
    /// Base of the Supervisor API, Supervisor mode only.
    pub supervisor_base: Option<String>,
    pub token: Secret,
    pub(crate) socket: Option<Connector>,
}

impl Endpoint {
    #[must_use]
    pub fn supervisor(socket: Connector) -> Self {
        Self {
            mode: Mode::Supervisor,
            rest_base: "http://supervisor/core/api".into(),
            ws_url: "ws://supervisor/core/websocket".into(),
            supervisor_base: Some("http://supervisor".into()),
            token: Secret::new(""),
            socket: Some(socket),
        }
    }

    /// Supervisor mode with every API at `base` (`http://host:port`), as the test Home Assistant
    /// of `ha::testing` serves them. Only a stand-in build of the HA broker accepts it.
    pub fn supervisor_at(base: &str, token: Secret) -> Result<Self> {
        let base = base.trim().trim_end_matches('/');
        let Some(host) = base.strip_prefix("http://") else {
            return Err(Error::Config(
                "a stand-in Supervisor is reached over http://".into(),
            ));
        };
        Ok(Self {
            mode: Mode::Supervisor,
            rest_base: format!("{base}/api"),
            ws_url: format!("ws://{host}/api/websocket"),
            supervisor_base: Some(base.to_owned()),
            token,
            socket: None,
        })
    }

    /// The base URL of Home Assistant in Container mode, such as `http://ha.local:8123`.
    #[must_use]
    pub fn ha_url(&self) -> Option<String> {
        (self.mode == Mode::Container).then(|| self.rest_base.trim_end_matches("/api").to_owned())
    }

    /// `ha_url` is the base URL of Home Assistant, such as `http://homeassistant.example:8123`.
    pub fn container(ha_url: &str, token: Secret) -> Result<Self> {
        let base = ha_url.trim().trim_end_matches('/');
        let ws_base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            return Err(Error::Config(
                "the Home Assistant URL must start with http:// or https://".into(),
            ));
        };
        if token.is_empty() {
            return Err(Error::Config(
                "the Home Assistant access token is empty".into(),
            ));
        }
        Ok(Self {
            mode: Mode::Container,
            rest_base: format!("{base}/api"),
            ws_url: format!("{ws_base}/api/websocket"),
            supervisor_base: None,
            token,
            socket: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_never_prints_its_value() {
        let secret = Secret::new("abcdef");
        assert_eq!(format!("{secret:?}"), "Secret(6 chars)");
        let endpoint = Endpoint::supervisor_at("http://127.0.0.1:1", secret).unwrap();
        assert!(!format!("{endpoint:?}").contains("abcdef"));
    }

    #[test]
    fn container_urls_follow_the_scheme() {
        let e = Endpoint::container("https://ha.example.net:8123/", Secret::new("t")).unwrap();
        assert_eq!(e.rest_base, "https://ha.example.net:8123/api");
        assert_eq!(e.ws_url, "wss://ha.example.net:8123/api/websocket");
        let e = Endpoint::container("http://10.0.0.2:8123", Secret::new("t")).unwrap();
        assert_eq!(e.ws_url, "ws://10.0.0.2:8123/api/websocket");
        assert!(Endpoint::container("ha.local", Secret::new("t")).is_err());
        assert!(Endpoint::container("http://ha.local", Secret::new("")).is_err());
    }

    #[test]
    fn a_stand_in_supervisor_serves_every_api_at_its_base() {
        let e = Endpoint::supervisor_at("http://127.0.0.1:9/", Secret::new("t")).unwrap();
        assert_eq!(e.mode, Mode::Supervisor);
        assert_eq!(e.rest_base, "http://127.0.0.1:9/api");
        assert_eq!(e.ws_url, "ws://127.0.0.1:9/api/websocket");
        assert_eq!(e.supervisor_base.as_deref(), Some("http://127.0.0.1:9"));
        assert_eq!(e.ha_url(), None);
        assert!(Endpoint::supervisor_at("https://x", Secret::new("t")).is_err());
        let c = Endpoint::container("http://ha:8123/", Secret::new("t")).unwrap();
        assert_eq!(c.ha_url().as_deref(), Some("http://ha:8123"));
    }
}
