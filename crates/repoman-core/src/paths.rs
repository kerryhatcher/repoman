//! Locations of repoman's data directory, database, socket, lock and log.

use std::path::{Path, PathBuf};

use std::os::unix::fs::PermissionsExt;

use directories::ProjectDirs;

/// Longest socket path we allow. The `sun_path` limit is 104 bytes on macOS, including the NUL.
pub const MAX_SOCKET_PATH: usize = 103;

/// Errors from resolving or preparing repoman's paths.
#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    #[error("could not determine a home directory for repoman data")]
    NoHome,
    #[error("socket path is too long ({len} bytes, max {MAX_SOCKET_PATH}): {}", path.display())]
    SocketPathTooLong { path: PathBuf, len: usize },
    #[error("could not prepare {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Where repoman keeps its files. Everything lives in `home`.
#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub db: PathBuf,
    pub socket: PathBuf,
    pub lock: PathBuf,
    pub log: PathBuf,
}

impl Paths {
    /// Puts the database, socket, lock and log files in `home`.
    pub fn in_dir(home: &Path) -> Paths {
        Paths {
            home: home.to_path_buf(),
            db: home.join("repoman.db"),
            socket: home.join("repoman.sock"),
            lock: home.join("repoman.lock"),
            log: home.join("service.log"),
        }
    }

    /// Uses `REPOMAN_HOME` if set, otherwise the platform data directory.
    pub fn from_env() -> Result<Paths, PathsError> {
        let paths = match std::env::var_os("REPOMAN_HOME") {
            Some(home) => Paths::in_dir(Path::new(&home)),
            None => {
                let dirs = ProjectDirs::from("", "", "repoman").ok_or(PathsError::NoHome)?;
                Paths::in_dir(dirs.data_dir())
            }
        };
        Ok(paths)
    }

    /// Creates `home` and sets it to `0700`. `home` must be a dedicated repoman directory.
    pub fn ensure_dirs(&self) -> Result<(), PathsError> {
        let io = |source| PathsError::Io {
            path: self.home.clone(),
            source,
        };
        std::fs::create_dir_all(&self.home).map_err(io)?;
        std::fs::set_permissions(&self.home, std::fs::Permissions::from_mode(0o700)).map_err(io)
    }

    /// Rejects a socket path that would not fit in `sun_path`.
    pub fn check_socket_len(&self) -> Result<(), PathsError> {
        let len = self.socket.as_os_str().len();
        if len > MAX_SOCKET_PATH {
            return Err(PathsError::SocketPathTooLong {
                path: self.socket.clone(),
                len,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    #[test]
    fn in_dir_places_all_files_under_home() {
        let p = Paths::in_dir(Path::new("/tmp/rm"));
        assert_eq!(p.home, Path::new("/tmp/rm"));
        assert_eq!(p.db, Path::new("/tmp/rm/repoman.db"));
        assert_eq!(p.socket, Path::new("/tmp/rm/repoman.sock"));
        assert_eq!(p.lock, Path::new("/tmp/rm/repoman.lock"));
        assert_eq!(p.log, Path::new("/tmp/rm/service.log"));
    }

    #[test]
    fn ensure_dirs_creates_private_directory() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::in_dir(&t.path().join("nested"));
        p.ensure_dirs().unwrap();
        let mode = std::fs::metadata(&p.home).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn ensure_dirs_tightens_an_existing_directory() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("existing");
        std::fs::DirBuilder::new()
            .mode(0o755)
            .create(&home)
            .unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        let p = Paths::in_dir(&home);
        p.ensure_dirs().unwrap();
        let mode = std::fs::metadata(&home).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn overlong_socket_path_is_rejected() {
        let p = Paths::in_dir(&PathBuf::from(format!("/tmp/{}", "x".repeat(120))));
        assert!(matches!(
            p.check_socket_len(),
            Err(PathsError::SocketPathTooLong { .. })
        ));
    }

    #[test]
    fn short_socket_path_is_accepted() {
        Paths::in_dir(Path::new("/tmp/rm"))
            .check_socket_len()
            .unwrap();
    }
}
