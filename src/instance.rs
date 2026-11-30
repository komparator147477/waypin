//! Cross-process locking in the user's private runtime directory.

use std::ffi::{OsStr, OsString};
use std::fs::{File, TryLockError};
use std::io;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::Path;

use gtk::glib;
use rustix::fs::{self, Mode, OFlags};

#[derive(Debug)]
pub struct SessionLock(File);

impl Drop for SessionLock {
    fn drop(&mut self) {
        // A concurrently forked child may still hold a copy of the file
        // descriptor until exec, even with CLOEXEC.
        if let Err(error) = self.0.unlock() {
            eprintln!("waypin: could not release the session lock: {error}");
        }
    }
}

pub fn lock_current_session() -> io::Result<Option<SessionLock>> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "XDG_RUNTIME_DIR is required for the daemon lock",
        )
    })?;
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let runtime = Path::new(&runtime);
    let session = session_key(
        runtime,
        set("WAYLAND_DISPLAY").as_deref(),
        set("DISPLAY").as_deref(),
        set("XDG_SESSION_ID").as_deref(),
    );
    lock(runtime, &session)
}

fn session_key(
    runtime: &Path,
    wayland: Option<&OsStr>,
    x11: Option<&OsStr>,
    session: Option<&OsStr>,
) -> OsString {
    if let Some(display) = wayland {
        let path = runtime.join(display);
        let canonical = path.canonicalize().unwrap_or(path);
        let mut key = OsString::from("wayland:");
        key.push(canonical);
        key
    } else if let Some(display) = x11 {
        // X11 screens share one server, selection and shortcut daemon.
        let display = display.to_string_lossy();
        let (host, number) = display.rsplit_once(':').unwrap_or(("", &display));
        let number = number.split('.').next().unwrap_or(number);
        let host = if host == "unix" || host.starts_with("unix/") || host.ends_with("/unix") {
            ""
        } else {
            host
        };
        format!("x11:{host}:{number}").into()
    } else {
        let mut key = OsString::from("session:");
        key.push(session.unwrap_or(OsStr::new("unknown")));
        key
    }
}

fn lock(runtime: &Path, session: &OsStr) -> io::Result<Option<SessionLock>> {
    if !runtime.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "XDG_RUNTIME_DIR must be absolute",
        ));
    }
    let path_error =
        |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", runtime.display()));
    let directory = File::from(
        fs::open(
            runtime,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| path_error(error.into()))?,
    );
    let uid = rustix::process::geteuid().as_raw();
    let metadata = directory.metadata().map_err(path_error)?;
    if metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(path_error(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime directory must be private and owned by this user",
        )));
    }

    let digest = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, session.as_bytes())
        .expect("GLib implements SHA-256");
    let name = format!("waypin-background-{digest}.lock");
    let lock_error = |error: io::Error| {
        io::Error::new(
            error.kind(),
            format!("{}: {error}", runtime.join(&name).display()),
        )
    };
    let file = File::from(
        fs::openat(
            &directory,
            name.as_str(),
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|error| lock_error(error.into()))?,
    );
    let metadata = file.metadata().map_err(lock_error)?;
    if !metadata.is_file() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(lock_error(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "lock must be a private regular file owned by this user",
        )));
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(SessionLock(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(lock_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn runtime() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    #[test]
    fn lock_contention_is_scoped_to_the_display() {
        let runtime = runtime();
        let path = runtime.path();
        let first = session_key(
            path,
            Some(OsStr::new("wayland-0")),
            Some(OsStr::new(":0")),
            None,
        );
        let same = session_key(path, Some(path.join("wayland-0").as_os_str()), None, None);
        let second = session_key(
            path,
            Some(OsStr::new("wayland-1")),
            Some(OsStr::new(":0")),
            None,
        );
        let held = lock(path, &first).unwrap().unwrap();
        assert!(lock(path, &same).unwrap().is_none());
        assert!(lock(path, &second).unwrap().is_some());
        drop(held);
        assert!(lock(path, &first).unwrap().is_some());
    }

    #[test]
    fn x11_screen_and_local_aliases_share_a_lock() {
        let key = |display| session_key(Path::new("/tmp"), None, Some(OsStr::new(display)), None);
        assert_eq!(key(":0"), key("unix/:0.1"));
        assert_ne!(key(":0"), key(":1"));
        assert_ne!(key(":0"), key("remote:0"));
    }

    #[test]
    fn lock_failures_and_symlinks_are_not_contention() {
        let runtime = runtime();
        let key = OsStr::new("x11::0");
        drop(lock(runtime.path(), key).unwrap().unwrap());
        let path = std::fs::read_dir(runtime.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/dev/null", &path).unwrap();
        assert!(lock(runtime.path(), key).is_err());
        std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            lock(runtime.path(), key).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(lock(Path::new("relative"), key).is_err());
    }
}
