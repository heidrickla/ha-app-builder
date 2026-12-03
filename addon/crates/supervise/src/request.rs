//! A spec as the warden reads it: the row of the warden's table that names its program.

use std::io;
use std::path::Path;

use protocol::{Op, SpawnSpec, TermSize};

use crate::spawn::Spec;

fn text(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other(format!("{} is not UTF-8", path.display())))
}

/// The start request for `spec`, on a terminal of `terminal` when one is given. The program
/// names the row (`programs::STARTS`), and the warden takes the user, the sweep and the
/// environment's fixed values from the row. A stand-in build sends its stand-in specs, and
/// specs whose users it does not sweep, as they are, to its private warden.
pub(crate) fn op_for(spec: &Spec, terminal: Option<TermSize>) -> io::Result<Op> {
    #[cfg(feature = "stand-in")]
    if spec.stand_in
        || programs::start_of(&text(spec.program())?).is_none()
        || !crate::spawn::sweeps_table_users()
    {
        let program = text(spec.program())?;
        return Ok(Op::SpawnAs(protocol::StandIn {
            program,
            args: spec.args().to_vec(),
            env: spec.env().to_vec(),
            cwd: spec.cwd().map(text).transpose()?,
            stdin: spec.stdin.into(),
            stdout: spec.stdout.into(),
            stderr: spec.stderr.into(),
            user: spec.user().map(|u| u.uid),
            sweep: spec.sweep(),
            terminal,
        }));
    }
    row_request(spec, terminal).map(Op::Spawn)
}

/// The request that starts `spec` as a row of the warden's table, the only start the add-on's
/// warden takes.
///
/// # Errors
/// The program is not a row's, or a path in the spec is not UTF-8.
pub fn row_request(spec: &Spec, terminal: Option<TermSize>) -> io::Result<SpawnSpec> {
    let program = text(spec.program())?;
    let row = programs::start_of(&program).ok_or_else(|| {
        io::Error::other(format!(
            "{program} is not a program the warden's table starts"
        ))
    })?;
    // A directory that is a live place goes as its handle; the warden enters the place.
    let place = spec.cwd().and_then(crate::place::at);
    let cwd = match place {
        Some(_) => None,
        None => spec.cwd().map(text).transpose()?,
    };
    Ok(SpawnSpec {
        row: row.name.to_owned(),
        args: spec.args().to_vec(),
        env: spec.env().to_vec(),
        cwd,
        stdin: spec.stdin.into(),
        stdout: spec.stdout.into(),
        stderr: spec.stderr.into(),
        terminal,
        place,
    })
}
