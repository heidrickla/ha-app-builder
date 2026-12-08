//! ab-broker, the HA broker (architecture section 2, "Processes"): the one process of the
//! add-on that holds Home Assistant's token.
//!
//! The warden starts it as its own user (`programs::BROKER_ID`) with no capability, its
//! channel to the builder on standard input and, on standard output, the read end of the pipe
//! the warden wrote the token to. Before it takes a request it checks that it holds nothing
//! else: no other descriptor, its user's uids and gids, no capability, an empty environment.
//! It makes itself not dumpable, reads the handoff to its end, says it is ready, and serves the
//! builder's typed operations ([`ha::broker`]) until the builder closes the channel.
#![deny(clippy::disallowed_methods)]

use std::io::Write as _;
use std::process::ExitCode;

use ha::broker::{Handoff, Kept};
use protocol::{Channel, Role, check_role, supervisor};

/// The user it must run as. A stand-in build, for tests, runs as whichever user started it,
/// but never root.
fn check_user(uid: u32) -> Result<(), String> {
    if uid == 0 {
        return Err("the HA broker never runs as root".to_owned());
    }
    if !cfg!(feature = "stand-in") && uid != programs::BROKER_ID {
        return Err(format!(
            "the HA broker runs as uid {}, not {uid}",
            programs::BROKER_ID
        ));
    }
    Ok(())
}

/// The handoff, refused when it names a stand-in Supervisor outside a stand-in build.
fn parse_handoff(bytes: &[u8]) -> Result<Handoff, String> {
    let handoff: Handoff =
        serde_json::from_slice(bytes).map_err(|e| format!("the handoff does not parse: {e}"))?;
    if !cfg!(feature = "stand-in") && handoff.supervisor_base.is_some() {
        return Err("only a stand-in build takes a stand-in Supervisor".to_owned());
    }
    Ok(handoff)
}

/// The state directory the handoff names, where what each app owns outlives the broker. With
/// none, or one that cannot be opened or read as the broker's own, the broker serves on but
/// makes and removes no owned item, and says why to each that asks: never notes that last only
/// as long as it does.
fn kept(state: Option<&str>) -> Kept {
    let kept = match state {
        None => Kept::failed("the warden named no state directory"),
        Some(dir) => Kept::open(std::path::Path::new(dir)),
    };
    if let Some(why) = kept.fault() {
        tracing::warn!("the HA broker makes and removes no owned item: {why}");
    }
    kept
}

fn start() -> Result<(), String> {
    let uid = protocol::start::uid();
    check_user(uid)?;
    protocol::start::check_self_alone(uid)?;
    // No process of its user, nor the builder, may trace it or read its memory.
    protocol::start::not_dumpable().map_err(|e| format!("cannot make itself undumpable: {e}"))?;
    let chan = protocol::start::take_stdin()
        .and_then(Channel::new)
        .map_err(|e| format!("standard input is not a channel: {e}"))?;
    let warden = chan.peer().map_err(|e| e.to_string())?.uid.as_raw();
    let pipe = protocol::start::take_stdout()
        .map_err(|e| format!("no handoff on standard output: {e}"))?;
    check_role(std::os::fd::AsFd::as_fd(&pipe), Role::PipeRead, warden)
        .map_err(|e| format!("the handoff is not the warden's pipe: {e}"))?;
    let bytes = protocol::start::read_to_end(pipe, protocol::start::MAX_HANDOFF)
        .map_err(|e| format!("cannot read the handoff: {e}"))?;
    let handoff = parse_handoff(&bytes)?;
    drop(bytes);
    let address = handoff.address();
    let socket = if handoff.supervisor_socket {
        let (_, mut fds) = chan
            .recv::<supervisor::Offer>()
            .map_err(|e| e.to_string())?;
        let file = fds
            .pop()
            .ok_or("the Supervisor connection channel is missing")?;
        Some(supervisor::Connector::new(
            Channel::new(file).map_err(|e| e.to_string())?,
        ))
    } else {
        None
    };
    // An add-on not yet configured still serves, so the builder can say what is missing. The
    // broker answers it as a configuration fault, so it keeps only what is missing.
    let endpoint = handoff.endpoint(socket).map_err(|e| match e {
        ha::Error::Config(why) => why,
        other => other.to_string(),
    });
    let kept = kept(handoff.state.as_deref());
    drop(handoff);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start its runtime: {e}"))?;
    runtime.block_on(async move {
        ha::broker::ready(&chan).map_err(|e| format!("cannot reach the warden: {e}"))?;
        let served = ha::broker::serve(chan, address, endpoint, kept).map_err(|e| e.to_string())?;
        served.closed().await;
        Ok::<(), String>(())
    })
}

/// The entry point of `ab-broker`.
#[must_use]
pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => {}
        ["--version"] => {
            let stand_in = if cfg!(feature = "stand-in") {
                " stand-in"
            } else {
                ""
            };
            println!("ab-broker {}{stand_in}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("ab-broker: usage: ab-broker [--version]");
            return ExitCode::from(2);
        }
    }
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            let _ = writeln!(std::io::stderr(), "ab-broker: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_broker_never_runs_as_root_and_without_stand_ins_only_as_its_own_user() {
        assert!(check_user(0).unwrap_err().contains("root"));
        assert!(check_user(programs::BROKER_ID).is_ok());
        assert_eq!(check_user(4242).is_ok(), cfg!(feature = "stand-in"));
    }

    /// Without a state directory it can keep, the broker never falls back to
    /// notes that last only as long as it does: it is failed, and says why.
    #[test]
    fn a_broker_without_a_state_directory_it_can_keep_is_failed() {
        assert!(
            kept(None)
                .fault()
                .is_some_and(|f| f.contains("no state directory"))
        );
        let missing = kept(Some("/nonexistent/ab-broker-state"));
        assert!(missing.fault().is_some_and(|f| f.contains("cannot open")));
    }

    #[test]
    fn a_stand_in_supervisor_is_taken_only_by_a_stand_in_build() {
        let plain = br#"{"mode": "supervisor", "token": "t"}"#;
        assert!(parse_handoff(plain).is_ok());
        let stand_in =
            br#"{"mode": "supervisor", "token": "t", "supervisor_base": "http://127.0.0.1:1"}"#;
        assert_eq!(parse_handoff(stand_in).is_ok(), cfg!(feature = "stand-in"));
        assert!(parse_handoff(br#"{"mode": "supervisor", "path": "/x"}"#).is_err());
    }
}
