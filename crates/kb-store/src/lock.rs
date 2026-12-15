//! `.kb/lock` lockfile: PID + timestamp with staleness detection.
//!
//! The lock is ADVISORY (KBINFRA-04): acquisition is check-then-create, not
//! an atomic `O_EXCL` mutex, so two racing processes could both proceed.
//! The same check-then-use window applies to the lockfile write itself: the
//! symlink refusal check and the subsequent write are not atomic. The
//! lockfile carries no secrets and `generation` remains the real guard
//! against concurrent-write corruption.
//! Mutual exclusion is best-effort; correctness under concurrency comes from
//! atomic temp+rename writes plus the `generation` conflict check, which
//! refuses stale read-modify-write cycles.
//!
//! Every mutating [`crate::Store`] operation holds the lock while writing.
//! A lock older than [`STALE_AFTER_SECS`] seconds, or one whose PID no longer
//! exists, is treated as stale and may be replaced. Anything else refuses
//! with [`crate::StoreError::Locked`]. The lock file is removed on drop.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::StoreError;
use crate::now_secs;

/// Locks older than this are considered stale and replaceable.
pub const STALE_AFTER_SECS: u64 = 60;

/// RAII guard for the `.kb/lock` lockfile. Removed on drop.
#[derive(Debug)]
pub struct LockGuard {
    path: PathBuf,
}

impl LockGuard {
    /// Acquire the lock under `kb_dir` (the `.kb` directory itself).
    ///
    /// Fail closed on boundary swaps before anything else: a symlinked
    /// `.kb` dir would move the lock (and every guarded write) outside the
    /// store, and a symlinked lockfile would make the guard track the wrong
    /// file. See [`crate::store`] for the Windows junction limitation.
    pub fn acquire(kb_dir: &Path) -> Result<Self, StoreError> {
        crate::store::reject_symlink(kb_dir)?;
        let path = kb_dir.join("lock");
        crate::store::reject_symlink(&path)?;
        if path.exists() {
            match fs::read_to_string(&path) {
                Ok(content) => {
                    if !is_stale(&content, now_secs()) {
                        return Err(StoreError::Locked(format!("lock held: {}", path.display())));
                    }
                    // Stale: fall through and replace it.
                }
                Err(err) => {
                    return Err(StoreError::Locked(format!(
                        "unreadable lock {}: {err}",
                        path.display()
                    )));
                }
            }
        }
        fs::create_dir_all(kb_dir)?;
        fs::write(
            &path,
            format!("pid={} time={}\n", std::process::id(), now_secs()),
        )?;
        Ok(Self { path })
    }

    /// Parse `pid=.. time=..` lock content. `None` when unparseable.
    fn parse(content: &str) -> Option<(u32, u64)> {
        let mut pid: Option<u32> = None;
        let mut time: Option<u64> = None;
        for part in content.split_whitespace() {
            if let Some(value) = part.strip_prefix("pid=") {
                pid = value.parse().ok();
            } else if let Some(value) = part.strip_prefix("time=") {
                time = value.parse().ok();
            }
        }
        match (pid, time) {
            (Some(pid), Some(time)) => Some((pid, time)),
            _ => None,
        }
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// A lock is stale when it is unparseable-never (fail closed: unparseable
/// counts as live), older than [`STALE_AFTER_SECS`], or its PID is gone.
fn is_stale(content: &str, now: u64) -> bool {
    let Some((pid, time)) = LockGuard::parse(content) else {
        return false;
    };
    if now.saturating_sub(time) > STALE_AFTER_SECS {
        return true;
    }
    match pid_alive(pid) {
        Some(alive) => !alive,
        None => false,
    }
}

/// Best-effort liveness probe. `None` on platforms without a probe.
fn pid_alive(pid: u32) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        Some(Path::new(&format!("/proc/{pid}")).exists())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        return None;
    }
}

#[cfg(test)]
mod tests {
    use super::{is_stale, LockGuard};

    #[test]
    fn parses_lock_content() {
        assert_eq!(LockGuard::parse("pid=1234 time=5678\n"), Some((1234, 5678)));
        assert_eq!(LockGuard::parse("garbage"), None);
    }

    #[test]
    fn old_lock_is_stale() {
        assert!(is_stale("pid=1 time=1", 1_000_000));
    }

    #[test]
    fn fresh_live_lock_is_not_stale() {
        let now = super::now_secs();
        let content = format!("pid={} time={now}", std::process::id());
        assert!(!is_stale(&content, now));
    }

    #[test]
    fn dead_pid_is_stale() {
        // PIDs near u32::MAX are not expected to exist.
        let now = super::now_secs();
        assert!(is_stale(&format!("pid={} time={now}", u32::MAX - 7), now));
    }

    #[test]
    fn unparseable_lock_is_not_stale() {
        assert!(!is_stale("not a lock", 1_000_000));
    }
}
