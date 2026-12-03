//! The sockets this process can receive on, read from the kernel, and the registry of the ones a
//! test started on purpose. A socket the source makes by any means (`TcpListener::bind`,
//! `TcpSocket::listen`, a renamed `axum::serve`, a Unix stream or datagram socket, a UDP socket,
//! a raw or a packet socket) shows up here, so the check is by effect and not by the text of the
//! source. A socket a handler binds for one request and drops again is caught by a [`Sampler`],
//! which reads the tables over and over for as long as the requests run.
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use builder::routes::LISTENERS;

/// What a registered socket is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// The builder's own HTTP listener, whose requests are the route table's.
    Builder,
    /// A fake of some other service that a test serves.
    Fixture(&'static str),
    /// A listener of `builder::routes::LISTENERS`, named by its `site`.
    Declared(&'static str),
}

/// The sockets the tests have started in this process. The lock is held for the whole of an
/// environment's start, so a check never sees a socket that is bound and not yet registered.
pub static REGISTRY: tokio::sync::Mutex<Vec<(SocketAddr, Kind)>> =
    tokio::sync::Mutex::const_new(Vec::new());

/// A listening or receiving socket of this process.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Socket {
    /// `tcp`, `udp`, `unix`, `raw` or `packet`.
    pub kind: &'static str,
    /// The address, or the path of a Unix socket.
    pub name: String,
    pub inode: u64,
}

/// Inodes of the sockets this process holds a file descriptor for.
fn own_socket_inodes() -> BTreeSet<u64> {
    let mut out = BTreeSet::new();
    for entry in std::fs::read_dir("/proc/self/fd").unwrap().flatten() {
        if let Ok(target) = std::fs::read_link(entry.path()) {
            let text = target.to_string_lossy();
            if let Some(inode) = text
                .strip_prefix("socket:[")
                .and_then(|rest| rest.strip_suffix(']'))
                .and_then(|n| n.parse().ok())
            {
                out.insert(inode);
            }
        }
    }
    out
}

/// `0100007F:1F90`, or the 32-digit form of an IPv6 address, as the kernel writes it: each
/// 32-bit word in host byte order.
pub fn parse_addr(text: &str) -> Option<SocketAddr> {
    let (host, port) = text.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let word = |s: &str| u32::from_str_radix(s, 16).ok().map(u32::swap_bytes);
    let ip = match host.len() {
        8 => IpAddr::V4(Ipv4Addr::from(word(host)?)),
        32 => {
            let mut octets = [0u8; 16];
            for i in 0..4 {
                let part = word(&host[i * 8..i * 8 + 8])?.to_be_bytes();
                octets[i * 4..i * 4 + 4].copy_from_slice(&part);
            }
            IpAddr::V6(Ipv6Addr::from(octets))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

/// Rows of `/proc/net/{tcp,tcp6,udp,udp6,raw,raw6}` that receive: a TCP socket that listens
/// (state 0A), a UDP socket bound and not connected (state 07, no remote address), and every
/// raw socket, which receives whatever its protocol is sent to the host.
fn inet_rows(file: &str, kind: &'static str, mine: &BTreeSet<u64>, out: &mut Vec<Socket>) {
    let Ok(text) = std::fs::read_to_string(format!("/proc/net/{file}")) else {
        return;
    };
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let (local, remote, state) = (cols[1], cols[2], cols[3]);
        let open = match kind {
            "tcp" => state == "0A",
            "raw" => true,
            _ => state == "07" && remote.ends_with(":0000") && remote.starts_with("00000000"),
        };
        let Some(inode) = cols[9].parse::<u64>().ok().filter(|i| mine.contains(i)) else {
            continue;
        };
        if open {
            out.push(Socket {
                kind,
                name: parse_addr(local).map_or_else(|| local.to_owned(), |a| a.to_string()),
                inode,
            });
        }
    }
}

/// Rows of `/proc/net/packet`: every packet socket receives frames from a device.
fn packet_rows(mine: &BTreeSet<u64>, out: &mut Vec<Socket>) {
    let Ok(text) = std::fs::read_to_string("/proc/net/packet") else {
        return;
    };
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        let Some(inode) = cols
            .get(8)
            .and_then(|n| n.parse::<u64>().ok())
            .filter(|i| mine.contains(i))
        else {
            continue;
        };
        out.push(Socket {
            kind: "packet",
            name: format!("proto={} iface={}", cols[3], cols[4]),
            inode,
        });
    }
}

/// Rows of `/proc/net/unix` that receive: a stream socket that listens (the flags column holds
/// 0x10000, SO_ACCEPTCON), and a datagram or sequenced-packet socket that has a name.
fn unix_rows(mine: &BTreeSet<u64>, out: &mut Vec<Socket>) {
    let Ok(text) = std::fs::read_to_string("/proc/net/unix") else {
        return;
    };
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 7 {
            continue;
        }
        let flags = u64::from_str_radix(cols[3], 16).unwrap_or(0);
        let stream = u64::from_str_radix(cols[4], 16).unwrap_or(1) == 1;
        let named = cols.len() > 7;
        let Some(inode) = cols[6].parse::<u64>().ok().filter(|i| mine.contains(i)) else {
            continue;
        };
        if flags & 0x10000 != 0 || (!stream && named) {
            out.push(Socket {
                kind: "unix",
                name: cols.get(7).copied().unwrap_or("(unnamed)").to_owned(),
                inode,
            });
        }
    }
}

/// Every socket of this process that accepts connections or receives datagrams or frames.
pub fn listening_sockets() -> Vec<Socket> {
    let mine = own_socket_inodes();
    let mut out = Vec::new();
    for (file, kind) in [
        ("tcp", "tcp"),
        ("tcp6", "tcp"),
        ("udp", "udp"),
        ("udp6", "udp"),
        ("raw", "raw"),
        ("raw6", "raw"),
    ] {
        inet_rows(file, kind, &mine, &mut out);
    }
    packet_rows(&mine, &mut out);
    unix_rows(&mine, &mut out);
    out.sort();
    out.dedup();
    out
}

/// Holds one test at a time that makes or counts sockets of its own in this process, so the
/// sockets of one are never read as another's when the tests share a process.
pub static QUIET: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Reads the socket tables over and over on a thread of its own, from [`Sampler::start`] to
/// [`Sampler::finish`], and keeps every socket it ever saw. A handler that binds a socket for
/// one request, or a datagram or raw socket nobody asked for, is in the set although it is gone
/// before the run ends.
pub struct Sampler {
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<BTreeMap<(&'static str, String), Socket>>>,
    reads: Arc<AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn note(seen: &Mutex<BTreeMap<(&'static str, String), Socket>>) {
    for socket in listening_sockets() {
        seen.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry((socket.kind, socket.name.clone()))
            .or_insert(socket);
    }
}

impl Sampler {
    pub fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(BTreeMap::new()));
        let reads = Arc::new(AtomicU64::new(0));
        let thread = {
            let (stop, seen, reads) = (stop.clone(), seen.clone(), reads.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    note(&seen);
                    reads.fetch_add(1, Ordering::SeqCst);
                    std::thread::yield_now();
                }
            })
        };
        Self {
            stop,
            seen,
            reads,
            thread: Some(thread),
        }
    }

    /// Reads the tables now, on this thread: before and after a request.
    pub fn note(&self) {
        note(&self.seen);
    }

    /// Stops and returns every socket seen, and how many times the tables were read.
    pub fn finish(mut self) -> (Vec<Socket>, u64) {
        self.note();
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        (
            seen.values().cloned().collect(),
            self.reads.load(Ordering::SeqCst),
        )
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Where a declared listener is, found from the running core. A new row of `LISTENERS` has to
/// say here how its socket is found, or the test fails.
pub fn declared_addr(site: &str, core: &builder::Core) -> SocketAddr {
    match site {
        "agents/src/mcp.rs" => core.mcp.local_addr(),
        other => panic!(
            "routes::LISTENERS names {other}, and tests/support/listeners.rs does not know its socket"
        ),
    }
}

/// The sockets of `seen` that are neither registered nor declared. Empty when the process
/// receives only where a test started it on purpose: the builder, its declared listeners and
/// the fixtures. Only an address (TCP or UDP) can be registered, so any other socket is
/// unaccounted.
pub async fn unaccounted(seen: &[Socket]) -> Vec<Socket> {
    let registry = REGISTRY.lock().await;
    let known: BTreeSet<String> = registry.iter().map(|(addr, _)| addr.to_string()).collect();
    let declared: BTreeSet<&str> = registry
        .iter()
        .filter_map(|(_, kind)| match kind {
            Kind::Declared(site) => Some(*site),
            _ => None,
        })
        .collect();
    for listener in LISTENERS {
        assert!(
            declared.contains(listener.site),
            "{} is declared in routes::LISTENERS and no test environment registered it",
            listener.name
        );
    }
    assert!(
        registry.iter().any(|(_, kind)| *kind == Kind::Builder),
        "no environment registered the builder's listener"
    );
    seen.iter()
        .filter(|s| !(matches!(s.kind, "tcp" | "udp") && known.contains(&s.name)))
        .cloned()
        .collect()
}
