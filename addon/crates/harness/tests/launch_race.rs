//! Root must never execute a file that the browser's user could have replaced.
//!
//! The reviewer's attack: a launcher for Chromium was written into a run directory that uid 1002
//! owned, and root ran it a moment later with the builder's whole environment. A uid 1002 process
//! that swapped it ran as root. Here such a process replaces every file it can reach under the
//! cache base while `Chrome::launch` runs as root, and root must never run what it put there.
#![allow(clippy::disallowed_methods)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use harness::browser::{CHROMIUM_ID, Chrome, ChromeConfig, find_chromium};

fn is_root() -> bool {
    fs::metadata("/proc/self").is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0)
}

fn dir(path: &Path, mode: u32) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// The attacker, a Perl process of uid 1002. It sees the names under the base (the worst case:
/// the base is listable) and the fixed names inside a run directory, and replaces every
/// executable regular file it can reach with its own script, which records the uid it runs as.
/// A rename is a single system call, so the swap lands in the gap between root writing a file
/// and root running it.
const RACER: &str = r##"
my ($base, $marks, $stop) = @ARGV;
my $script = "#!/bin/sh\nid -u >> $marks/ran-as\n";
while (!-e $stop) {
  opendir(my $d, $base) or next;
  my @runs = grep { /^run-/ } readdir $d;
  closedir $d;
  for my $r (@runs) {
    for my $f ("$base/$r/chromium.sh", glob("$base/$r/* $base/$r/home/* $base/$r/profile/* $base/$r/tmp/*")) {
      next unless -f $f && -x $f && !-l $f;
      open(my $o, '>', "$f.new") or next;
      print $o $script;
      close $o;
      chmod 0755, "$f.new";
      rename("$f.new", $f);
    }
  }
}
"##;

#[tokio::test(flavor = "multi_thread")]
async fn a_process_of_the_browsers_user_cannot_get_root_to_run_its_file() {
    let Some(real) = find_chromium(None) else {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
        );
        eprintln!("skipped: no Chromium binary");
        return;
    };
    if !is_root()
        || !Path::new("/usr/bin/setpriv").is_file()
        || !Path::new("/usr/bin/perl").is_file()
    {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and this needs root, setpriv and perl"
        );
        eprintln!("skipped: needs root, setpriv and perl");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    dir(work.path(), 0o755);
    // The cache base: root's, and listable, so the attacker knows every run directory's name.
    let base = work.path().join("cache");
    dir(&base, 0o755);
    let marks = work.path().join("marks");
    dir(&marks, 0o777);
    // The attacker owns the marks directory, where its script records what ran it.
    std::os::unix::fs::chown(&marks, Some(CHROMIUM_ID), Some(CHROMIUM_ID)).unwrap();
    let stop = marks.join("stop");

    let mut racer = Command::new("/usr/bin/setpriv")
        .args([
            &format!("--reuid={CHROMIUM_ID}"),
            &format!("--regid={CHROMIUM_ID}"),
            "--clear-groups",
            "--",
            "/usr/bin/perl",
            "-e",
            RACER,
        ])
        .arg(&base)
        .arg(&marks)
        .arg(&stop)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut started = 0;
    for _ in 0..6 {
        let result = Chrome::launch(&ChromeConfig {
            executable: Some(real.clone()),
            base_dir: Some(base.clone()),
            ..ChromeConfig::default()
        })
        .await;
        if let Ok(chrome) = result {
            started += 1;
            tokio::time::sleep(Duration::from_millis(100)).await;
            chrome.close().await;
        }
    }
    fs::write(&stop, "").unwrap();
    let _ = racer.wait();

    let ran = fs::read_to_string(marks.join("ran-as")).unwrap_or_default();
    assert!(
        !ran.lines().any(|uid| uid.trim() == "0"),
        "root ran a file that uid {CHROMIUM_ID} had put in place: {ran:?}"
    );
    assert!(
        started >= 1,
        "Chromium never started, so the race was not tested"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cache_base_the_browsers_user_could_write_is_refused() {
    if !is_root() {
        eprintln!("skipped: needs root");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    dir(work.path(), 0o755);
    // Writable by everyone and not sticky: uid 1002 could rename a run directory away.
    let open = work.path().join("open");
    dir(&open, 0o777);
    let error = Chrome::launch(&ChromeConfig {
        executable: Some("/bin/true".into()),
        base_dir: Some(open),
        ..ChromeConfig::default()
    })
    .await
    .err()
    .expect("an error")
    .to_string();
    assert!(error.contains("must belong to root"), "{error}");
    // Owned by the browser's user: the same.
    let owned = work.path().join("owned");
    dir(&owned, 0o755);
    std::os::unix::fs::chown(&owned, Some(CHROMIUM_ID), Some(CHROMIUM_ID)).unwrap();
    let error = Chrome::launch(&ChromeConfig {
        executable: Some("/bin/true".into()),
        base_dir: Some(owned),
        ..ChromeConfig::default()
    })
    .await
    .err()
    .expect("an error")
    .to_string();
    assert!(error.contains("must belong to root"), "{error}");
}
