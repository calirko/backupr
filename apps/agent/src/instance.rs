//! One running agent per install.
//!
//! Two agents in the same folder share `backupr.conf`, so they authenticate as
//! the same session: the server keeps closing one socket for the other, and
//! each one's startup recovery reads the other's `backupr_job.lock` as a
//! crashed backup (reporting it failed and killing its 7z). This happened
//! when an older build ran a second agent for an argument it didn't know.
//!
//! The guard is an exclusive OS lock on `backupr-agent.lock` next to the exe,
//! held for the life of the process. The OS drops it when the process exits,
//! however it exits, so a crash never leaves it stuck. With it held, a
//! leftover job lockfile can only come from a previous process, never a live one.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Held for the life of the process; dropping it releases the lock.
pub struct InstanceGuard {
    _file: File,
}

/// Takes the lock, waiting up to `wait` for a previous instance to exit (a
/// service restart can start the new process just before the old one is gone).
pub fn acquire(wait: Duration) -> Result<InstanceGuard> {
    let dir = exe_dir();
    let lock_path = dir.join("backupr-agent.lock");
    let pid_path = dir.join("backupr-agent.pid");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| anyhow!("Cannot open {}: {e}", lock_path.display()))?;

    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(TryLockError::WouldBlock) => {
                let other = std::fs::read_to_string(&pid_path)
                    .map(|p| format!(" (PID {})", p.trim()))
                    .unwrap_or_default();
                return Err(anyhow!(
                    "Another Backupr agent is already running from {}{other}. \
                     Only one can run per install; stop it first.",
                    dir.display()
                ));
            }
            Err(TryLockError::Error(e)) => {
                return Err(anyhow!("Cannot lock {}: {e}", lock_path.display()));
            }
        }
    }

    // Kept beside the lock, not in it: on Windows a locked file can't be read.
    let _ = std::fs::write(&pid_path, std::process::id().to_string());
    Ok(InstanceGuard { _file: file })
}
