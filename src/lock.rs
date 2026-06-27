//! The `FileLock` type.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{LockError, LockHeld};
use crate::process::is_pid_alive;

/// An atomic cross-process PID-file lock.
///
/// Construct via [`FileLock::acquire`] or [`FileLock::acquire_with_identity`].
/// The lock releases automatically when this value is dropped; you can
/// also call [`FileLock::release`] explicitly.
///
/// # Same-process reentrancy
///
/// This is a cross-PROCESS lock. Two `FileLock` values on the same path
/// inside ONE Rust process will both succeed — they share the same PID
/// so the lock can't distinguish them. For in-process synchronization
/// use [`std::sync::Mutex`]. The integration test
/// `test_exactly_one_winner_under_concurrent_race` validates the
/// cross-process guarantee with real spawned children.
pub struct FileLock {
    path: PathBuf,
    owner_pid: u32,
    /// If false, drop() will not delete the file. Set when release() is
    /// called explicitly so the destructor doesn't double-delete.
    active: bool,
}

impl FileLock {
    /// Acquire the lock on `path`. Returns [`LockError::Held`] if another
    /// live process holds it, [`LockError::Io`] on filesystem errors.
    ///
    /// The parent directory of `path` is created if it doesn't exist.
    pub fn acquire(path: impl AsRef<Path>) -> Result<Self, LockError> {
        Self::acquire_inner(path.as_ref(), None)
    }

    /// Same as [`FileLock::acquire`] but the alive-check requires the
    /// holder's command line to contain `identity`. Only effective with
    /// the `identity` cargo feature enabled.
    pub fn acquire_with_identity(
        path: impl AsRef<Path>,
        identity: &str,
    ) -> Result<Self, LockError> {
        Self::acquire_inner(path.as_ref(), Some(identity))
    }

    fn acquire_inner(path: &Path, identity: Option<&str>) -> Result<Self, LockError> {
        let my_pid = process::id();

        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        // Try the atomic create-new path first. create_new() maps to
        // O_CREAT | O_EXCL on POSIX and CREATE_NEW on Windows; the
        // kernel guarantees exactly one creator wins per race.
        match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut f) => {
                f.write_all(my_pid.to_string().as_bytes())?;
                drop(f);
                return Ok(Self {
                    path: path.to_path_buf(),
                    owner_pid: my_pid,
                    active: true,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Fall through to takeover-or-refuse path.
            }
            Err(e) => return Err(e.into()),
        }

        // File exists. Read the recorded PID.
        let existing = read_pid(path).unwrap_or(0);

        // If the recorded holder is alive AND different from us, refuse.
        if existing > 0 && existing != my_pid && is_pid_alive(existing, identity) {
            return Err(LockHeld::new(existing, path).into());
        }

        // Stale lock — atomic takeover via tempfile + rename.
        // We write our PID into a uniquely-named tempfile in the same
        // directory, then atomically rename it onto the lock path.
        // `fs::rename` is atomic on POSIX and atomic-replace on Windows
        // since 1.69 (uses MoveFileExW with MOVEFILE_REPLACE_EXISTING).
        let tmp_path = make_tmp_path(path, my_pid)?;
        write_pid_file(&tmp_path, my_pid)?;
        if let Err(e) = fs::rename(&tmp_path, path) {
            // Cleanup our tempfile on rename failure
            let _ = fs::remove_file(&tmp_path);
            return Err(e.into());
        }

        // Re-check: did we win the takeover race? If a third process
        // raced the same takeover, its PID is now in the file.
        let recorded_after = read_pid(path).unwrap_or(0);
        if recorded_after != my_pid && recorded_after > 0 && is_pid_alive(recorded_after, identity)
        {
            return Err(LockHeld::new(recorded_after, path).into());
        }

        Ok(Self {
            path: path.to_path_buf(),
            owner_pid: my_pid,
            active: true,
        })
    }

    /// Release the lock. Idempotent. Only deletes the file if it still
    /// records this process's PID — a successor that took over via
    /// stale-PID rules must not have its lock yanked.
    pub fn release(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if !self.path.exists() {
            return;
        }
        if let Ok(recorded) = read_pid(&self.path) {
            if recorded == self.owner_pid {
                let _ = fs::remove_file(&self.path);
            }
        }
    }

    /// The PID recorded in this lock (always equal to `std::process::id()`
    /// for the process that owns this `FileLock`).
    pub fn owner_pid(&self) -> u32 {
        self.owner_pid
    }

    /// The path of the lock file on disk.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        self.release();
    }
}

// ── helpers ──────────────────────────────────────────────────

fn read_pid(path: &Path) -> Result<u32, ()> {
    let mut f = File::open(path).map_err(|_| ())?;
    let mut s = String::new();
    f.read_to_string(&mut s).map_err(|_| ())?;
    s.trim().parse::<u32>().map_err(|_| ())
}

fn write_pid_file(path: &Path, pid: u32) -> std::io::Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    f.write_all(pid.to_string().as_bytes())?;
    Ok(())
}

fn make_tmp_path(target: &Path, my_pid: u32) -> std::io::Result<PathBuf> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let base = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("lock"));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(parent.join(format!(".{base}.{my_pid}.{nanos}.tmp")))
}
