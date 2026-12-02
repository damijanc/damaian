//! Writing files that several processes read and write at once.
//!
//! Since spec 110 the shell, one session host per working session and every
//! spec 57 worker share one data directory, and two of them can work in one
//! checkout. A file one of them rewrites must never be read half-written by
//! another, and a check-then-write another process can interleave must hold a
//! lock both sides take. These are the two primitives for that (spec 110 D4).

use crate::error::{ClientError, Result};
use crate::hash::create_id;
use std::fs::{self, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::Path;

/// Writes `path` through a temp file in the same directory and a rename, so a
/// reader in any process sees the old file or the new one, never part of
/// either, and a crash leaves one of the two. The temp name is unique, so two
/// processes writing at once do not write into each other's file; the last
/// rename wins.
///
/// A symbolic link at `path` is followed and its target replaced, so a config
/// file the user keeps elsewhere stays linked.
pub fn write_replacing(path: &Path, bytes: &[u8]) -> Result<()> {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let directory = resolved
        .parent()
        .ok_or_else(|| ClientError::Io(format!("{} has no parent", resolved.display())))?;
    fs::create_dir_all(directory)?;
    let file_name = resolved.file_name().unwrap_or_default().to_string_lossy();
    let temp_path = directory.join(format!(".{file_name}.{}.tmp", create_id("w")));
    // An existing file keeps its mode, as an in-place write would have kept it.
    let written = fs::write(&temp_path, bytes)
        .and_then(|()| match fs::metadata(&resolved) {
            Ok(existing) => fs::set_permissions(&temp_path, existing.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| fs::rename(&temp_path, &resolved));
    if written.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    Ok(written?)
}

/// An exclusive advisory lock on a sidecar file, held until dropped.
///
/// `flock` locks an open file description, so it excludes another process and
/// another `CrossProcessLock` in this process alike. Closing the descriptor on
/// drop releases it, also when the holder crashes.
pub struct CrossProcessLock {
    _file: fs::File,
}

impl CrossProcessLock {
    /// Blocks until the lock at `path` is this caller's, creating the file and
    /// its directory first.
    pub fn acquire(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        loop {
            // SAFETY: `flock` only reads the descriptor, which `file` owns for
            // the whole call and for as long as the guard lives.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
                return Ok(Self { _file: file });
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("damaian-shared-file-{name}-{}", create_id("t")));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_link_is_followed_and_stays_a_link() {
        let dir = scratch("link");
        let target = dir.join("real.conf");
        fs::write(&target, "old\n").unwrap();
        let link = dir.join("link.conf");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        write_replacing(&link, b"new\n").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "new\n");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_replaced_file_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("mode");
        let path = dir.join("config.conf");
        fs::write(&path, "old\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        write_replacing(&path, b"new\n").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_lock_excludes_another_holder_until_dropped() {
        let dir = scratch("lock");
        let path = dir.join("locks").join("one.lock");
        let held = CrossProcessLock::acquire(&path).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let waiter = {
            let path = path.clone();
            std::thread::spawn(move || {
                let _lock = CrossProcessLock::acquire(&path).unwrap();
                sender.send(()).unwrap();
            })
        };
        // The waiter cannot have the lock while this one is held.
        assert!(
            receiver
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err()
        );
        drop(held);
        receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the lock is free once dropped");
        waiter.join().unwrap();
        let _ = fs::remove_dir_all(dir);
    }
}
