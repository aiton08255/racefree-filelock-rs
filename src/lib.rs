//! Atomic cross-process PID-file lock with safe stale-holder takeover.
//!
//! This is the Rust port of the Python crate of the same name. The
//! algorithm is identical: atomic `OpenOptions::create_new` for the
//! initial acquire, `tempfile + rename` for stale-holder takeover, and
//! a re-check after the rename to catch the rare double-takeover race.
//!
//! # Quick example
//!
//! ```no_run
//! use racefree_filelock::FileLock;
//!
//! let lock = FileLock::acquire("/tmp/myapp.pid")?;
//! // do exclusive work
//! drop(lock); // explicit release (otherwise it releases on scope exit)
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What this is NOT
//!
//! See the [README](https://github.com/aiton08255/racefree-filelock-rs)
//! for the full "what this is NOT" routing table. Short version:
//!
//! * For locking inside one process between threads: use
//!   [`std::sync::Mutex`].
//! * For blocking acquire with timeout: use [`fs2`](https://docs.rs/fs2),
//!   [`fd-lock`](https://docs.rs/fd-lock), or
//!   [`file-lock`](https://docs.rs/file-lock).
//! * For distributed locking across machines: use Redis/etcd/ZooKeeper.
//! * For NFS / shared filesystems: don't use this. `create_new` is not
//!   atomic on NFSv2 and unreliable on some NFSv3 implementations.

mod error;
mod lock;
mod process;

pub use error::{LockError, LockHeld};
pub use lock::FileLock;
pub use process::is_pid_alive;
