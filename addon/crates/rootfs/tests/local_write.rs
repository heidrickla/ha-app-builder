//! `local::write` replaces a file whole: a reader never sees half of it, and the mode stays.
#![allow(clippy::disallowed_methods)]

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn a_reader_sees_the_old_file_or_the_new_one_never_half() {
    let dir = tempfile::tempdir_in(rootfs::local::private_dir().unwrap()).unwrap();
    let path = dir.path().join("meta.json");
    let old = "o".repeat(200_000);
    let new = "n".repeat(300_000);
    rootfs::local::write(&path, &old).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let (path, stop, old, new) = (path.clone(), stop.clone(), old.clone(), new.clone());
        std::thread::spawn(move || {
            let mut torn = 0_u32;
            while !stop.load(Ordering::SeqCst) {
                let seen = std::fs::read_to_string(&path).unwrap();
                if seen != old && seen != new {
                    torn += 1;
                }
            }
            torn
        })
    };
    for round in 0..300 {
        rootfs::local::write(&path, if round % 2 == 0 { &new } else { &old }).unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    assert_eq!(
        reader.join().unwrap(),
        0,
        "a reader saw a half-written file"
    );
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(
        leftovers.len(),
        1,
        "scratch files left behind: {leftovers:?}"
    );
}
