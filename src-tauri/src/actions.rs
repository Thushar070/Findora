use findora_common::FindoraError;
use findora_storage::Storage;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Validates that `raw_path` resolves inside a configured root before any desktop action.
pub fn validate_action_path(storage: &Storage, raw_path: &str) -> Result<PathBuf, FindoraError> {
    storage.validate_path_in_roots(Path::new(raw_path))
}

fn spawn_xdg_open(target: &Path) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(target.as_os_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to launch xdg-open: {e}"))
}

/// Opens a validated file or directory using the desktop default handler (`xdg-open`).
pub fn open_path(storage: &Storage, raw_path: &str) -> Result<(), String> {
    let canonical = validate_action_path(storage, raw_path).map_err(|e| e.to_string())?;
    spawn_xdg_open(&canonical)
}

/// Opens the containing directory for a validated file (or the directory itself).
pub fn open_containing_folder(storage: &Storage, raw_path: &str) -> Result<(), String> {
    let canonical = validate_action_path(storage, raw_path).map_err(|e| e.to_string())?;
    let target = if canonical.is_dir() {
        canonical.as_path()
    } else {
        canonical.parent().unwrap_or(canonical.as_path())
    };
    spawn_xdg_open(target)
}

/// Reveals a validated path in the desktop file manager via `org.freedesktop.FileManager1`,
/// falling back to opening its containing directory.
pub fn reveal_path(storage: &Storage, raw_path: &str) -> Result<(), String> {
    let canonical = validate_action_path(storage, raw_path).map_err(|e| e.to_string())?;
    let uri = format!("file://{}", canonical.to_string_lossy());
    let status = Command::new("dbus-send")
        .arg("--session")
        .arg("--dest=org.freedesktop.FileManager1")
        .arg("--type=method_call")
        .arg("/org/freedesktop/FileManager1")
        .arg("org.freedesktop.FileManager1.ShowItems")
        .arg(format!("array:string:{uri}"))
        .arg("string:")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    match status {
        Ok(_) => Ok(()),
        Err(_) => open_containing_folder(storage, raw_path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_validation_rejects_paths_outside_configured_roots() {
        let base = std::env::temp_dir().join("findora_action_boundary_test");
        let _ = std::fs::remove_dir_all(&base);
        let root_dir = base.join("allowed");
        let outside_dir = base.join("outside");
        std::fs::create_dir_all(&root_dir).expect("mkdir allowed");
        std::fs::create_dir_all(&outside_dir).expect("mkdir outside");
        let allowed_file = root_dir.join("ok.txt");
        let outside_file = outside_dir.join("secret.txt");
        std::fs::write(&allowed_file, b"ok").expect("write");
        std::fs::write(&outside_file, b"secret").expect("write");

        let mut db = Storage::open_in_memory().expect("db");
        let canon_root = std::fs::canonicalize(&root_dir).expect("canon");
        db.add_root(
            &canon_root.to_string_lossy(),
            canon_root.to_string_lossy().as_bytes(),
            "allowed",
        )
        .expect("add root");

        assert!(validate_action_path(&db, &allowed_file.to_string_lossy()).is_ok());
        assert!(validate_action_path(&db, &outside_file.to_string_lossy()).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }
}
