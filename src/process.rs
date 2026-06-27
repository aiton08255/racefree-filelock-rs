//! Cross-platform PID liveness checks.
//!
//! POSIX: `kill(pid, 0)` returns 0 if the process exists. Signal 0 is
//! a permission check that doesn't actually deliver a signal.
//!
//! Windows: `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid)`
//! returns NULL if the process doesn't exist. We treat NULL as "not
//! alive" — conservatively false on access-denied, same behavior as
//! the Python version.

/// True iff a process with `pid` is currently running.
///
/// With the `identity` feature, pass `identity = Some("substring")` and
/// the function additionally checks that the process's command line
/// contains the substring. Without `identity`, this is just an existence
/// check.
///
/// Returns `false` for any non-positive PID. Never panics — any
/// platform error returns `false`.
#[cfg(feature = "identity")]
pub fn is_pid_alive(pid: u32, identity: Option<&str>) -> bool {
    if !exists(pid) {
        return false;
    }
    let Some(ident) = identity else { return true };
    use sysinfo::{Pid, System};
    let mut sys = System::new();
    sys.refresh_processes(
        sysinfo::ProcessesToUpdate::Some(&[Pid::from(pid as usize)]),
        true,
    );
    let Some(proc) = sys.process(Pid::from(pid as usize)) else {
        return false;
    };
    // cmd() returns Vec<OsString>; join to a single string and substring-match
    let cmd: String = proc
        .cmd()
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    cmd.contains(ident)
}

/// True iff a process with `pid` is currently running. (No-identity version.)
#[cfg(not(feature = "identity"))]
pub fn is_pid_alive(pid: u32, _identity: Option<&str>) -> bool {
    exists(pid)
}

#[cfg(unix)]
fn exists(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: `kill` with sig=0 just performs a permission check; it
    // does not deliver a signal. The pid_t conversion is checked: PIDs
    // on POSIX fit in i32 by spec.
    let pid_t = pid as libc::pid_t;
    if pid_t < 0 {
        return false;
    }
    unsafe { libc::kill(pid_t, 0) == 0 }
}

#[cfg(windows)]
fn exists(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess returns NULL on failure (process not found
    // or access denied). On success we own the handle and must close it.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
        if handle.is_null() {
            return false;
        }
        CloseHandle(handle);
        true
    }
}
