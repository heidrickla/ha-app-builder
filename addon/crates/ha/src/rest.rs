//! JSON over HTTP with the bearer token: Core's REST API and the Supervisor API.

use std::time::Duration;

use reqwest::header::{AUTHORIZATION, HeaderValue};
use reqwest::{Method, StatusCode};
use serde_json::Value;

use crate::endpoint::Secret;
use crate::error::{Error, Result};
use crate::ws::ensure_crypto;

const BODY_LIMIT: usize = 300;

#[derive(Clone)]
pub struct Rest {
    client: reqwest::Client,
    base: String,
    auth: HeaderValue,
}

impl Rest {
    pub fn new(base: &str, token: &Secret, timeout: Duration) -> Result<Self> {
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
            client,
            base: base.trim_end_matches('/').to_owned(),
            auth,
        })
    }

    /// `body` is sent as JSON when present. An empty reply body is `null`.
    pub async fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value> {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .header(AUTHORIZATION, self.auth.clone());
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
