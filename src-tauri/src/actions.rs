use findora_common::FindoraError;
use findora_storage::Storage;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Validates that `raw_path` exists, is a regular file or directory, and resolves inside a configured root.
pub fn validate_action_path(storage: &Storage, raw_path: &str) -> Result<PathBuf, FindoraError> {
    let candidate = Path::new(raw_path);
    let sym_meta = std::fs::symlink_metadata(candidate).map_err(|_| {
        FindoraError::Filesystem(format!(
            "target no longer exists on disk (it may have been moved or deleted): {raw_path}"
        ))
    })?;
    let canonical = storage.validate_path_in_roots(candidate)?;
    let target_meta = std::fs::metadata(&canonical).map_err(|e| {
        FindoraError::Filesystem(format!("cannot access validated target {raw_path}: {e}"))
    })?;
    if !(target_meta.is_file() || target_meta.is_dir()) {
        return Err(FindoraError::Filesystem(format!(
            "refusing action on non-regular filesystem object (type={:?}): {raw_path}",
            sym_meta.file_type()
        )));
    }
    Ok(canonical)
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

/// Resolves the containing directory for a validated file or returns the directory itself.
pub fn resolve_containing_dir(canonical: &Path) -> &Path {
    if canonical.is_dir() {
        canonical
    } else {
        canonical.parent().unwrap_or(canonical)
    }
}

/// Opens a validated file or directory using the desktop default handler (`xdg-open`).
pub fn open_path(storage: &Storage, raw_path: &str) -> Result<(), String> {
    let canonical = validate_action_path(storage, raw_path).map_err(|e| e.to_string())?;
    spawn_xdg_open(&canonical)
}

/// Opens the containing directory for a validated file (or the directory itself).
pub fn open_containing_folder(storage: &Storage, raw_path: &str) -> Result<(), String> {
    let canonical = validate_action_path(storage, raw_path).map_err(|e| e.to_string())?;
    let target = resolve_containing_dir(&canonical);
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

fn try_spawn_terminal(
    program: &str,
    args: &[&std::ffi::OsStr],
    cwd: &Path,
) -> Result<bool, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match cmd.spawn() {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("failed to launch {program}: {err}")),
    }
}

/// Opens a terminal emulator safely inside the containing directory of `raw_path`.
pub fn open_terminal_in_folder(storage: &Storage, raw_path: &str) -> Result<(), String> {
    let canonical = validate_action_path(storage, raw_path).map_err(|e| e.to_string())?;
    let target_dir = resolve_containing_dir(&canonical);
    let dir_arg = target_dir.as_os_str();

    if let Some(term) = std::env::var_os("TERMINAL")
        && let Some(term_str) = term.to_str()
        && !term_str.trim().is_empty()
        && try_spawn_terminal(term_str.trim(), &[], target_dir)?
    {
        return Ok(());
    }

    let candidates: &[(&str, &[&std::ffi::OsStr])] = &[
        ("konsole", &[std::ffi::OsStr::new("--workdir"), dir_arg]),
        ("kitty", &[std::ffi::OsStr::new("--directory"), dir_arg]),
        (
            "alacritty",
            &[std::ffi::OsStr::new("--working-directory"), dir_arg],
        ),
        (
            "wezterm",
            &[
                std::ffi::OsStr::new("start"),
                std::ffi::OsStr::new("--cwd"),
                dir_arg,
            ],
        ),
        (
            "gnome-terminal",
            &[std::ffi::OsStr::new("--working-directory"), dir_arg],
        ),
        (
            "xfce4-terminal",
            &[std::ffi::OsStr::new("--working-directory"), dir_arg],
        ),
        ("x-terminal-emulator", &[]),
    ];

    for (prog, args) in candidates {
        if try_spawn_terminal(prog, args, target_dir)? {
            return Ok(());
        }
    }

    Err("no supported terminal emulator found (checked $TERMINAL, konsole, kitty, alacritty, wezterm, gnome-terminal, xfce4-terminal, x-terminal-emulator)".to_string())
}

/// Computes a safe root-relative display path (`<root_name>/<rel_path>`) for a validated path.
pub fn compute_relative_path(storage: &Storage, raw_path: &str) -> Result<String, String> {
    let canonical = validate_action_path(storage, raw_path).map_err(|e| e.to_string())?;
    let roots = storage.list_roots().map_err(|e| e.to_string())?;
    for root in roots {
        let root_path = Path::new(&root.path);
        if let Ok(rel) = canonical.strip_prefix(root_path) {
            let rel_str = rel.to_string_lossy();
            if rel_str.is_empty() {
                return Ok(root.display_name);
            }
            return Ok(format!("{}/{}", root.display_name, rel_str));
        }
    }
    Err(format!(
        "path does not belong to any configured root: {}",
        canonical.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_action_test(name: &str) -> (PathBuf, PathBuf, PathBuf, Storage) {
        let base = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&base);
        let root_dir = base.join("allowed");
        let outside_dir = base.join("outside");
        std::fs::create_dir_all(root_dir.join("nested")).expect("mkdir allowed");
        std::fs::create_dir_all(&outside_dir).expect("mkdir outside");
        let allowed_file = root_dir.join("nested").join("ok.txt");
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
        (base, allowed_file, outside_file, db)
    }

    #[test]
    fn action_validation_rejects_paths_outside_configured_roots() {
        let (base, allowed_file, outside_file, db) =
            setup_action_test("findora_action_boundary_test");
        assert!(validate_action_path(&db, &allowed_file.to_string_lossy()).is_ok());
        assert!(validate_action_path(&db, &outside_file.to_string_lossy()).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn action_validation_handles_missing_and_deleted_files() {
        let (base, allowed_file, _, db) = setup_action_test("findora_action_missing_test");
        std::fs::remove_file(&allowed_file).expect("delete file");
        let err = validate_action_path(&db, &allowed_file.to_string_lossy())
            .expect_err("deleted file must fail");
        assert!(err.to_string().contains("no longer exists"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn relative_path_and_containing_dir_respect_root_boundaries() {
        let (base, allowed_file, outside_file, db) =
            setup_action_test("findora_action_relpath_test");
        let rel =
            compute_relative_path(&db, &allowed_file.to_string_lossy()).expect("relative path");
        assert_eq!(rel, "allowed/nested/ok.txt");
        assert!(compute_relative_path(&db, &outside_file.to_string_lossy()).is_err());

        let canonical = validate_action_path(&db, &allowed_file.to_string_lossy()).expect("canon");
        assert_eq!(
            resolve_containing_dir(&canonical),
            canonical.parent().expect("parent")
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn open_terminal_and_open_path_reject_outside_or_missing_paths() {
        let (base, _, outside_file, db) = setup_action_test("findora_action_reject_test");
        assert!(open_terminal_in_folder(&db, &outside_file.to_string_lossy()).is_err());
        assert!(open_path(&db, &outside_file.to_string_lossy()).is_err());
        assert!(reveal_path(&db, "/nonexistent/findora/path/file.txt").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
