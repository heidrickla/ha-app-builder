//! Every public operation of the crate that touches the disk refuses to run on an async task,
//! and runs when it is called through `blocking::run`. The operations are the ones that
//! `support/surface.rs` classifies as attacked or blocking, so a new one without a line here
//! fails `the_stall_table_has_exactly_the_blocking_operations`.
//!
//! A task that reads a file it was handed stalls the executor as much as one that opens it, so
//! the methods of the file type are in the table with the rest.

#[path = "support/surface.rs"]
mod surface;

use std::collections::BTreeSet;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use rootfs::{Dir, Limits, Tree, WriteOpts, local, trusted_program};

struct Fixture {
    dir: tempfile::TempDir,
    tree: Tree,
    file: Mutex<rootfs::File>,
    uid: u32,
    gid: u32,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir_in(rootfs::local::private_dir().unwrap()).unwrap();
        std::fs::set_permissions(
            dir.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        std::fs::write(dir.path().join("f"), "x").unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        let meta = std::fs::metadata(dir.path()).unwrap();
        Self {
            tree: Tree::open(dir.path()).unwrap(),
            file: Mutex::new(local::create(dir.path().join("open"), 0o600).unwrap()),
            uid: meta.uid(),
            gid: meta.gid(),
            dir,
        }
    }

    fn at(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(name)
    }

    fn file(&self) -> std::sync::MutexGuard<'_, rootfs::File> {
        self.file.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

type Op = Box<dyn Fn(&Fixture) + Send + Sync>;

fn p(text: &str) -> &Path {
    Path::new(text)
}

macro_rules! ops {
    ($($key:literal => |$f:ident| $body:expr;)*) => {
        vec![$(($key, Box::new(move |$f: &Fixture| { let _ = $body; }) as Op),)*]
    };
}

fn table() -> Vec<(&'static str, Op)> {
    ops! {
        "tree::Tree::open" => |f| Tree::open(f.dir.path());
        "tree::Tree::stat" => |f| f.tree.stat(p("f"));
        "tree::Tree::exists" => |f| f.tree.exists(p("f"));
        "tree::Tree::read_dir" => |f| f.tree.read_dir(p(""));
        "tree::Tree::open_dir" => |f| f.tree.open_dir(p("d"));
        "tree::Tree::open_file" => |f| f.tree.open_file(p("f"));
        "tree::Tree::read" => |f| f.tree.read(p("f"), 16);
        "tree::Tree::read_files" => |f| f.tree.read_files(p(""), Limits::default());
        "tree::Tree::list" => |f| f.tree.list(p(""), true);
        "tree::Tree::create_dir_all" => |f| f.tree.create_dir_all(p("a/b"), 0o755);
        "tree::Tree::create_unique_dir" => |f| f.tree.create_unique_dir("u-", 0o755);
        "tree::Tree::write" => |f| f.tree.write(p("w"), b"x", WriteOpts::new(0o644));
        "tree::Tree::rename" => |f| f.tree.rename(p("f"), p("f2"));
        "tree::Tree::remove_file" => |f| f.tree.remove_file(p("f2"));
        "tree::Tree::remove_dir" => |f| f.tree.remove_dir(p("d"));
        "tree::Tree::remove_tree" => |f| f.tree.remove_tree(p("a"));
        "tree::Tree::remove_unexpected" => |f| f.tree.remove_unexpected();
        "tree::Tree::chown" => |f| f.tree.chown(p("w"), f.uid, f.gid);
        "tree::Tree::chown_self" => |f| f.tree.chown_self(f.uid, f.gid);
        "tree::Tree::chown_tree" => |f| f.tree.chown_tree(p("w"), f.uid, f.gid);
        "tree::Tree::set_mode" => |f| f.tree.set_mode(p("w"), 0o644);
        "tree::Tree::set_mode_self" => |f| f.tree.set_mode_self(0o700);
        "trusted::trusted_program" => |f| trusted_program(&f.at("f"));
        "local::read" => |f| local::read(f.at("f"));
        "local::read_to_string" => |f| local::read_to_string(f.at("f"));
        "local::write" => |f| local::write(f.at("lw"), b"x");
        "local::create_dir_all" => |f| local::create_dir_all(f.at("la/b"));
        "local::create_dir_all_mode" => |f| local::create_dir_all_mode(f.at("lm/b"), 0o700);
        "local::create_dir" => |f| local::create_dir(f.at("lc"));
        "local::remove_file" => |f| local::remove_file(f.at("lw"));
        "local::remove_dir" => |f| local::remove_dir(f.at("lc"));
        "local::remove_dir_all" => |f| local::remove_dir_all(f.at("la"));
        "local::read_dir" => |f| local::read_dir(f.dir.path());
        "local::metadata" => |f| local::metadata(f.at("f"));
        "local::symlink_metadata" => |f| local::symlink_metadata(f.at("f"));
        "local::canonicalize" => |f| local::canonicalize(f.at("f"));
        "local::rename" => |f| local::rename(f.at("lm"), f.at("lm2"));
        "local::set_mode" => |f| local::set_mode(f.at("f"), 0o600);
        "local::chown" => |f| local::chown(f.at("f"), f.uid, f.gid);
        "local::open" => |f| local::open(f.at("f"));
        "local::open_append" => |f| local::open_append(f.at("f"), 0o600);
        "local::create" => |f| local::create(f.at("lcreate"), 0o600);
        "local::create_new" => |f| local::create_new(f.at("lnew"), 0o600);
        "local::open_repository" => |f| local::open_repository(f.at("nothing"));
        "local::init_bare_repository" => |f| local::init_bare_repository(f.at("repo.git"));
        "local::private_dir" => |f| {
            let _ = f;
            local::private_dir()
        };
        "local::exists" => |f| local::exists(f.at("f"));
        "local::is_file" => |f| local::is_file(f.at("f"));
        "local::is_dir" => |f| local::is_dir(f.at("f"));
        "local::free_bytes" => |f| local::free_bytes(f.at("f"));
        "file::File::sync_all" => |f| f.file().sync_all();
        "file::File::sync_data" => |f| f.file().sync_data();
        "file::File::Read::read" => |f| f.file().read(&mut [0_u8; 4]);
        "file::File::Read::read_vectored" => |f| {
            let mut a = [0_u8; 2];
            f.file().read_vectored(&mut [std::io::IoSliceMut::new(&mut a)])
        };
        "file::File::Read::read_to_end" => |f| f.file().read_to_end(&mut Vec::new());
        "file::File::Read::read_to_string" => |f| f.file().read_to_string(&mut String::new());
        "file::File::Write::write" => |f| f.file().write(b"x");
        "file::File::Write::write_vectored" => |f| {
            f.file().write_vectored(&[std::io::IoSlice::new(b"x")])
        };
        "file::File::Write::flush" => |f| f.file().flush();
        "file::File::Seek::seek" => |f| f.file().seek(SeekFrom::Start(0));
        "tree::Tree::inherited" => |f| Tree::inherited(f.dir.path());
        "tree::Dir::create_dir_all" => |f| Dir::create_dir_all(&f.tree, p("da/b"), 0o755);
        "tree::Tree::Dir::create_dir_all" => |f| <Tree as Dir>::create_dir_all(&f.tree, p("db/b"), 0o755);
        "tree::Dir::write" => |f| Dir::write(&f.tree, p("dw"), b"x", WriteOpts::new(0o644));
        "tree::Tree::Dir::write" => |f| <Tree as Dir>::write(&f.tree, p("dx"), b"x", WriteOpts::new(0o644));
        "tree::Dir::stat" => |f| Dir::stat(&f.tree, p("dw"));
        "tree::Tree::Dir::stat" => |f| <Tree as Dir>::stat(&f.tree, p("dw"));
        "tree::Dir::read_dir" => |f| Dir::read_dir(&f.tree, p(""));
        "tree::Tree::Dir::read_dir" => |f| <Tree as Dir>::read_dir(&f.tree, p(""));
        "tree::Dir::read" => |f| Dir::read(&f.tree, p("dw"), 16);
        "tree::Tree::Dir::read" => |f| <Tree as Dir>::read(&f.tree, p("dw"), 16);
        "tree::Dir::read_files" => |f| Dir::read_files(&f.tree, p("da"), Limits::default());
        "tree::Tree::Dir::read_files" => |f| <Tree as Dir>::read_files(&f.tree, p("db"), Limits::default());
        "tree::Dir::list" => |f| Dir::list(&f.tree, p(""), true);
        "tree::Tree::Dir::list" => |f| <Tree as Dir>::list(&f.tree, p(""), true);
        "tree::Dir::remove_file" => |f| Dir::remove_file(&f.tree, p("dw"));
        "tree::Tree::Dir::remove_file" => |f| <Tree as Dir>::remove_file(&f.tree, p("dx"));
        "tree::Dir::remove_tree" => |f| Dir::remove_tree(&f.tree, p("da"));
        "tree::Tree::Dir::remove_tree" => |f| <Tree as Dir>::remove_tree(&f.tree, p("db"));
        "tree::Dir::remove_unexpected" => |f| Dir::remove_unexpected(&f.tree);
        "tree::Tree::Dir::remove_unexpected" => |f| <Tree as Dir>::remove_unexpected(&f.tree);
    }
}

#[test]
fn the_stall_table_has_exactly_the_blocking_operations() {
    let wanted: BTreeSet<&str> = surface::ATTACKED
        .iter()
        .chain(surface::BLOCKING)
        .map(|(key, _)| *key)
        .collect();
    let have: BTreeSet<&str> = table().iter().map(|(key, _)| *key).collect();
    let missing: Vec<_> = wanted.difference(&have).collect();
    let extra: Vec<_> = have.difference(&wanted).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "add a line to the table in tests/stall.rs for {missing:?}; remove {extra:?}"
    );
}

#[test]
fn each_blocking_operation_panics_on_an_async_task_and_runs_through_the_bridge() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .unwrap();
    let fixture = Arc::new(Fixture::new());
    let mut failures = Vec::new();
    for (key, op) in table() {
        let op = Arc::new(op);
        let (f, o) = (Arc::clone(&fixture), Arc::clone(&op));
        let on_task = runtime
            .block_on(runtime.spawn(async move { catch_unwind(AssertUnwindSafe(|| o(&f))) }))
            .unwrap();
        match on_task {
            Ok(()) => failures.push(format!("{key} ran on an async task")),
            Err(payload) => {
                let text = payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_default();
                if !text.contains("ran on an async task") {
                    failures.push(format!("{key} panicked for another reason: {text}"));
                }
            }
        }
        let (f, o) = (Arc::clone(&fixture), Arc::clone(&op));
        let bridged = runtime.block_on(rootfs::blocking::run(move || {
            catch_unwind(AssertUnwindSafe(|| o(&f)))
        }));
        match bridged {
            Ok(Ok(())) => {}
            Ok(Err(_)) => failures.push(format!("{key} panicked through blocking::run")),
            Err(e) => failures.push(format!("{key}: the bridge failed: {e}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
