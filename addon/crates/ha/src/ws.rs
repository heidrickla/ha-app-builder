//! The Home Assistant websocket client: authentication, request ids, command results,
//! subscriptions, reconnect with resubscribe, and a timeout per command.
//!
//! One task owns the socket. A command in flight when the connection drops fails with
//! `Disconnected` (it may or may not have run, so it is never replayed); a command queued
//! during the outage is sent after the reconnect; subscriptions are re-established.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::supervisor::Connector;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{self, Message};
use tracing::{debug, warn};

use crate::endpoint::{Endpoint, Secret};
use crate::error::{Error, Result};

trait SocketIo:
    Stream<Item = tungstenite::Result<Message>>
    + Sink<Message, Error = tungstenite::Error>
    + Send
    + Unpin
{
}

impl<T> SocketIo for T where
    T: Stream<Item = tungstenite::Result<Message>>
        + Sink<Message, Error = tungstenite::Error>
        + Send
        + Unpin
{
}

type Socket = Box<dyn SocketIo>;

/// Timing of the client; the defaults suit Home Assistant.
#[derive(Debug, Clone)]
pub struct WsOptions {
    /// How long a command, a subscribe or the first connect may take.
    pub command_timeout: Duration,
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
    /// Interval of Home Assistant `ping` messages; a connection with no inbound frame for
    /// `dead_after` is treated as lost.
    pub ping_every: Duration,
    pub dead_after: Duration,
    /// Events held for a slow consumer; beyond this, new events for it are dropped.
    pub event_buffer: usize,
}

impl Default for WsOptions {
    fn default() -> Self {
        Self {
            command_timeout: Duration::from_secs(30),
            reconnect_min: Duration::from_secs(1),
            reconnect_max: Duration::from_secs(30),
            ping_every: Duration::from_secs(30),
            dead_after: Duration::from_secs(90),
            event_buffer: 1024,
        }
    }
}

/// Whether the socket is up, and how many times it has been established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnState {
    pub connected: bool,
    pub generation: u64,
}

enum Cmd {
    Send {
        payload: Map<String, Value>,
        reply: oneshot::Sender<Result<Value>>,
    },
    Subscribe {
        key: u64,
        payload: Map<String, Value>,
        events: mpsc::Sender<Value>,
        reply: oneshot::Sender<Result<()>>,
    },
    Unsubscribe {
        key: u64,
    },
}

struct Shared {
    opts: WsOptions,
    next_key: AtomicU64,
    closed: Mutex<Option<String>>,
}

impl Shared {
    fn closed_error(&self) -> Error {
        let reason = self.closed.lock().map_or_else(|_| None, |g| g.clone());
        Error::Closed(reason.unwrap_or_else(|| "the client was shut down".into()))
    }
}

/// A handle on the websocket task. Clones share the connection; it closes when the last drops.
#[derive(Clone)]
pub struct WsClient {
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    shared: Arc<Shared>,
    state_rx: watch::Receiver<ConnState>,
}

/// Events of one subscription. Dropping it unsubscribes.
pub struct Subscription {
    events: mpsc::Receiver<Value>,
    key: u64,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
}

impl Subscription {
    /// The next event's `event` object, or `None` once the client is gone.
    pub async fn recv(&mut self) -> Option<Value> {
        self.events.recv().await
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(Cmd::Unsubscribe { key: self.key });
    }
}

impl WsClient {
    /// Connects and authenticates; fails when the first attempt does (a wrong token is
    /// `AuthFailed`). Later drops reconnect in the background.
    pub async fn connect(url: &str, token: Secret, opts: WsOptions) -> Result<Self> {
        Self::connect_to(url, token, None, opts).await
    }

    pub(crate) async fn connect_endpoint(endpoint: &Endpoint, opts: WsOptions) -> Result<Self> {
        Self::connect_to(
            &endpoint.ws_url,
            endpoint.token.clone(),
            endpoint.socket.clone(),
            opts,
        )
        .await
    }

    async fn connect_to(
        url: &str,
        token: Secret,
        connector: Option<Connector>,
        opts: WsOptions,
    ) -> Result<Self> {
        let socket =
            tokio::time::timeout(opts.command_timeout, open(url, &token, connector.as_ref()))
                .await
                .map_err(|_| Error::Timeout(opts.command_timeout))??;
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (state_tx, state_rx) = watch::channel(ConnState {
            connected: true,
            generation: 1,
        });
        let shared = Arc::new(Shared {
            opts,
            next_key: AtomicU64::new(1),
            closed: Mutex::new(None),
        });
        let actor = Actor {
            cmd_rx,
            shared: Arc::clone(&shared),
            state_tx,
            url: url.to_owned(),
            token,
            connector,
            subs: HashMap::new(),
            backlog: VecDeque::new(),
            generation: 1,
        };
        tokio::spawn(actor.run(socket));
        Ok(Self {
            cmd_tx,
            shared,
            state_rx,
        })
    }

    #[must_use]
    pub fn state(&self) -> ConnState {
        *self.state_rx.borrow()
    }

    #[must_use]
    pub fn watch_state(&self) -> watch::Receiver<ConnState> {
        self.state_rx.clone()
    }

    /// Sends a command (an object with `type`) and returns its `result`.
    pub async fn command(&self, payload: Value) -> Result<Value> {
        self.command_within(payload, self.shared.opts.command_timeout)
            .await
    }

    pub async fn command_within(&self, payload: Value, timeout: Duration) -> Result<Value> {
        let payload = into_object(payload)?;
        let (reply, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::Send { payload, reply })
            .map_err(|_| self.shared.closed_error())?;
        match tokio::time::timeout(timeout, rx).await {
            Err(_) => Err(Error::Timeout(timeout)),
            Ok(Err(_)) => Err(self.shared.closed_error()),
            Ok(Ok(result)) => result,
        }
    }

    /// Subscribes with `payload` (such as `{"type": "subscribe_events", "event_type": ...}`).
    pub async fn subscribe(&self, payload: Value) -> Result<Subscription> {
        let payload = into_object(payload)?;
        let key = self.shared.next_key.fetch_add(1, Ordering::Relaxed);
        let (events_tx, events) = mpsc::channel(self.shared.opts.event_buffer);
        let (reply, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::Subscribe {
                key,
                payload,
                events: events_tx,
                reply,
            })
            .map_err(|_| self.shared.closed_error())?;
        let timeout = self.shared.opts.command_timeout;
        match tokio::time::timeout(timeout, rx).await {
            Err(_) => {
                let _ = self.cmd_tx.send(Cmd::Unsubscribe { key });
                Err(Error::Timeout(timeout))
            }
            Ok(Err(_)) => Err(self.shared.closed_error()),
            Ok(Ok(Err(error))) => Err(error),
            Ok(Ok(Ok(()))) => Ok(Subscription {
                events,
                key,
                cmd_tx: self.cmd_tx.clone(),
            }),
        }
    }
}

fn into_object(payload: Value) -> Result<Map<String, Value>> {
    match payload {
        Value::Object(map) if map.contains_key("type") => Ok(map),
        _ => Err(Error::Protocol("a command is an object with a type".into())),
    }
}

async fn read_json(socket: &mut Socket) -> Result<Value> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => return Ok(serde_json::from_str(text.as_str())?),
            Some(Ok(Message::Close(_)) | Err(_)) | None => {
                return Err(Error::Transport(
                    "the connection closed during the handshake".into(),
                ));
            }
            Some(Ok(_)) => {}
        }
    }
}

/// Connects and runs the `auth` exchange.
async fn open(url: &str, token: &Secret, connector: Option<&Connector>) -> Result<Socket> {
    let mut socket: Socket = if let Some(connector) = connector {
        let connector = connector.clone();
        let stream = rootfs::blocking::run(move || connector.connect())
            .await
            .map_err(Error::transport)?
            .map_err(Error::transport)?;
        let (socket, _) = tokio_tungstenite::client_async(url, stream)
            .await
            .map_err(Error::transport)?;
        Box::new(socket)
    } else {
        let (socket, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(Error::transport)?;
        Box::new(socket)
    };
    let first = read_json(&mut socket).await?;
    if first["type"] != "auth_required" {
        return Err(Error::Protocol(
            "the server did not ask for authentication".into(),
        ));
    }
    let auth = if connector.is_some() {
        json!({"type": "auth"})
    } else {
        json!({"type": "auth", "access_token": token.expose()})
    };
    socket
        .send(Message::text(auth.to_string()))
        .await
        .map_err(Error::transport)?;
    let reply = read_json(&mut socket).await?;
    match reply["type"].as_str() {
        Some("auth_ok") => Ok(socket),
        Some("auth_invalid") => Err(Error::AuthFailed),
        _ => Err(Error::Protocol("unexpected reply to authentication".into())),
    }
}

enum Pending {
    Command(oneshot::Sender<Result<Value>>),
    Subscribe {
        key: u64,
        reply: Option<oneshot::Sender<Result<()>>>,
    },
    /// Pings and unsubscribes: the answer is not needed.
    Ignore,
}

impl Pending {
    fn abandoned(&self) -> bool {
        match self {
            Self::Command(reply) => reply.is_closed(),
            Self::Subscribe { .. } | Self::Ignore => false,
        }
    }
}

struct Sub {
    payload: Map<String, Value>,
    events: mpsc::Sender<Value>,
}

struct Conn {
    socket: Socket,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    /// Wire subscription id to subscription key.
    wire: HashMap<u64, u64>,
    last_seen: Instant,
}

impl Conn {
    fn new(socket: Socket) -> Self {
        Self {
            socket,
            next_id: 1,
            pending: HashMap::new(),
            wire: HashMap::new(),
            last_seen: Instant::now(),
        }
    }

    /// Sends one message with the next id. `false` means the socket is gone.
    async fn send(&mut self, mut payload: Map<String, Value>, pending: Pending) -> bool {
        let id = self.next_id;
        self.next_id += 1;
        payload.insert("id".into(), json!(id));
        let text = Value::Object(payload).to_string();
        self.pending.insert(id, pending);
        self.socket.send(Message::text(text)).await.is_ok()
    }
}

enum End {
    /// Every handle is gone.
    Closed,
    /// The connection dropped; reconnect.
    Lost,
}

struct Actor {
    cmd_rx: mpsc::UnboundedReceiver<Cmd>,
    shared: Arc<Shared>,
    state_tx: watch::Sender<ConnState>,
    url: String,
    token: Secret,
    connector: Option<Connector>,
    subs: HashMap<u64, Sub>,
    /// Commands that arrived while the socket was down.
    backlog: VecDeque<Cmd>,
    generation: u64,
}

impl Actor {
    async fn run(mut self, first: Socket) {
        let mut socket = Some(first);
        loop {
            let Some(open_socket) = (match socket.take() {
                Some(s) => Some(s),
                None => self.reconnect().await,
            }) else {
                return;
            };
            let _ = self.state_tx.send(ConnState {
                connected: true,
                generation: self.generation,
            });
            let mut conn = Conn::new(open_socket);
            let end = self.session(&mut conn).await;
            let _ = self.state_tx.send(ConnState {
                connected: false,
                generation: self.generation,
            });
            self.fail_pending(conn);
            if matches!(end, End::Closed) {
                return;
            }
            debug!("home assistant connection lost; reconnecting");
        }
    }

    /// Answers every request that was waiting on the lost connection.
    fn fail_pending(&mut self, conn: Conn) {
        for (_, pending) in conn.pending {
            match pending {
                Pending::Command(reply) => {
                    let _ = reply.send(Err(Error::Disconnected));
                }
                Pending::Subscribe {
                    key,
                    reply: Some(reply),
                } => {
                    self.subs.remove(&key);
                    let _ = reply.send(Err(Error::Disconnected));
                }
                Pending::Subscribe { reply: None, .. } | Pending::Ignore => {}
            }
        }
    }

    async fn reconnect(&mut self) -> Option<Socket> {
        let opts = self.shared.opts.clone();
        let mut delay = opts.reconnect_min;
        loop {
            let sleep = tokio::time::sleep(delay);
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    () = &mut sleep => break,
                    cmd = self.cmd_rx.recv() => match cmd {
                        Some(cmd) => self.backlog.push_back(cmd),
                        None => return None,
                    },
                }
            }
            match tokio::time::timeout(
                opts.command_timeout,
                open(&self.url, &self.token, self.connector.as_ref()),
            )
            .await
            {
                Ok(Ok(socket)) => {
                    self.generation += 1;
                    return Some(socket);
                }
                Ok(Err(Error::AuthFailed)) => {
                    warn!("home assistant refused the token on reconnect; giving up");
                    self.stop("authentication failed");
                    return None;
                }
                Ok(Err(error)) => warn!("reconnect failed: {error}"),
                Err(_) => warn!("reconnect timed out"),
            }
            delay = (delay * 2).min(opts.reconnect_max);
        }
    }

    fn stop(&mut self, reason: &str) {
        if let Ok(mut closed) = self.shared.closed.lock() {
            *closed = Some(reason.to_owned());
        }
        self.backlog.clear();
        self.cmd_rx.close();
    }

    async fn session(&mut self, conn: &mut Conn) -> End {
        let keys: Vec<u64> = self.subs.keys().copied().collect();
        for key in keys {
            let payload = self.subs[&key].payload.clone();
            if !conn
                .send(payload, Pending::Subscribe { key, reply: None })
                .await
            {
                return End::Lost;
            }
        }
        while let Some(cmd) = self.backlog.pop_front() {
            if !self.handle_cmd(conn, cmd).await {
                return End::Lost;
            }
        }
        let opts = self.shared.opts.clone();
        let mut ping = tokio::time::interval_at(Instant::now() + opts.ping_every, opts.ping_every);
        let mut sweep = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                message = conn.socket.next() => match message {
                    Some(Ok(Message::Text(text))) => {
                        conn.last_seen = Instant::now();
                        if !self.handle_text(conn, text.as_str()).await {
                            return End::Lost;
                        }
                    }
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return End::Lost,
                    Some(Ok(_)) => conn.last_seen = Instant::now(),
                },
                cmd = self.cmd_rx.recv() => {
                    let Some(cmd) = cmd else {
                        let _ = conn.socket.close().await;
                        return End::Closed;
                    };
                    if !self.handle_cmd(conn, cmd).await {
                        return End::Lost;
                    }
                }
                _ = ping.tick() => {
                    if conn.last_seen.elapsed() > opts.dead_after {
                        return End::Lost;
                    }
                    let mut payload = Map::new();
                    payload.insert("type".into(), json!("ping"));
                    if !conn.send(payload, Pending::Ignore).await {
                        return End::Lost;
                    }
                }
                _ = sweep.tick() => conn.pending.retain(|_, p| !p.abandoned()),
            }
        }
    }

    /// `false` means the socket failed.
    async fn handle_cmd(&mut self, conn: &mut Conn, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Send { payload, reply } => {
                if reply.is_closed() {
                    return true;
                }
                conn.send(payload, Pending::Command(reply)).await
            }
            Cmd::Subscribe {
                key,
                payload,
                events,
                reply,
            } => {
                if reply.is_closed() {
                    return true;
                }
                self.subs.insert(
                    key,
                    Sub {
                        payload: payload.clone(),
                        events,
                    },
                );
                conn.send(
                    payload,
                    Pending::Subscribe {
                        key,
                        reply: Some(reply),
                    },
                )
                .await
            }
            Cmd::Unsubscribe { key } => {
                self.subs.remove(&key);
                let wire = conn
                    .wire
                    .iter()
                    .find(|(_, k)| **k == key)
                    .map(|(id, _)| *id);
                match wire {
                    Some(id) => {
                        conn.wire.remove(&id);
                        let mut payload = Map::new();
                        payload.insert("type".into(), json!("unsubscribe_events"));
                        payload.insert("subscription".into(), json!(id));
                        conn.send(payload, Pending::Ignore).await
                    }
                    None => true,
                }
            }
        }
    }

    async fn handle_text(&mut self, conn: &mut Conn, text: &str) -> bool {
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            warn!("home assistant sent a message that is not JSON");
            return true;
        };
        let Some(id) = message["id"].as_u64() else {
            return true;
        };
        match message["type"].as_str() {
            Some("result") => self.handle_result(conn, id, &message),
            Some("event") => return self.handle_event(conn, id, &message).await,
            _ => {}
        }
        true
    }

    fn handle_result(&mut self, conn: &mut Conn, id: u64, message: &Value) {
        let Some(pending) = conn.pending.remove(&id) else {
            return;
        };
        let outcome = if message["success"].as_bool() == Some(true) {
            Ok(message.get("result").cloned().unwrap_or(Value::Null))
        } else {
            Err(Error::Command {
                code: message["error"]["code"]
                    .as_str()
                    .unwrap_or("unknown")
                    .to_owned(),
                message: message["error"]["message"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned(),
            })
        };
        match pending {
            Pending::Command(reply) => {
                let _ = reply.send(outcome);
            }
            Pending::Subscribe { key, reply } => {
                match &outcome {
                    Ok(_) => {
                        conn.wire.insert(id, key);
                    }
                    Err(_) => {
                        self.subs.remove(&key);
                    }
                }
                if let Some(reply) = reply {
                    let _ = reply.send(outcome.map(|_| ()));
                }
            }
            Pending::Ignore => {}
        }
    }

    async fn handle_event(&mut self, conn: &mut Conn, id: u64, message: &Value) -> bool {
        let Some(&key) = conn.wire.get(&id) else {
            return true;
        };
        let Some(sub) = self.subs.get(&key) else {
            return true;
        };
        let event = message.get("event").cloned().unwrap_or(Value::Null);
        match sub.events.try_send(event) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                warn!(
                    "a subscriber is {} events behind; dropping one",
                    self.shared.opts.event_buffer
                );
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.handle_cmd(conn, Cmd::Unsubscribe { key }).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rest::Rest;
    use rustls::NamedGroup;
    use tokio::io::AsyncReadExt as _;
    use tokio::net::TcpListener;

    /// The key exchange groups in the first `ClientHello` a peer on `listener` reads, in its order.
    async fn offered_groups(listener: TcpListener) -> Vec<NamedGroup> {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut acceptor = rustls::server::Acceptor::default();
        let mut buf = [0u8; 4096];
        loop {
            let read = stream.read(&mut buf).await.unwrap();
            assert!(read > 0, "the client closed before its hello was whole");
            acceptor.read_tls(&mut &buf[..read]).unwrap();
            if let Some(accepted) = acceptor.accept().map_err(|e| e.0).unwrap() {
                return accepted.client_hello().named_groups().unwrap().to_vec();
            }
        }
    }

    fn prefers_post_quantum(groups: &[NamedGroup]) {
        assert_eq!(groups[0], NamedGroup::X25519MLKEM768);
        assert!(groups.contains(&NamedGroup::X25519));
    }

    #[tokio::test]
    async fn the_websocket_and_rest_prefer_the_post_quantum_group_and_still_offer_x25519() {
        let token = Secret::new("invented-token");
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("wss://{}/api/websocket", peer.local_addr().unwrap());
        let (socket, groups) = tokio::join!(open(&url, &token, None), offered_groups(peer));
        assert!(socket.is_err());
        prefers_post_quantum(&groups);

        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("https://{}", peer.local_addr().unwrap());
        let rest = Rest::new(&base, &token, None, Duration::from_secs(10)).unwrap();
        let (reply, groups) = tokio::join!(
            rest.request(reqwest::Method::GET, "/api/", None),
            offered_groups(peer)
        );
        assert!(reply.is_err());
        prefers_post_quantum(&groups);
    }
}
