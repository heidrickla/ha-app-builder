//! Core and Supervisor REST calls over HTTP.

use std::time::Duration;

use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use protocol::supervisor::Connector;
use reqwest::header::{AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST, HeaderValue};
use reqwest::{Method, StatusCode};
use serde_json::Value;

use crate::endpoint::Secret;
use crate::error::{Error, Result};
use crate::ws::ensure_crypto;

const BODY_LIMIT: usize = 300;

#[derive(Clone)]
pub struct Rest {
    transport: Transport,
    base: String,
}

#[derive(Clone)]
enum Transport {
    Tcp(reqwest::Client, HeaderValue),
    Supervisor(Connector, Duration),
}

impl Rest {
    pub fn new(
        base: &str,
        token: &Secret,
        socket: Option<Connector>,
        timeout: Duration,
    ) -> Result<Self> {
        let base = base.trim_end_matches('/').to_owned();
        if let Some(socket) = socket {
            return Ok(Self {
                transport: Transport::Supervisor(socket, timeout),
                base,
            });
        }
        ensure_crypto();
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(|_| {
                Error::Config("the access token has characters a header cannot carry".into())
            })?;
        auth.set_sensitive(true);
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(Error::transport)?;
        Ok(Self {
            transport: Transport::Tcp(client, auth),
            base,
        })
    }

    /// `body` is sent as JSON when present. An empty reply body is `null`.
    pub async fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let (status, text) = match &self.transport {
            Transport::Tcp(client, auth) => {
                let mut request = client
                    .request(method, url)
                    .header(AUTHORIZATION, auth.clone());
                if let Some(body) = body {
                    request = request.json(body);
                }
                let response = request
                    .send()
                    .await
                    .map_err(|e| Error::transport(e.without_url()))?;
                let status = response.status();
                let text = response
                    .text()
                    .await
                    .map_err(|e| Error::transport(e.without_url()))?;
                (status, text)
            }
            Transport::Supervisor(socket, timeout) => tokio::time::timeout(
                *timeout,
                request_over_socket(socket.clone(), method, &url, body),
            )
            .await
            .map_err(|_| Error::Timeout(*timeout))??,
        };
        if !status.is_success() {
            return Err(status_error(status, &text));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_str(&text)?)
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        self.request(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.request(Method::POST, path, Some(body)).await
    }

    pub async fn delete(&self, path: &str) -> Result<Value> {
        self.request(Method::DELETE, path, None).await
    }
}

async fn request_over_socket(
    socket: Connector,
    method: Method,
    url: &str,
    body: Option<&Value>,
) -> Result<(StatusCode, String)> {
    let url = url.parse::<hyper::Uri>().map_err(Error::transport)?;
    let mut request = hyper::Request::builder()
        .method(method)
        .uri(
            url.path_and_query()
                .map_or("/", hyper::http::uri::PathAndQuery::as_str),
        )
        .header(HOST, "supervisor")
        .header(CONNECTION, "close");
    let body = if let Some(body) = body {
        request = request.header(CONTENT_TYPE, "application/json");
        serde_json::to_vec(body)?
    } else {
        Vec::new()
    };
    let request = request
        .body(Full::new(Bytes::from(body)))
        .map_err(Error::transport)?;
    let stream = rootfs::blocking::run(move || socket.connect())
        .await
        .map_err(Error::transport)?
        .map_err(Error::transport)?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(Error::transport)?;
    let read = async move {
        let response = sender
            .send_request(request)
            .await
            .map_err(Error::transport)?;
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .map_err(Error::transport)?
            .to_bytes();
        Ok((status, String::from_utf8_lossy(&body).into_owned()))
    };
    let (response, _) = tokio::join!(read, connection);
    response
}

fn status_error(status: StatusCode, body: &str) -> Error {
    let mut body: String = body.chars().take(BODY_LIMIT).collect();
    body.retain(|c| !c.is_control());
    Error::Status {
        status: status.as_u16(),
        body,
    }
}

impl Error {
    /// True for an HTTP 404 from the REST client.
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Status { status: 404, .. }) || self.code() == Some("not_found")
    }
}
