#[cfg(unix)]
use std::ffi::c_int;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::path::PathBuf;

#[derive(Debug)]
pub enum SingleInstanceError {
    AlreadyRunning {
        lock_path: PathBuf,
    },
    Io {
        lock_path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for SingleInstanceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRunning { lock_path } => {
                write!(f, "already running (lock: {})", lock_path.display())
            }
            Self::Io { lock_path, source } => {
                write!(f, "io error (lock: {}): {}", lock_path.display(), source)
            }
        }
    }
}

impl std::error::Error for SingleInstanceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::AlreadyRunning { .. } => None,
        }
    }
}

#[derive(Debug)]
pub struct SingleInstanceGuard {
    _file: File,
}

impl SingleInstanceGuard {
    pub fn default_lock_path() -> PathBuf {
        std::env::temp_dir().join("equaform-8-standalone.lock")
    }

    pub fn acquire() -> Result<Self, SingleInstanceError> {
        Self::acquire_at(Self::default_lock_path())
    }

    pub fn acquire_at(path: impl Into<PathBuf>) -> Result<Self, SingleInstanceError> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|source| SingleInstanceError::Io {
                lock_path: path.clone(),
                source,
            })?;

        #[cfg(unix)]
        {
            const LOCK_EX: c_int = 2;
            const LOCK_NB: c_int = 4;
            unsafe extern "C" {
                fn flock(fd: c_int, operation: c_int) -> c_int;
            }
            // SAFETY: file.as_raw_fd() is a valid open file descriptor owned by file.
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock {
                    return Err(SingleInstanceError::AlreadyRunning { lock_path: path });
                }
                return Err(SingleInstanceError::Io {
                    lock_path: path,
                    source: err,
                });
            }
        }

        let _ = file.set_len(0);
        let _ = file.seek(SeekFrom::Start(0));
        let _ = writeln!(file, "{}", std::process::id());

        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_lock_path() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("equaform-test-{}-{}.lock", std::process::id(), n))
    }

    #[cfg(unix)]
    #[test]
    fn acquire_at_blocks_second_concurrent_lock() {
        let path = unique_lock_path();
        let _guard = SingleInstanceGuard::acquire_at(&path).expect("first acquire");
        let res = SingleInstanceGuard::acquire_at(&path);
        assert!(matches!(
            res,
            Err(SingleInstanceError::AlreadyRunning { .. })
        ));
        drop(_guard);
        let _ = fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[test]
    fn dropping_guard_allows_reacquisition() {
        let path = unique_lock_path();
        {
            let _guard = SingleInstanceGuard::acquire_at(&path).expect("first acquire");
        }
        let guard = SingleInstanceGuard::acquire_at(&path).expect("re-acquire");
        drop(guard);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn distinct_lock_paths_do_not_conflict() {
        let p1 = unique_lock_path();
        let p2 = unique_lock_path();
        let g1 = SingleInstanceGuard::acquire_at(&p1).expect("g1");
        let g2 = SingleInstanceGuard::acquire_at(&p2).expect("g2");
        drop(g1);
        drop(g2);
        let _ = fs::remove_file(&p1);
        let _ = fs::remove_file(&p2);
    }

    #[test]
    fn default_lock_path_uses_expected_filename() {
        let p = SingleInstanceGuard::default_lock_path();
        assert_eq!(
            p.file_name(),
            Some(std::ffi::OsStr::new("equaform-8-standalone.lock"))
        );
    }
}
