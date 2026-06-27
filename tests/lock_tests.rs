//! Integration tests for racefree-filelock.
//!
//! Mirrors the Python crate's 6-test coverage. The concurrent-race test
//! spawns real child processes (via std::process::Command + a tiny
//! helper binary built from this same test file) so the O_EXCL
//! guarantee is exercised through a genuine kernel-level race.

use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use racefree_filelock::{is_pid_alive, FileLock, LockError};

// ── Helpers ──────────────────────────────────────────────

fn tmp_lock_path(name: &str) -> PathBuf {
    let mut p = env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    p.push(format!(
        "racefree-test-{}-{}-{}.pid",
        name,
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_file(&p);
    p
}

// ── Tests ────────────────────────────────────────────────

#[test]
fn test_acquire_release_roundtrip() {
    let path = tmp_lock_path("roundtrip");

    let lock = FileLock::acquire(&path).expect("acquire failed");
    assert_eq!(lock.owner_pid(), std::process::id());
    assert!(path.exists());
    let recorded = fs::read_to_string(&path)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    assert_eq!(recorded, std::process::id());

    drop(lock);
    assert!(!path.exists(), "lock file should be removed on drop");
}

#[test]
fn test_explicit_release_is_idempotent() {
    let path = tmp_lock_path("idempotent");
    let mut lock = FileLock::acquire(&path).expect("acquire failed");

    lock.release();
    lock.release(); // must not panic
    lock.release();
    assert!(!path.exists());
}

#[test]
fn test_stale_pid_takeover() {
    let path = tmp_lock_path("stale");
    // PID 2_147_483_646 is one shy of i32 MAX. Vanishingly unlikely to
    // be a live process on any sane system.
    let dead_pid: u32 = 2_147_483_646;
    assert!(
        !is_pid_alive(dead_pid, None),
        "test premise: this PID is dead"
    );
    fs::write(&path, dead_pid.to_string()).unwrap();

    let lock = FileLock::acquire(&path).expect("takeover should succeed");
    assert_eq!(lock.owner_pid(), std::process::id());
    let recorded = fs::read_to_string(&path)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    assert_eq!(recorded, std::process::id());
}

#[test]
fn test_release_does_not_yank_successor_lock() {
    let path = tmp_lock_path("successor");

    // Owner A acquires, then we manually rewrite the lock file to a
    // different PID (simulating successor B taking over). When A
    // releases, it must NOT delete the file because the recorded PID
    // is no longer A's.
    let mut lock = FileLock::acquire(&path).expect("A acquire failed");
    fs::write(&path, "999999").unwrap(); // pretend B took over
    lock.release();

    assert!(path.exists(), "successor's lock must not be yanked");
    let recorded = fs::read_to_string(&path)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    assert_eq!(recorded, 999999);

    // cleanup
    let _ = fs::remove_file(&path);
}

#[test]
fn test_refuse_when_live_holder_present() {
    // Spawn a child process (a sleeping rust binary — we re-exec ourselves
    // with a special env var that puts us into "hold-the-lock" mode).
    let path = tmp_lock_path("live-holder");
    let exe = env::current_exe().expect("could not get test binary path");

    let mut child = Command::new(&exe)
        .env(
            "RACEFREE_TEST_HOLDER_PATH",
            path.to_string_lossy().to_string(),
        )
        .env("RACEFREE_TEST_HOLDER_SECS", "3")
        .args(["--ignored", "--exact", "hold_lock_helper"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("could not spawn child");

    // Give the child time to acquire
    for _ in 0..50 {
        thread::sleep(Duration::from_millis(100));
        if path.exists() {
            break;
        }
    }
    assert!(path.exists(), "child failed to create lock file");

    // Read child's PID and verify it's not ours
    let holder_pid: u32 = fs::read_to_string(&path)
        .unwrap()
        .trim()
        .parse()
        .expect("lock file should contain a PID");
    assert_ne!(holder_pid, std::process::id());
    assert!(is_pid_alive(holder_pid, None), "child should be alive");

    // Now try to acquire — must fail with LockError::Held
    match FileLock::acquire(&path) {
        Err(LockError::Held(h)) => {
            assert_eq!(h.holder_pid, holder_pid);
        }
        other => panic!(
            "expected LockError::Held, got {:?}",
            other.map(|_| "Ok").unwrap_or_else(|_| "wrong error")
        ),
    }

    // Cleanup
    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_file(&path);
}

#[test]
#[ignore] // Run via the spawned child above; ignore in normal test runs
fn hold_lock_helper() {
    let path = env::var("RACEFREE_TEST_HOLDER_PATH").expect("missing RACEFREE_TEST_HOLDER_PATH");
    let secs: u64 = env::var("RACEFREE_TEST_HOLDER_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2);
    let lock = FileLock::acquire(&path).expect("helper acquire failed");
    thread::sleep(Duration::from_secs(secs));
    drop(lock);
}

#[test]
fn test_exactly_one_winner_under_concurrent_race() {
    // The signature test of this library: spawn N real subprocesses
    // racing for the same lock. Exactly one must win, the rest must
    // hit LockError::Held. This test FAILS under any check-then-write
    // implementation — the property is what the library exists to
    // guarantee.
    let path = tmp_lock_path("race");
    let exe = env::current_exe().expect("could not get test binary path");
    let n_workers: usize = 6;
    let hold_secs: u64 = 2;

    let mut children = Vec::with_capacity(n_workers);
    for i in 0..n_workers {
        let child = Command::new(&exe)
            .env(
                "RACEFREE_TEST_RACE_PATH",
                path.to_string_lossy().to_string(),
            )
            .env("RACEFREE_TEST_RACE_HOLD_SECS", hold_secs.to_string())
            .env("RACEFREE_TEST_RACE_WORKER_ID", i.to_string())
            // --nocapture so the WIN/LOSE marker reaches our stdout pipe
            // (cargo's test framework captures stdout by default)
            .args(["--ignored", "--nocapture", "--exact", "race_worker"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn race worker failed");
        children.push(child);
    }

    let mut wins = 0;
    let mut losses = 0;
    let mut errors = 0;
    for child in children {
        let output = child.wait_with_output().expect("worker hung");
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.contains("WIN") {
            wins += 1;
        } else if stdout.contains("LOSE") {
            losses += 1;
        } else {
            errors += 1;
            eprintln!("worker stdout: {stdout}");
        }
    }

    let _ = fs::remove_file(&path);

    assert_eq!(errors, 0, "no worker should error");
    assert_eq!(wins, 1, "expected exactly 1 winner, got {wins}");
    assert_eq!(
        losses,
        n_workers - 1,
        "expected {} losers, got {}",
        n_workers - 1,
        losses
    );
}

#[test]
#[ignore]
fn race_worker() {
    let path = env::var("RACEFREE_TEST_RACE_PATH").expect("missing RACEFREE_TEST_RACE_PATH");
    let hold_secs: u64 = env::var("RACEFREE_TEST_RACE_HOLD_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2);
    match FileLock::acquire(&path) {
        Ok(lock) => {
            let mut out = std::io::stdout().lock();
            writeln!(out, "WIN:{}", std::process::id()).ok();
            out.flush().ok();
            thread::sleep(Duration::from_secs(hold_secs));
            drop(lock);
        }
        Err(LockError::Held(h)) => {
            println!("LOSE:{}:held_by={}", std::process::id(), h.holder_pid);
        }
        Err(e) => {
            println!("ERROR:{}:{:?}", std::process::id(), e);
        }
    }
}

#[test]
fn test_is_pid_alive_known_dead_returns_false() {
    assert!(!is_pid_alive(0, None));
    assert!(!is_pid_alive(2_147_483_646, None));
}

#[test]
fn test_is_pid_alive_self_returns_true() {
    assert!(is_pid_alive(std::process::id(), None));
}
