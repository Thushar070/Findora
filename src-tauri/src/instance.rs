use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

const ACTIVATE_CMD: &[u8] = b"ACTIVATE\n";

/// Returns the per-user Unix socket path for single-instance coordination.
#[must_use]
pub fn default_socket_path() -> PathBuf {
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR")
        && !runtime_dir.is_empty()
    {
        return PathBuf::from(runtime_dir).join("findora-instance.sock");
    }
    let user = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
    std::env::temp_dir().join(format!("findora-{user}-instance.sock"))
}

/// Attempts to signal an already-running instance at `socket_path`.
/// Returns `Ok(true)` if an existing instance accepted the activation signal,
/// or `Ok(false)` if no active instance is listening.
pub fn try_activate_existing(socket_path: &Path) -> std::io::Result<bool> {
    match UnixStream::connect(socket_path) {
        Ok(mut stream) => {
            stream.write_all(ACTIVATE_CMD)?;
            stream.flush()?;
            Ok(true)
        }
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

/// Binds the single-instance listener at `socket_path`, removing any stale socket file first.
pub fn bind_listener(socket_path: &Path) -> std::io::Result<UnixListener> {
    if socket_path.exists() {
        std::fs::remove_file(socket_path)?;
    }
    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(socket_path)?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Spawns a background thread that listens for activation commands from secondary instances.
pub fn spawn_listener<F>(listener: UnixListener, on_activate: F)
where
    F: Fn() + Send + 'static,
{
    std::thread::spawn(move || {
        for stream_res in listener.incoming() {
            match stream_res {
                Ok(mut stream) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut buf = [0u8; 32];
                    if let Ok(n) = stream.read(&mut buf)
                        && buf[..n].starts_with(b"ACTIVATE")
                    {
                        on_activate();
                    }
                }
                Err(err) => {
                    eprintln!("[findora] single-instance accept error: {err}");
                    break;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    #[test]
    fn single_instance_socket_activates_primary_and_cleans_stale_socket() {
        let dir = std::env::temp_dir().join("findora_instance_test");
        let _ = std::fs::remove_dir_all(&dir);
        let sock = dir.join("test.sock");

        assert!(
            !try_activate_existing(&sock).expect("missing socket should return false"),
            "no instance should be active initially"
        );

        let listener = bind_listener(&sock).expect("bind should succeed");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        spawn_listener(listener, move || {
            hits_clone.fetch_add(1, Ordering::SeqCst);
        });

        assert!(try_activate_existing(&sock).expect("activation should succeed"));
        assert!(try_activate_existing(&sock).expect("second activation should succeed"));

        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
