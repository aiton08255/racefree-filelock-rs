# racefree-filelock (Rust)

[![Crates.io](https://img.shields.io/crates/v/racefree-filelock.svg)](https://crates.io/crates/racefree-filelock)
[![Documentation](https://docs.rs/racefree-filelock/badge.svg)](https://docs.rs/racefree-filelock)

A tiny (~400 LOC, minimal deps, Rust 1.70+) **cross-process** PID-file lock that fixes the check-then-write race in naive implementations. Rust port of the [Python crate of the same name](https://github.com/aiton08255/racefree-filelock).

> **Status (v0.1.0):** Source-only release. Not yet on crates.io — install from git for now (see [Install](#install)). Publish planned.

---

## What this is

A way for **N processes** racing to acquire a single named resource (a watchdog cycle, a cron job, a singleton service) to guarantee that **exactly one wins**, even when they start within microseconds of each other. The "lock" is a PID file on disk. If the recorded holder dies without releasing, the next caller takes over safely.

## What this is NOT — read this first

| If you need... | Use... |
|---|---|
| **Locking inside one process** (between threads or async tasks) | `std::sync::Mutex`, `tokio::sync::Mutex`. *This library is a no-op within one process — PIDs match.* |
| **Blocking acquire with timeout** ("wait up to N seconds for the lock") | [`fs2`](https://crates.io/crates/fs2), [`fd-lock`](https://crates.io/crates/fd-lock), or [`file-lock`](https://crates.io/crates/file-lock) |
| **Kernel-enforced advisory locking** (`fcntl::flock`, `LockFileEx`) | `fs2` or `fd-lock`. *PID files can be deleted by anyone with write permission; kernel locks can't.* |
| **Distributed locking across machines** | Redis (`SETNX` + TTL), etcd, ZooKeeper. *PID files on a shared NFS mount are NOT safe — see Limitations.* |
| **A lock with async/await support** | Wrap `FileLock::acquire` in `tokio::task::spawn_blocking` yourself, or use [`fd-lock`](https://crates.io/crates/fd-lock) which has async support. |

**Use this when**: a small number of processes on **one machine** with a **local filesystem** need to agree on "only one of us runs at a time" with fail-fast semantics and a record of who holds it.

---

## The vulnerability this fixes

The naive PID-file lock looks safe:

```rust
// BROKEN — race window between the check and the write.
if !lock_path.exists() {
    fs::write(&lock_path, std::process::id().to_string())?;
    proceed();
} else {
    let holder: u32 = fs::read_to_string(&lock_path)?.trim().parse()?;
    if !is_alive(holder) {
        fs::write(&lock_path, std::process::id().to_string())?; // take over
        proceed();
    } else {
        refuse();
    }
}
```

Two processes that start within microseconds of each other both see "file doesn't exist," both write their PID, the second writer clobbers the first, **both think they hold the lock**. The same race exists in the stale-takeover branch.

This was observed in production (in the Python sibling crate): a Windows Scheduled Task was firing its watchdog 4 times in 64 seconds on logon, and the naive lock let 2 of 4 spawning processes through.

## The fix

```rust
// Atomic — the kernel guarantees exactly one winner.
OpenOptions::new()
    .write(true)
    .create_new(true)  // maps to O_CREAT|O_EXCL on POSIX, CREATE_NEW on Windows
    .open(&path)?;
```

`create_new(true)` maps to `O_CREAT | O_EXCL` on POSIX and `CREATE_NEW` on Windows. If the file exists, the call returns `ErrorKind::AlreadyExists` no matter what other process is mid-write.

Stale-holder takeover uses `fs::rename` (atomic on POSIX, atomic-replace on Windows since Rust 1.69 via `MoveFileExW + MOVEFILE_REPLACE_EXISTING`). A re-check after the rename catches the rare case where two processes raced the same takeover — only one wins, the loser refuses.

---

## Install

Source-only until v0.1.0 lands on crates.io:

```toml
# Cargo.toml
[dependencies]
racefree-filelock = { git = "https://github.com/aiton08255/racefree-filelock-rs" }
```

Or with the optional `identity` feature (requires `sysinfo` for cmdline lookup):

```toml
[dependencies]
racefree-filelock = { git = "https://github.com/aiton08255/racefree-filelock-rs", features = ["identity"] }
```

Once published:

```toml
racefree-filelock = "0.1"
```

## Use

```rust
use racefree_filelock::{FileLock, LockError};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Acquire — auto-released when `lock` goes out of scope (Drop)
    let lock = match FileLock::acquire("/tmp/myapp.pid") {
        Ok(lock) => lock,
        Err(LockError::Held(h)) => {
            eprintln!("another instance is running (PID {})", h.holder_pid);
            return Ok(());
        }
        Err(LockError::Io(e)) => return Err(e.into()),
    };

    do_exclusive_work();

    // explicit release if you want it released BEFORE scope exit
    drop(lock);
    Ok(())
}
# fn do_exclusive_work() {}
```

### Identity-aware liveness (recommended for shared lock paths)

If a recorded PID has been recycled by an unrelated process — a real risk on long-uptime systems where PIDs wrap — enable the `identity` feature and pass an identity substring. The holder counts as alive only if its command line contains it.

```toml
[dependencies]
racefree-filelock = { version = "0.1", features = ["identity"] }
```

```rust
use racefree_filelock::FileLock;
let _lock = FileLock::acquire_with_identity("/var/lock/myservice.pid", "myservice-worker")?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

Without the feature, the alive-check is existence-only (still correct in the common case, fragile under heavy PID reuse).

---

## Limitations — the honest list

These are scope decisions, not bugs. Read before adopting.

1. **Same-process reentrancy is allowed.** Two `FileLock` values on the same path inside ONE Rust process will both succeed — they share the same PID so the lock can't distinguish them. **This is a cross-PROCESS lock, not a thread lock.** For in-process serialization use `std::sync::Mutex`. The integration test `test_exactly_one_winner_under_concurrent_race` validates the cross-process guarantee with 6 real spawned children.

2. **No blocking acquire / no timeout.** `acquire()` either succeeds immediately or returns `LockError::Held`. If you need "wait up to N seconds," wrap it in your own retry loop, or use [`fs2`](https://crates.io/crates/fs2) / [`fd-lock`](https://crates.io/crates/fd-lock).

3. **PID reuse on long-uptime systems.** If the recorded PID was recycled by an unrelated process between recording and check, `is_pid_alive` returns `true` for a totally unrelated process and `acquire()` refuses. The `identity` feature fixes this; without it, this is a real (if rare) failure mode.

4. **NFS / network filesystems are NOT safe.** `create_new` is documented as broken on NFSv2 and unreliable on some NFSv3 implementations. SMB/CIFS likewise. **Use this only on local filesystems.** For shared-storage locking, use a proper distributed lock service.

5. **`fs::rename` atomicity has edge cases.** Atomic on POSIX. Atomic-replace on NTFS since Rust 1.69. **Not guaranteed on FAT32, exFAT, or remote filesystems.** Same advice as above — local NTFS / ext4 / APFS only.

6. **File permissions matter.** Anyone with write access to the lock path can delete it and bypass the lock. This is an advisory lock, not a security mechanism. For privilege boundaries use OS-level mechanisms (Linux capabilities, Windows ACLs, kernel `flock`).

7. **No deadlock detection.** If process A acquires lock X and waits on lock Y, while B holds Y and waits on X, neither will ever release. This library can't help — design your acquisition order.

8. **Crash safety is partial.** If the holder process is killed (SIGKILL, power loss), the lock file stays on disk. The next acquirer detects the dead PID and takes over — **assuming the OS hasn't recycled that PID yet**. See limitation #3.

9. **Drop-based release can be skipped.** If the process is killed via `SIGKILL` or `std::process::abort()`, the `Drop` impl does NOT run. The stale-takeover path handles this safely — the next acquirer detects the dead PID and takes over.

10. **The 8 tests cover acquire, release, takeover, idempotency, drop, the cross-process race, and PID-alive checks. They do NOT cover: NFS, Windows under heavy PID reuse, signal handling during release, or behavior on read-only filesystems.** Bug reports welcome.

---

## Alternatives — when NOT to use this

| Crate | Use it instead of this when |
|---|---|
| [`fs2`](https://crates.io/crates/fs2) | You need blocking acquire with timeout, OR you need real OS-level advisory locking (`fcntl`/`msvcrt`). |
| [`fd-lock`](https://crates.io/crates/fd-lock) | You need async support (`Tokio`), OR fine-grained shared/exclusive lock modes. |
| [`file-lock`](https://crates.io/crates/file-lock) | You're on POSIX-only and want a thin wrapper over `fcntl`. |
| `std::sync::Mutex` / `tokio::sync::Mutex` | Coordination is within a single Rust process. |
| Redis `SETNX` / etcd / ZooKeeper | Multiple machines need to coordinate. |

**Why this crate exists when the others do**: existing crates use fcntl/msvcrt-based locks that vanish if the holder's file handle closes unexpectedly, and they don't expose **who** holds the lock (which PID). This crate records the holder's PID (so you can log "PID 1234 is blocking us") and persists across handle-close events. Different tradeoffs for different jobs.

---

## Run the tests

```bash
git clone https://github.com/aiton08255/racefree-filelock-rs
cd racefree-filelock-rs
cargo test
```

Current status: **8 passed in 2.02s** on Rust 1.95 / Windows 11.

The key test is `test_exactly_one_winner_under_concurrent_race`: 6 real subprocesses race for the lock. Exactly one wins; the other 5 hit `LockError::Held`. **This test fails** under any check-then-write implementation — the property is what the library exists to guarantee.

To also exercise the `identity` feature:

```bash
cargo test --features identity
```

---

## Provenance

Ported from the Python crate [`racefree-filelock`](https://github.com/aiton08255/racefree-filelock), which was itself extracted from a private long-running system. The race bug was found in an adversarial code-review round; the atomic fix shipped one round later and has caught every double-spawn attempt since.

The Rust port follows the same algorithm character-for-character — only the language idioms differ (Drop for auto-release, Result for errors, `OpenOptions::create_new` for the atomic open).

---

## License

MIT. See `LICENSE`.

## Contributing

Bug reports welcome — especially edge cases on platforms / filesystems I don't test (Linux on weird filesystems, macOS, BSD, any NFS scenarios you can demonstrate are broken). Open an [issue](https://github.com/aiton08255/racefree-filelock-rs/issues) with a reproducer.

For pull requests: keep the LOC count low. The whole point of this crate is that it's small enough to read and verify in one sitting.
