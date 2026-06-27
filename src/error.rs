use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Returned when another live process already holds the lock.
///
/// `holder_pid` is the PID currently recorded in the lock file; surface
/// it in user-facing messages so the operator can identify the blocker.
#[derive(Debug)]
pub struct LockHeld {
    pub holder_pid: u32,
    pub lock_path: PathBuf,
}

impl LockHeld {
    pub(crate) fn new(holder_pid: u32, lock_path: &Path) -> Self {
        Self {
            holder_pid,
            lock_path: lock_path.to_path_buf(),
        }
    }
}

impl fmt::Display for LockHeld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "lock at {} held by PID {}",
            self.lock_path.display(),
            self.holder_pid
        )
    }
}

impl std::error::Error for LockHeld {}

/// All ways `FileLock::acquire` can fail.
#[derive(Debug)]
pub enum LockError {
    /// Another live process holds the lock.
    Held(LockHeld),
    /// Filesystem error — permission denied, missing parent that we
    /// couldn't create, etc.
    Io(io::Error),
}

impl From<LockHeld> for LockError {
    fn from(e: LockHeld) -> Self {
        LockError::Held(e)
    }
}

impl From<io::Error> for LockError {
    fn from(e: io::Error) -> Self {
        LockError::Io(e)
    }
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LockError::Held(e) => write!(f, "{e}"),
            LockError::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

impl std::error::Error for LockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LockError::Held(e) => Some(e),
            LockError::Io(e) => Some(e),
        }
    }
}
