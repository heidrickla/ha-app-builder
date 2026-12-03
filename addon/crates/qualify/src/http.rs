//! The few HTTP calls the qualification makes to a model server.

use std::sync::Once;
use std::time::Duration;

use serde_json::Value;

use crate::text::snippet;

/// What a request came back with.
#[derive(Debug, Clone)]
pub(crate) enum Reply {
    /// No answer: the connection failed or timed out. Carries no URL, so no credential.
    Transport(String),
    Http {
        status: u16,
        body: String,
    },
}

impl Reply {
    /// The JSON body of a 2xx answer.
    pub fn json(&self) -> Option<Value> {
        match self {
            Self::Http { status, body } if (200..300).contains(status) => {
                serde_json::from_str(body).ok()
            }
            _ => None,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            Self::Transport(_) => None,
        }
    }

    /// A short description for a failure line.
    pub fn describe(&self) -> String {
        match self {
            Self::Transport(why) => why.clone(),
            Self::Http { status, body } => {
                let text = snippet(body, 120);
                if text.is_empty() {
                    format!("HTTP {status}")
                } else {
                    format!("HTTP {status}: {text}")
                }
            }
        }
    }
}

pub(crate) struct Http {
    client: reqwest::Client,
    key: Option<String>,
    timeout: Duration,
}

fn ensure_crypto() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

impl Http {
    pub fn new(key: Option<&str>, timeout: Duration) -> Result<Self, String> {
        ensure_crypto();
        // A model server answers where it is asked. A redirect would carry the bearer key to
        // whatever host it names, so none is followed.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.without_url().to_string())?;
        Ok(Self {
            client,
            key: key.filter(|k| !k.is_empty()).map(str::to_owned),
            timeout,
        })
    }

    pub async fn get(&self, url: &str, query: &[(&str, &str)]) -> Reply {
        let request = self.client.get(url).query(query);
        self.send(request, self.timeout).await
    }

    pub async fn post(&self, url: &str, body: &Value, timeout: Option<Duration>) -> Reply {
        let request = self.client.post(url).json(body);
        self.send(request, timeout.unwrap_or(self.timeout)).await
    }

    async fn send(&self, mut request: reqwest::RequestBuilder, timeout: Duration) -> Reply {
        request = request.timeout(timeout);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(e) => return Reply::Transport(transport_text(e)),
        };
        let status = response.status().as_u16();
        match response.text().await {
            Ok(body) => Reply::Http { status, body },
            Err(e) => Reply::Transport(transport_text(e)),
        }
    }
}

fn transport_text(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "the server did not answer in time".into()
    } else if e.is_connect() {
        "could not connect to the server".into()
    } else {
        format!("the request failed: {}", e.without_url())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// Answers every request with `reply`, counting them; returns its address.
    async fn serve(reply: String, hits: Arc<AtomicUsize>) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let reply = reply.clone();
                let hits = hits.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = socket.read(&mut buf).await;
                    hits.fetch_add(1, Ordering::SeqCst);
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        addr
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed() {
        let elsewhere = Arc::new(AtomicUsize::new(0));
        let target = serve(
            "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok".into(),
            elsewhere.clone(),
        )
        .await;
        let asked = Arc::new(AtomicUsize::new(0));
        let server = serve(
            format!(
                "HTTP/1.1 302 Found\r\nlocation: http://{target}/steal\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            ),
            asked.clone(),
        )
        .await;
        let http = Http::new(Some("sk-secret"), Duration::from_secs(5)).unwrap();
        let reply = http.get(&format!("http://{server}/v1/models"), &[]).await;
        assert_eq!(reply.status(), Some(302), "the redirect is the answer");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(
            elsewhere.load(Ordering::SeqCst),
            0,
            "the host the redirect names was never contacted"
        );
        let post = http
            .post(
                &format!("http://{server}/v1/chat"),
                &serde_json::json!({}),
                None,
            )
            .await;
        assert_eq!(post.status(), Some(302));
        assert_eq!(elsewhere.load(Ordering::SeqCst), 0);
    }
}
