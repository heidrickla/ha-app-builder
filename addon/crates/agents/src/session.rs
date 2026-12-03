//! What every agent session has in common: the trait the build loop drives, the process
//! spawn, and the event pump that adds turn timeouts and a closing turn event when the agent
//! dies mid-turn.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use programs::RunsAs;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::ChildStderr;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::error::{Error, Result};
use crate::event::{AgentEvent, TurnEnd, TurnStatus};

/// The Unix user an agent runs as (uid 1001 in the add-on). Whose processes are swept with it
/// is the programs table's, not a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunAs {
    pub uid: u32,
    pub gid: u32,
}

/// A running agent. One round is one user message and the events up to the turn's end.
#[async_trait]
pub trait AgentSession: Send {
    /// Starts a turn with this message (the request, a confirmed plan, or check output).
    async fn send_round(&mut self, text: &str) -> Result<()>;
    /// The next event, or `None` once the agent is gone and everything was read. A turn that
    /// outlives its timeout, or whose agent dies, ends with a `TurnEnded` event.
    async fn next_event(&mut self) -> Option<AgentEvent>;
    /// Stops the agent now.
    async fn cancel(&mut self);
    /// Ends the session: the agent is told its input is over, and killed if it lingers.
    async fn close(&mut self);
}

/// A process to run: nothing but the listed environment reaches it.
#[derive(Debug, Clone)]
pub struct ProcessSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub run_as: Option<RunAs>,
}

/// Refuses a process that would start as a user the programs table does not give it.
pub(crate) fn check_run_as(spec: &ProcessSpec) -> Result<()> {
    // The agent's ids are the programs table's; a configuration that names others would
    // start the agent as a user that nothing sweeps and the workspace does not belong to.
    if let Some(run_as) = spec.run_as {
        if (Some(run_as.uid), Some(run_as.gid)) != (RunsAs::Agent.id(), RunsAs::Agent.id()) {
            return Err(Error::Config(format!(
                "the agent runs as {}:{} and the programs table says {}",
                run_as.uid,
                run_as.gid,
                programs::AGENT_ID
            )));
        }
        // A program of the table that is not the agent's would be started as the agent.
        if let Some(row) = programs::SPAWNED
            .iter()
            .find(|p| p.spawner == programs::Spawner::Builder && Path::new(p.path) == spec.program)
            && row.user != RunsAs::Agent
        {
            return Err(Error::Config(format!(
                "{} leaves {:?} processes in the programs table and is started as the agent",
                row.path, row.user
            )));
        }
    }
    Ok(())
}

pub(crate) async fn spawn_process(spec: &ProcessSpec) -> Result<supervise::Child> {
    check_run_as(spec)?;
    supervise::spawn(&supervise_spec(spec))
        .await
        .map_err(|source| Error::Spawn {
            program: spec.program.display().to_string(),
            source,
        })
}

/// The agent's user and its sweep come from the programs table. `run_as` says only that the
/// builder can drop to the agent here.
#[must_use]
pub fn supervise_spec(spec: &ProcessSpec) -> supervise::Spec {
    let mut out = match spec.run_as {
        Some(_) => supervise::Spec::for_user(RunsAs::Agent, &spec.program),
        None => supervise::Spec::for_user(RunsAs::Root, &spec.program),
    };
    out.set_args(spec.args.clone());
    out.set_env(spec.env.clone());
    out.set_cwd(Some(spec.cwd.clone()));
    out
}

/// The few variables a child needs to find programs; everything else is listed per agent.
pub(crate) fn base_env() -> Vec<(String, String)> {
    ["PATH", "SystemRoot"]
        .into_iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_owned(), v)))
        .collect()
}

pub(crate) type StderrTail = Arc<Mutex<VecDeque<String>>>;

/// Keeps the last lines of the agent's stderr for an error message. They are never logged.
pub(crate) fn tail_stderr(stderr: ChildStderr) -> StderrTail {
    let tail: StderrTail = Arc::default();
    let sink = tail.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut lines = sink.lock().unwrap_or_else(PoisonError::into_inner);
            if lines.len() >= 20 {
                lines.pop_front();
            }
            lines.push_back(line.chars().take(300).collect());
        }
    });
    tail
}

pub(crate) fn stderr_text(tail: &StderrTail) -> String {
    tail.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) enum Next {
    Event(AgentEvent),
    TimedOut,
    End,
}

/// Reads a run's events and keeps the turn bookkeeping.
pub(crate) struct Pump {
    rx: mpsc::UnboundedReceiver<AgentEvent>,
    timeout: Duration,
    deadline: Option<Instant>,
    in_turn: bool,
    closed: bool,
    cancelled: bool,
    pending: VecDeque<AgentEvent>,
    stderr: Option<StderrTail>,
}

impl Pump {
    pub fn new(rx: mpsc::UnboundedReceiver<AgentEvent>, timeout: Duration) -> Self {
        Self {
            rx,
            timeout,
            deadline: None,
            in_turn: false,
            closed: false,
            cancelled: false,
            pending: VecDeque::new(),
            stderr: None,
        }
    }

    pub fn with_stderr(mut self, tail: StderrTail) -> Self {
        self.stderr = Some(tail);
        self
    }

    pub fn in_turn(&self) -> bool {
        self.in_turn
    }

    pub fn begin_turn(&mut self) {
        self.in_turn = true;
        self.deadline = Some(Instant::now() + self.timeout);
    }

    pub fn mark_cancelled(&mut self) {
        self.cancelled = true;
    }

    /// The turn ended by timeout: close the books and give the event for it.
    pub fn timed_out(&mut self) -> AgentEvent {
        self.in_turn = false;
        self.deadline = None;
        self.cancelled = true;
        AgentEvent::TurnEnded(TurnEnd {
            status: TurnStatus::TimedOut,
            text: String::new(),
            error: Some(format!(
                "The turn did not end within {} minutes.",
                self.timeout.as_secs() / 60
            )),
            num_turns: None,
            permission_denials: 0,
        })
    }

    pub async fn next(&mut self) -> Next {
        if let Some(event) = self.pending.pop_front() {
            return Next::Event(self.observe(event));
        }
        if self.closed {
            return Next::End;
        }
        let got = match self.deadline {
            Some(deadline) => match tokio::time::timeout_at(deadline, self.rx.recv()).await {
                Ok(got) => got,
                Err(_) => return Next::TimedOut,
            },
            None => self.rx.recv().await,
        };
        if let Some(event) = got {
            Next::Event(self.observe(event))
        } else {
            self.closed = true;
            Next::End
        }
    }

    fn observe(&mut self, event: AgentEvent) -> AgentEvent {
        match &event {
            AgentEvent::TurnEnded(_) => {
                self.in_turn = false;
                self.deadline = None;
            }
            AgentEvent::Closed { .. } => {
                self.closed = true;
                if self.in_turn {
                    self.in_turn = false;
                    self.deadline = None;
                    let status = if self.cancelled {
                        TurnStatus::Interrupted
                    } else {
                        TurnStatus::Failed
                    };
                    let detail = self.stderr.as_ref().map(stderr_text).unwrap_or_default();
                    let error = if self.cancelled || detail.is_empty() {
                        "The agent stopped before the turn ended.".to_owned()
                    } else {
                        format!("The agent stopped before the turn ended: {detail}")
                    };
                    self.pending.push_back(event);
                    return AgentEvent::TurnEnded(TurnEnd {
                        status,
                        text: String::new(),
                        error: Some(error),
                        num_turns: None,
                        permission_denials: 0,
                    });
                }
            }
            _ => {}
        }
        event
    }
}

/// Waits for `owner` up to `grace`; a lingering agent is told to die first.
pub(crate) async fn wind_down(
    owner: &mut tokio::task::JoinHandle<()>,
    kill: &mut Option<tokio::sync::oneshot::Sender<()>>,
    grace: Duration,
) {
    if tokio::time::timeout(grace, &mut *owner).await.is_err() {
        if let Some(kill) = kill.take() {
            let _ = kill.send(());
        }
        let _ = owner.await;
    }
}

/// `Some(path)` as UTF-8 text for a command line.
pub(crate) fn path_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Hands a started child to a task that reads its stdout line by line, waits for it to
/// exit and reports the exit code. Sending on the returned channel, or dropping it, kills
/// the child's whole group; the group is ended when the child exits either way.
pub(crate) fn own_child(
    mut child: supervise::Child,
    stdout: tokio::process::ChildStdout,
    mut on_line: impl FnMut(String) + Send + 'static,
    on_close: impl FnOnce(Option<i32>) + Send + 'static,
) -> (
    tokio::task::JoinHandle<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();
    let owner = tokio::spawn(async move {
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                on_line(line);
            }
        });
        let status = tokio::select! {
            status = child.wait() => status.ok(),
            _ = kill_rx => {
                child.kill_group();
                child.wait().await.ok()
            }
        };
        // Whatever the agent started and left behind goes with it.
        child.end().await;
        // The pipe closes with the process, so every line has been handled after this.
        let _ = reader.await;
        on_close(status.and_then(|s| s.code()));
    });
    (owner, kill_tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use programs::Spawner;

    fn process(program: &str, run_as: Option<RunAs>) -> ProcessSpec {
        ProcessSpec {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: "/".into(),
            run_as,
        }
    }

    fn agent_rows() -> impl Iterator<Item = &'static programs::Program> {
        programs::SPAWNED
            .iter()
            .filter(|p| p.spawner == Spawner::Builder && p.confined_as == Some(Spawner::Agent))
    }

    #[test]
    fn the_spec_of_each_agent_program_has_the_user_and_sweep_of_its_table_row() {
        assert!(agent_rows().count() >= 2);
        supervise::sweep_table_users();
        for row in agent_rows() {
            let run_as = RunAs {
                uid: programs::AGENT_ID,
                gid: programs::AGENT_ID,
            };
            let spec = supervise_spec(&process(row.path, Some(run_as)));
            let id = row.user.id().expect("an agent row has a lower user");
            assert_eq!(spec.user(), Some(supervise::User { uid: id, gid: id }));
            assert_eq!(
                spec.sweep(),
                rootfs::is_root().then_some(id),
                "{}",
                row.path
            );
            let spec = supervise_spec(&process(row.path, None));
            assert_eq!((spec.user(), spec.sweep()), (None, None), "{}", row.path);
        }
    }

    #[tokio::test]
    async fn a_configured_user_other_than_the_tables_agent_starts_nothing() {
        let other = RunAs {
            uid: programs::AGENT_ID + 1,
            gid: programs::AGENT_ID,
        };
        let result = spawn_process(&process("/nonexistent/agent", Some(other))).await;
        assert!(matches!(result, Err(Error::Config(_))), "{result:?}");
    }

    #[tokio::test]
    async fn a_table_program_of_another_user_is_not_started_as_the_agent() {
        let run_as = RunAs {
            uid: programs::AGENT_ID,
            gid: programs::AGENT_ID,
        };
        let result = spawn_process(&process(programs::CHROMIUM, Some(run_as))).await;
        assert!(matches!(result, Err(Error::Config(_))), "{result:?}");
    }
}
