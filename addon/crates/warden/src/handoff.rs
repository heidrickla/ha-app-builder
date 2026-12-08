//! The warden's start in two steps, so that no secret stays with it.
//!
//! The first step (`ab-warden`) reads Supervisor's socket or the standalone address and token
//! from `AB_HA_URL` and `AB_HA_TOKEN` or the options file. It
//! writes them to a pipe as the broker's handoff, and the options without them to a second pipe
//! as the builder's; it sends both read ends on a socket pair and execs itself as
//! `ab-warden held` with the other end of the pair on standard input and an environment without
//! the secrets: every variable whose value holds one is gone, and a fingerprint of each takes
//! their place, so the starts it serves can still be refused a secret. A process's /proc
//! environ is the one its exec gave it, so the first step's leaves with it. The first step also
//! makes the broker's state directory, `broker` in the data directory, the broker's user's and
//! closed to every other, and names it in the handoff.
//!
//! The second step reads neither pipe. It hands the handoff to the broker it starts and closes
//! its own copy before it starts the builder, and gives the builder its options once
//! ([`protocol::Op::Options`]).

use std::ffi::OsString;
use std::os::fd::AsFd as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

/// The word of the second step.
pub(crate) const HELD: &str = "held";
/// The fingerprints of the secrets, in the second step's environment.
pub(crate) const SECRETS_KEY: &str = "AB_WARDEN_SECRETS";
/// The mode the broker reaches Home Assistant in, for the builder: `supervisor` or `container`.
pub(crate) const MODE_KEY: &str = "AB_HA_MODE";

/// The variables that hold Home Assistant's token or address, and in a stand-in build the
/// test's stand-ins for them. None of them reaches the second step.
fn secret_keys() -> &'static [&'static str] {
    if cfg!(feature = "stand-in") {
        &[
            "SUPERVISOR_TOKEN",
            "SUPERVISOR_SOCKET",
            "HASSIO_TOKEN",
            "AB_HA_TOKEN",
            "AB_HA_URL",
            "AB_TOKEN_STAND_IN",
            "AB_STAND_IN_SUPERVISOR",
        ]
    } else {
        &[
            "SUPERVISOR_TOKEN",
            "SUPERVISOR_SOCKET",
            "HASSIO_TOKEN",
            "AB_HA_TOKEN",
            "AB_HA_URL",
        ]
    }
}

/// What the first step read: the broker's handoff and every secret value in it or beside it.
pub(crate) struct Read {
    pub(crate) handoff: Value,
    pub(crate) secrets: Vec<String>,
    pub(crate) mode: &'static str,
    pub(crate) supervisor_socket: bool,
}

/// Reads the sources the add-on is configured by: the environment, then the options file.
pub(crate) fn read(env: &dyn Fn(&str) -> Option<String>, options: &Value) -> Read {
    let some = |v: Option<String>| v.filter(|v| !v.trim().is_empty());
    let option = |key: &str| some(options.get(key).and_then(Value::as_str).map(str::to_owned));
    let mut secrets: Vec<String> = ["SUPERVISOR_TOKEN", "HASSIO_TOKEN", "AB_HA_TOKEN"]
        .iter()
        .filter_map(|k| some(env(k)))
        .collect();
    if cfg!(feature = "stand-in")
        && let Some(stand_in) = some(env("AB_TOKEN_STAND_IN"))
    {
        secrets.push(stand_in);
    }
    if let Some(token) = option("ha_token") {
        secrets.push(token);
    }
    // The address people open Home Assistant at: the sign-in host in a container, and the
    // QR code's origin in either mode.
    let url = some(env("AB_HA_URL")).or_else(|| option("ha_url"));
    let socket = env("SUPERVISOR_SOCKET");
    let supervisor_socket = socket.as_deref() == Some(protocol::supervisor::PATH);
    let legacy_token = some(env("SUPERVISOR_TOKEN"));
    let stand_in = cfg!(feature = "stand-in")
        .then(|| some(env("AB_STAND_IN_SUPERVISOR")).zip(legacy_token.clone()))
        .flatten();
    if socket.is_some()
        || legacy_token.is_some()
        || env("HASSIO_TOKEN").is_some()
        || env(MODE_KEY).as_deref() == Some("supervisor")
    {
        let handoff = match (supervisor_socket, stand_in) {
            (false, Some((base, token))) if socket.is_none() => {
                json!({"mode": "supervisor", "ha_url": url, "supervisor_base": base, "token": token})
            }
            _ => {
                json!({"mode": "supervisor", "ha_url": url, "supervisor_socket": supervisor_socket})
            }
        };
        return Read {
            handoff,
            secrets,
            mode: "supervisor",
            supervisor_socket,
        };
    }
    let token = some(env("AB_HA_TOKEN")).or_else(|| option("ha_token"));
    Read {
        handoff: json!({"mode": "container", "ha_url": url, "token": token.unwrap_or_default()}),
        secrets,
        mode: "container",
        supervisor_socket: false,
    }
}

/// The base of the polynomial hash that finds where a secret may start.
const BASE: u64 = 0x0000_0100_0000_01b3;

fn rolling(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |h: u64, &b| {
        h.wrapping_mul(BASE).wrapping_add(u64::from(b))
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut out, b| {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
            out
        })
}

/// One secret as the second step knows it: its length, a 64-bit polynomial hash that finds the
/// places it may start, and its SHA-256, which decides. Neither gives the secret back.
#[derive(Clone, PartialEq, Eq)]
struct Print {
    len: usize,
    rolling: u64,
    sha: String,
}

/// The secrets the warden was started with, by fingerprint, which no start may carry in an
/// argument or a value.
#[derive(Clone, PartialEq, Eq, Default)]
pub(crate) struct Secrets(Vec<Print>);

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} secrets", self.0.len())
    }
}

impl Secrets {
    /// The shortest value taken as a secret; anything shorter would match ordinary text.
    pub(crate) const SHORTEST: usize = 16;

    pub(crate) fn of(values: &[String]) -> Self {
        let mut prints: Vec<Print> = values
            .iter()
            .filter(|v| v.len() >= Self::SHORTEST)
            .map(|v| Print {
                len: v.len(),
                rolling: rolling(v.as_bytes()),
                sha: sha256_hex(v.as_bytes()),
            })
            .collect();
        prints.dedup();
        Self(prints)
    }

    /// The fingerprints as one value: `len:rolling:sha`, comma-separated.
    pub(crate) fn encode(&self) -> String {
        self.0
            .iter()
            .map(|p| format!("{}:{:016x}:{}", p.len, p.rolling, p.sha))
            .collect::<Vec<_>>()
            .join(",")
    }

    pub(crate) fn decode(text: &str) -> Self {
        Self(
            text.split(',')
                .filter_map(|one| {
                    let mut parts = one.split(':');
                    let len = parts.next()?.parse().ok()?;
                    let rolling = u64::from_str_radix(parts.next()?, 16).ok()?;
                    let sha = parts.next()?.to_owned();
                    (len >= Self::SHORTEST && sha.len() == 64).then_some(Print {
                        len,
                        rolling,
                        sha,
                    })
                })
                .collect(),
        )
    }

    /// The second step's, from its environment.
    pub(crate) fn held() -> Self {
        std::env::var(SECRETS_KEY)
            .map(|text| Self::decode(&text))
            .unwrap_or_default()
    }

    fn holds(&self, value: &[u8]) -> bool {
        self.0.iter().any(|p| {
            if value.len() < p.len {
                return false;
            }
            let high = (1..p.len).fold(1u64, |h, _| h.wrapping_mul(BASE));
            let mut h = rolling(&value[..p.len]);
            for start in 0..=value.len() - p.len {
                if h == p.rolling && sha256_hex(&value[start..start + p.len]) == p.sha {
                    return true;
                }
                if let Some(&next) = value.get(start + p.len) {
                    h = h
                        .wrapping_sub(u64::from(value[start]).wrapping_mul(high))
                        .wrapping_mul(BASE)
                        .wrapping_add(u64::from(next));
                }
            }
            false
        })
    }

    pub(crate) fn in_any<'a>(&self, mut values: impl Iterator<Item = &'a str>) -> bool {
        values.any(|v| self.holds(v.as_bytes()))
    }
}

/// The second step's environment: the first's without the secrets' variables and without any
/// value that holds a secret, with the mode and the fingerprints.
pub(crate) fn held_env(
    vars: impl Iterator<Item = (OsString, OsString)>,
    read: &Read,
) -> Vec<(OsString, OsString)> {
    let plain: Vec<&String> = read
        .secrets
        .iter()
        .filter(|s| s.len() >= Secrets::SHORTEST)
        .collect();
    let mut out: Vec<(OsString, OsString)> = vars
        .filter(|(k, v)| {
            let key = k.to_string_lossy();
            let value = v.to_string_lossy();
            !secret_keys().contains(&key.as_ref())
                && key != SECRETS_KEY
                && key != MODE_KEY
                && !plain.iter().any(|s| value.contains(s.as_str()))
        })
        .collect();
    out.push((MODE_KEY.into(), read.mode.into()));
    out.push((
        SECRETS_KEY.into(),
        Secrets::of(&read.secrets).encode().into(),
    ));
    out
}

/// The options Home Assistant's address and token are taken out of: the HA broker has them.
const BROKERS_OPTIONS: [&str; 2] = ["ha_url", "ha_token"];

/// The builder's options: the file's, without the broker's.
pub(crate) fn builder_options(options: &Value) -> Value {
    let mut out = match options {
        Value::Object(map) => Value::Object(map.clone()),
        _ => json!({}),
    };
    if let Some(map) = out.as_object_mut() {
        for key in BROKERS_OPTIONS {
            map.remove(key);
        }
    }
    out
}

/// The add-on's data directory.
fn data_dir() -> PathBuf {
    std::env::var_os("AB_DATA").map_or_else(|| PathBuf::from("/data"), PathBuf::from)
}

/// The options file, as the add-on's data directory has it.
fn options(data: &Path) -> Value {
    std::fs::read(data.join("options.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The HA broker's state directory, in the data directory.
const BROKER_STATE: &str = "broker";

/// Makes the HA broker's state directory in `data`, its user's and closed to every other, and
/// returns its path; `None` without a broker or a data directory. Only the directory itself is
/// changed, through its descriptor, so root never opens what the broker keeps in it.
fn broker_state(data: &Path) -> Option<PathBuf> {
    let (uid, _) = crate::serve::Policy::add_on().broker()?;
    let root = rustix::process::geteuid().is_root();
    let made = (|| -> std::io::Result<()> {
        let tree = rootfs::Tree::open(data)?;
        let rel = Path::new(BROKER_STATE);
        tree.create_dir_all(rel, 0o700)?;
        if root {
            tree.chown(rel, uid, uid)?;
        }
        tree.set_mode(rel, 0o700)
    })();
    match made {
        Ok(()) => Some(data.join(BROKER_STATE)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            eprintln!("ab-warden: the HA broker's state directory cannot be made: {e}");
            None
        }
    }
}

/// The first step: reads the secrets, fills the handoff's and the options' pipes, and execs the
/// second step with `words`. It returns only when it could not.
pub(crate) fn first_step(words: &[&str]) -> String {
    use protocol::start::{MAX_HANDOFF, MAX_OPTIONS, filled_pipe};
    let data = data_dir();
    let options = options(&data);
    let mut read = read(&|k| std::env::var(k).ok(), &options);
    let builders = builder_options(&options);
    drop(options);
    if let Some(state) = broker_state(&data) {
        read.handoff["state"] = json!(state);
    }
    let (handoff, theirs) = match serde_json::to_vec(&read.handoff)
        .map_err(|e| format!("cannot write the handoff: {e}"))
        .and_then(|bytes| filled_pipe(&bytes, MAX_HANDOFF, "broker's handoff"))
        .and_then(|handoff| {
            let bytes = serde_json::to_vec(&builders)
                .map_err(|e| format!("cannot write the builder's options: {e}"))?;
            let options = filled_pipe(&bytes, MAX_OPTIONS, "builder's options")?;
            Ok((handoff, options))
        }) {
        Ok(pipes) => pipes,
        Err(why) => return why,
    };
    let (chan, stdin) = match protocol::Channel::pair() {
        Ok(pair) => pair,
        Err(e) => return format!("cannot make the second step's socket: {e}"),
    };
    // The socket holds the message after this end closes, until the second step takes it.
    let handed = protocol::Handed {
        supervisor_socket: read.supervisor_socket,
    };
    if let Err(e) = chan.send(&handed, &[handoff.as_fd(), theirs.as_fd()]) {
        return format!("cannot hand the pipes to the second step: {e}");
    }
    drop((chan, handoff, theirs));
    let env = held_env(std::env::vars_os(), &read);
    drop(read);
    let error = Command::new(Path::new("/proc/self/exe"))
        .arg0("ab-warden")
        .arg(HELD)
        .args(words)
        .env_clear()
        .envs(env)
        .stdin(Stdio::from(stdin))
        .exec();
    format!("cannot start its second step: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn supervisor_mode_carries_only_the_socket_and_never_falls_back_to_a_token() {
        let options = json!({"ha_url": "http://opt:8123", "ha_token": TOKEN});
        let r = read(
            &env_of(&[("SUPERVISOR_SOCKET", protocol::supervisor::PATH)]),
            &options,
        );
        assert_eq!(r.mode, "supervisor");
        assert!(r.supervisor_socket);
        assert_eq!(r.handoff["supervisor_socket"], true);
        assert!(r.handoff.get("token").is_none());
        for vars in [
            &[(MODE_KEY, "supervisor")][..],
            &[("SUPERVISOR_TOKEN", TOKEN)][..],
            &[("SUPERVISOR_SOCKET", "http://supervisor")][..],
            &[("SUPERVISOR_SOCKET", "/tmp/supervisor.sock")][..],
        ] {
            let missing = read(&env_of(vars), &options);
            assert_eq!(missing.mode, "supervisor");
            assert!(!missing.supervisor_socket);
            assert!(missing.handoff.get("token").is_none());
            assert!(missing.handoff.get("supervisor_base").is_none());
        }
    }

    #[test]
    fn standalone_uses_the_address_and_token_from_the_environment_or_options() {
        let r = read(
            &env_of(&[("AB_HA_URL", "http://ha:8123"), ("AB_HA_TOKEN", TOKEN)]),
            &Value::Null,
        );
        assert_eq!(r.mode, "container");
        assert_eq!(r.handoff["ha_url"], "http://ha:8123");
        let r = read(
            &env_of(&[]),
            &json!({"ha_url": "http://opt:8123", "ha_token": TOKEN}),
        );
        assert_eq!(r.handoff["ha_url"], "http://opt:8123");
        assert_eq!(r.handoff["token"], TOKEN);
        assert_eq!(r.secrets, vec![TOKEN.to_owned()]);
        let none = read(&env_of(&[]), &Value::Null);
        assert_eq!(none.handoff["token"], "");
        assert!(none.secrets.is_empty());
    }

    #[test]
    fn the_second_steps_environment_holds_no_secret_and_says_the_mode() {
        let r = read(
            &env_of(&[
                ("SUPERVISOR_TOKEN", TOKEN),
                ("SUPERVISOR_SOCKET", protocol::supervisor::PATH),
            ]),
            &Value::Null,
        );
        let vars = [
            ("PATH", "/usr/bin"),
            ("SUPERVISOR_TOKEN", TOKEN),
            ("SUPERVISOR_SOCKET", protocol::supervisor::PATH),
            ("HASSIO_TOKEN", TOKEN),
            ("OTHER", "Bearer 0123456789abcdef0123456789abcdef"),
            ("AB_HA_URL", "http://ha"),
            ("AB_HA_MODE", "forged"),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let env = held_env(vars.into_iter(), &r);
        let keys: Vec<String> = env
            .iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert_eq!(keys, ["PATH", MODE_KEY, SECRETS_KEY]);
        assert!(
            env.iter()
                .all(|(_, v)| !v.to_string_lossy().contains(TOKEN))
        );
        assert_eq!(env[1].1, "supervisor");
    }

    #[test]
    fn the_builders_options_keep_no_home_assistant_address_or_token() {
        let options = json!({"ha_url": "http://ha:8123", "ha_token": TOKEN, "log_level": "debug"});
        assert_eq!(builder_options(&options), json!({"log_level": "debug"}));
        assert_eq!(builder_options(&Value::Null), json!({}));
    }

    #[test]
    fn a_secret_is_found_by_its_fingerprint_anywhere_in_a_value() {
        let secrets = Secrets::decode(&Secrets::of(&[TOKEN.to_owned()]).encode());
        assert_eq!(secrets.0.len(), 1);
        assert!(!secrets.encode().contains(TOKEN));
        for holds in [
            TOKEN.to_owned(),
            format!("Bearer {TOKEN}"),
            format!("x{TOKEN}y"),
        ] {
            assert!(secrets.in_any([holds.as_str()].into_iter()), "{holds}");
        }
        for not in ["", "0123456789abcdef", "0123456789abcdef0123456789abcdeX"] {
            assert!(!secrets.in_any([not].into_iter()), "{not}");
        }
        // A short value is no secret: it would match ordinary text.
        assert!(Secrets::of(&["short".to_owned()]).0.is_empty());
        assert!(Secrets::decode("16:zz:00,nonsense").0.is_empty());
    }
}
