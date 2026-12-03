//! The check that a file root opens has exactly one name, so a second name that a lower user
//! made for it leads nowhere.
//!
//! The count is read on the open descriptor. It is 0 when the name was replaced or removed
//! after the open, which the builder's own atomic writes do all the time; that says nothing
//! about other names, and a descriptor with 0 could still be a file that had two names when it
//! was opened, so it is never accepted: the open is made again by the same name and checked
//! afresh, and a plain replace gives the new file with one link.

use std::io;
use std::path::Path;

/// How many times a name is opened again when it is replaced under the open.
const TRIES: u32 = 4;

#[cfg(test)]
thread_local! {
    /// Runs between an open and the check of its link count, on this thread.
    pub(crate) static AFTER_OPEN: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

fn after_open() {
    #[cfg(test)]
    AFTER_OPEN.with(|hook| {
        // Taken out while it runs, so a hook that opens files does not run itself.
        let taken = hook.borrow_mut().take();
        if let Some(mut run) = taken {
            run();
            *hook.borrow_mut() = Some(run);
        }
    });
}

/// Opens with `open` until `links` reports one name for what it opened.
///
/// # Errors
/// `open` or `links` fails, the file has more than one name, or the name was replaced during
/// each of the tries.
pub(crate) fn open_one_name<T>(
    named: &Path,
    mut open: impl FnMut() -> io::Result<T>,
    links: impl Fn(&T) -> io::Result<u64>,
) -> io::Result<T> {
    for _ in 0..TRIES {
        let opened = open()?;
        after_open();
        match links(&opened)? {
            1 => return Ok(opened),
            0 => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{} has another name", named.display()),
                ));
            }
        }
    }
    Err(io::Error::other(format!(
        "{} was replaced during open",
        named.display()
    )))
}
