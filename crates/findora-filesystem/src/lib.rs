//! Root validation, exclusion matching, and safe Linux filesystem discovery.

use findora_common::{EntryType, ExclusionConfig, ExclusionRule, ExclusionRuleType, FindoraError};
use findora_storage::DiscoveredEntry;
use std::collections::{HashSet, VecDeque};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

const BATCH_SIZE: usize = 256;

/// Validated, canonicalized indexing root ready for persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedRoot {
    pub canonical_path: PathBuf,
    pub display_path: String,
    pub path_bytes: Vec<u8>,
    pub display_name: String,
}

/// Validates a candidate directory before adding it as an indexing root.
pub fn validate_root_candidate(
    candidate: &Path,
    existing_root_paths: &[String],
) -> Result<ValidatedRoot, FindoraError> {
    if !candidate.exists() {
        return Err(FindoraError::InvalidRoot(format!(
            "path does not exist: {}",
            candidate.display()
        )));
    }

    let meta = std::fs::metadata(candidate).map_err(|e| {
        FindoraError::InvalidRoot(format!("cannot inspect {}: {e}", candidate.display()))
    })?;
    if !meta.is_dir() {
        return Err(FindoraError::InvalidRoot(format!(
            "selected path is not a directory: {}",
            candidate.display()
        )));
    }

    // Verify the directory is readable without requiring elevated privileges.
    std::fs::read_dir(candidate).map_err(|e| {
        FindoraError::InvalidRoot(format!(
            "directory is not readable {}: {e}",
            candidate.display()
        ))
    })?;

    let canonical = std::fs::canonicalize(candidate).map_err(|e| {
        FindoraError::InvalidRoot(format!(
            "failed to canonicalize {}: {e}",
            candidate.display()
        ))
    })?;

    for existing in existing_root_paths {
        let existing_path = Path::new(existing);
        let existing_canon =
            std::fs::canonicalize(existing_path).unwrap_or_else(|_| existing_path.to_path_buf());

        if canonical == existing_canon {
            return Err(FindoraError::InvalidRoot(format!(
                "directory is already indexed: {}",
                canonical.display()
            )));
        }
        if canonical.starts_with(&existing_canon) {
            return Err(FindoraError::InvalidRoot(format!(
                "directory {} is already covered by parent root {}",
                canonical.display(),
                existing_canon.display()
            )));
        }
        if existing_canon.starts_with(&canonical) {
            return Err(FindoraError::InvalidRoot(format!(
                "directory {} overlaps existing child root {}",
                canonical.display(),
                existing_canon.display()
            )));
        }
    }

    let display_path = canonical.to_string_lossy().into_owned();
    let path_bytes = canonical.as_os_str().as_bytes().to_vec();
    let display_name = canonical
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| display_path.clone());

    Ok(ValidatedRoot {
        canonical_path: canonical,
        display_path,
        path_bytes,
        display_name,
    })
}

/// Fast lookup matcher for directory, file, extension, and glob exclusions.
#[derive(Debug, Clone)]
pub struct ExclusionMatcher {
    dirs: HashSet<String>,
    files: HashSet<String>,
    extensions: HashSet<String>,
    prefixes: Vec<String>,
    rules: Vec<ExclusionRule>,
}

fn glob_match(pattern: &str, text: &str, case_sensitive: bool) -> bool {
    let p: Vec<char> = if case_sensitive {
        pattern.chars().collect()
    } else {
        pattern.to_lowercase().chars().collect()
    };
    let t: Vec<char> = if case_sensitive {
        text.chars().collect()
    } else {
        text.to_lowercase().chars().collect()
    };
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None::<usize>, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn eq_str(a: &str, b: &str, case_sensitive: bool) -> bool {
    if case_sensitive {
        a == b
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

impl ExclusionMatcher {
    /// Builds a matcher from [`ExclusionConfig`].
    #[must_use]
    pub fn from_config(cfg: &ExclusionConfig) -> Self {
        Self {
            dirs: cfg.excluded_dirs.iter().cloned().collect(),
            files: cfg.excluded_files.iter().cloned().collect(),
            extensions: cfg
                .excluded_extensions
                .iter()
                .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|e| !e.is_empty())
                .collect(),
            prefixes: cfg.excluded_prefixes.clone(),
            rules: cfg.rules.iter().filter(|r| r.enabled).cloned().collect(),
        }
    }

    /// Returns true if a directory with `name` should be skipped.
    #[must_use]
    pub fn is_dir_excluded(&self, name: &OsStr) -> bool {
        let s = name.to_string_lossy();
        if self.dirs.contains(s.as_ref()) {
            return true;
        }
        for rule in &self.rules {
            let pat = rule.pattern.trim();
            if pat.is_empty() {
                continue;
            }
            match rule.rule_type {
                ExclusionRuleType::DirName
                    if eq_str(s.as_ref(), pat.trim_end_matches('/'), rule.case_sensitive) =>
                {
                    return true;
                }
                ExclusionRuleType::Glob
                    if glob_match(pat.trim_end_matches('/'), s.as_ref(), rule.case_sensitive) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    /// Returns true if a file with `name` should be skipped.
    #[must_use]
    pub fn is_file_excluded(&self, name: &OsStr) -> bool {
        let s = name.to_string_lossy();
        if self.files.contains(s.as_ref()) {
            return true;
        }
        if self.prefixes.iter().any(|p| s.starts_with(p.as_str())) {
            return true;
        }
        let ext_opt = Path::new(name)
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase());
        if let Some(ref ext_lower) = ext_opt
            && self.extensions.contains(ext_lower)
        {
            return true;
        }
        for rule in &self.rules {
            let pat = rule.pattern.trim();
            if pat.is_empty() {
                continue;
            }
            match rule.rule_type {
                ExclusionRuleType::FileName => {
                    if eq_str(s.as_ref(), pat, rule.case_sensitive) {
                        return true;
                    }
                }
                ExclusionRuleType::Extension => {
                    let clean_pat = pat.trim_start_matches('.').trim_start_matches("*.");
                    if let Some(ext_raw) = Path::new(name).extension().map(|e| e.to_string_lossy())
                        && eq_str(ext_raw.as_ref(), clean_pat, rule.case_sensitive)
                    {
                        return true;
                    }
                }
                ExclusionRuleType::Glob => {
                    if glob_match(pat, s.as_ref(), rule.case_sensitive) {
                        return true;
                    }
                }
                ExclusionRuleType::ExactPath | ExclusionRuleType::DirName => {}
            }
        }
        false
    }

    /// Returns true if an entry at `rel_path` (relative to root) matches any rule.
    #[must_use]
    pub fn is_entry_excluded(&self, rel_path: &str, name: &OsStr, is_dir: bool) -> bool {
        if is_dir {
            if self.is_dir_excluded(name) {
                return true;
            }
        } else if self.is_file_excluded(name) {
            return true;
        }
        let norm_rel = rel_path.trim_start_matches('/');
        for rule in &self.rules {
            let pat = rule
                .pattern
                .trim()
                .trim_start_matches("./")
                .trim_start_matches('/');
            if pat.is_empty() {
                continue;
            }
            match rule.rule_type {
                ExclusionRuleType::ExactPath => {
                    let clean_pat = pat.trim_end_matches('/');
                    if eq_str(norm_rel, clean_pat, rule.case_sensitive)
                        || (norm_rel.len() > clean_pat.len()
                            && eq_str(&norm_rel[..clean_pat.len()], clean_pat, rule.case_sensitive)
                            && norm_rel.as_bytes()[clean_pat.len()] == b'/')
                    {
                        return true;
                    }
                }
                ExclusionRuleType::Glob
                    if pat.contains('/') && glob_match(pat, norm_rel, rule.case_sensitive) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        false
    }
}

/// Summary of a completed or interrupted filesystem discovery run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoverySummary {
    pub files_discovered: i64,
    pub dirs_discovered: i64,
    pub errors_count: i64,
    pub cancelled: bool,
    pub sample_error: Option<String>,
}

fn system_time_to_unix(st: std::io::Result<std::time::SystemTime>) -> Option<i64> {
    st.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

fn is_special_unix_file(ft: &std::fs::FileType) -> bool {
    ft.is_socket() || ft.is_fifo() || ft.is_block_device() || ft.is_char_device()
}

/// Iteratively discovers entries under `root_path`, flushing bounded batches to `on_batch`.
/// Never follows symlinks outside `root_path` and never modifies source files.
pub fn discover_root<F>(
    root_path: &Path,
    exclusions: &ExclusionMatcher,
    stop_flag: &AtomicBool,
    mut on_batch: F,
) -> Result<DiscoverySummary, FindoraError>
where
    F: FnMut(&[DiscoveredEntry]) -> Result<bool, FindoraError>,
{
    let canonical_root = std::fs::canonicalize(root_path).map_err(|e| {
        FindoraError::InvalidRoot(format!("root unavailable {}: {e}", root_path.display()))
    })?;

    let root_meta = std::fs::metadata(&canonical_root).map_err(|e| {
        FindoraError::InvalidRoot(format!(
            "cannot stat root {}: {e}",
            canonical_root.display()
        ))
    })?;
    if !root_meta.is_dir() {
        return Err(FindoraError::InvalidRoot(format!(
            "root is not a directory: {}",
            canonical_root.display()
        )));
    }

    let mut visited_dirs: HashSet<(u64, u64)> = HashSet::new();
    visited_dirs.insert((root_meta.dev(), root_meta.ino()));

    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    queue.push_back(canonical_root.clone());

    let mut batch: Vec<DiscoveredEntry> = Vec::with_capacity(BATCH_SIZE);
    let mut summary = DiscoverySummary {
        files_discovered: 0,
        dirs_discovered: 0,
        errors_count: 0,
        cancelled: false,
        sample_error: None,
    };

    while let Some(current_dir) = queue.pop_front() {
        if stop_flag.load(Ordering::Relaxed) {
            summary.cancelled = true;
            break;
        }

        let read_dir = match std::fs::read_dir(&current_dir) {
            Ok(rd) => rd,
            Err(err) => {
                summary.errors_count += 1;
                if summary.sample_error.is_none() {
                    summary.sample_error =
                        Some(format!("cannot read {}: {err}", current_dir.display()));
                }
                continue;
            }
        };

        for entry_res in read_dir {
            if stop_flag.load(Ordering::Relaxed) {
                summary.cancelled = true;
                break;
            }

            let dir_entry = match entry_res {
                Ok(e) => e,
                Err(err) => {
                    summary.errors_count += 1;
                    if summary.sample_error.is_none() {
                        summary.sample_error = Some(format!("dir entry error: {err}"));
                    }
                    continue;
                }
            };

            let entry_path = dir_entry.path();
            let file_name = dir_entry.file_name();

            let sym_meta = match std::fs::symlink_metadata(&entry_path) {
                Ok(m) => m,
                Err(err) => {
                    // Handles files that disappeared between readdir and lstat, or permission issues.
                    summary.errors_count += 1;
                    if summary.sample_error.is_none() {
                        summary.sample_error =
                            Some(format!("cannot stat {}: {err}", entry_path.display()));
                    }
                    continue;
                }
            };

            let ft = sym_meta.file_type();
            if is_special_unix_file(&ft) {
                continue;
            }

            let rel_path = match entry_path.strip_prefix(&canonical_root) {
                Ok(p) => p,
                Err(_) => continue,
            };
            let rel_str = rel_path.to_string_lossy().into_owned();
            let parent_rel = rel_path
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name_str = file_name.to_string_lossy().into_owned();
            let path_bytes = entry_path.as_os_str().as_bytes().to_vec();

            if ft.is_symlink() {
                // Verify symlink target does not escape the selected root.
                if let Ok(resolved) = std::fs::canonicalize(&entry_path)
                    && !resolved.starts_with(&canonical_root)
                {
                    // Outside root boundary: do not follow or index target.
                    continue;
                }
                // Record symlink metadata without recursing into symlinked directories.
                batch.push(DiscoveredEntry {
                    relative_path: rel_str,
                    path_bytes,
                    parent_rel_path: parent_rel,
                    name: name_str,
                    extension: None,
                    entry_type: EntryType::Symlink,
                    size_bytes: sym_meta.len() as i64,
                    modified_ts: system_time_to_unix(sym_meta.modified()),
                    created_ts: system_time_to_unix(sym_meta.created()),
                    inode: Some(sym_meta.ino() as i64),
                    device_id: Some(sym_meta.dev() as i64),
                });
            } else if ft.is_dir() {
                if exclusions.is_entry_excluded(&rel_str, &file_name, true) {
                    continue;
                }
                let dir_id = (sym_meta.dev(), sym_meta.ino());
                if !visited_dirs.insert(dir_id) {
                    continue;
                }
                summary.dirs_discovered += 1;
                queue.push_back(entry_path);

                batch.push(DiscoveredEntry {
                    relative_path: rel_str,
                    path_bytes,
                    parent_rel_path: parent_rel,
                    name: name_str,
                    extension: None,
                    entry_type: EntryType::Directory,
                    size_bytes: 0,
                    modified_ts: system_time_to_unix(sym_meta.modified()),
                    created_ts: system_time_to_unix(sym_meta.created()),
                    inode: Some(sym_meta.ino() as i64),
                    device_id: Some(sym_meta.dev() as i64),
                });
            } else if ft.is_file() {
                if exclusions.is_entry_excluded(&rel_str, &file_name, false) {
                    continue;
                }
                summary.files_discovered += 1;
                let extension = Path::new(&file_name)
                    .extension()
                    .map(|e| e.to_string_lossy().into_owned());

                batch.push(DiscoveredEntry {
                    relative_path: rel_str,
                    path_bytes,
                    parent_rel_path: parent_rel,
                    name: name_str,
                    extension,
                    entry_type: EntryType::File,
                    size_bytes: sym_meta.len() as i64,
                    modified_ts: system_time_to_unix(sym_meta.modified()),
                    created_ts: system_time_to_unix(sym_meta.created()),
                    inode: Some(sym_meta.ino() as i64),
                    device_id: Some(sym_meta.dev() as i64),
                });
            }

            if batch.len() >= BATCH_SIZE {
                let keep_going = on_batch(&batch)?;
                batch.clear();
                if !keep_going {
                    summary.cancelled = true;
                    break;
                }
            }
        }
    }

    if !batch.is_empty() && !summary.cancelled {
        let keep_going = on_batch(&batch)?;
        if !keep_going {
            summary.cancelled = true;
        }
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn fresh_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn root_validation_rejects_missing_file_duplicate_and_overlapping_roots() {
        let base = fresh_temp_dir("findora_fs_root_val");
        let root_a = base.join("project");
        let child = root_a.join("sub");
        let sibling = base.join("project2");
        let file = base.join("plain.txt");

        std::fs::create_dir_all(&child).expect("mkdir child");
        std::fs::create_dir_all(&sibling).expect("mkdir sibling");
        std::fs::write(&file, b"hi").expect("write file");

        assert!(validate_root_candidate(&base.join("missing"), &[]).is_err());
        assert!(validate_root_candidate(&file, &[]).is_err());

        let v_a = validate_root_candidate(&root_a, &[]).expect("valid root_a");
        let existing = vec![v_a.display_path.clone()];

        // Duplicate & child & parent overlap must be rejected
        assert!(validate_root_candidate(&root_a, &existing).is_err());
        assert!(validate_root_candidate(&child, &existing).is_err());
        assert!(validate_root_candidate(&base, &existing).is_err());

        // Sibling with similar prefix ("project2" vs "project") must be allowed!
        assert!(validate_root_candidate(&sibling, &existing).is_ok());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn traversal_handles_exclusions_symlinks_non_utf8_permissions_and_special_files() {
        let base = fresh_temp_dir("findora_fs_traversal");
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("nested/empty_dir")).expect("mkdir nested");
        std::fs::create_dir_all(root.join("node_modules/pkg")).expect("mkdir excluded");
        std::fs::create_dir_all(root.join(".git/objects")).expect("mkdir git");
        std::fs::create_dir_all(root.join("restricted")).expect("mkdir restricted");
        std::fs::create_dir_all(&outside).expect("mkdir outside");

        // Normal files
        std::fs::write(root.join("README.txt"), b"hello").expect("write readme");
        std::fs::write(root.join("nested/main.rs"), b"fn main() {}").expect("write main.rs");

        // Excluded files & dirs
        std::fs::write(root.join("node_modules/pkg/index.js"), b"x").expect("write nm");
        std::fs::write(root.join(".git/config"), b"x").expect("write git");
        std::fs::write(root.join(".env"), b"SECRET=123").expect("write env");
        std::fs::write(root.join(".env.production"), b"SECRET=456").expect("write env prod");
        std::fs::write(root.join("id_ed25519"), b"PRIVATE").expect("write key");
        std::fs::write(root.join("cert.pem"), b"CERT").expect("write pem");

        // Outside file + symlink pointing outside root + broken symlink + symlink loop
        std::fs::write(outside.join("secret.txt"), b"outside").expect("write outside");
        symlink(outside.join("secret.txt"), root.join("escape_link")).expect("escape symlink");
        symlink(root.join("does_not_exist"), root.join("broken_link")).expect("broken symlink");
        symlink(&root, root.join("loop_link")).expect("loop symlink");

        // Non-UTF-8 filename
        let non_utf8_name =
            OsString::from_vec(vec![b'b', b'a', b'd', 0xff, b'.', b't', b'x', b't']);
        std::fs::write(root.join(&non_utf8_name), b"non-utf8").expect("write non-utf8");

        // Special FIFO file (must not hang or crash)
        let fifo_path = root.join("pipe.fifo");
        let _ = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status();

        // Permission-denied directory
        std::fs::write(root.join("restricted/hidden.txt"), b"no").expect("write restricted");
        std::fs::set_permissions(
            root.join("restricted"),
            std::fs::Permissions::from_mode(0o000),
        )
        .expect("chmod 000");

        let matcher = ExclusionMatcher::from_config(&ExclusionConfig::recommended());
        let stop = AtomicBool::new(false);
        let mut collected = Vec::new();
        let summary = discover_root(&root, &matcher, &stop, |batch| {
            collected.extend_from_slice(batch);
            Ok(true)
        })
        .expect("discover should not crash on permission error or symlinks");

        // Restore permissions so cleanup succeeds
        let _ = std::fs::set_permissions(
            root.join("restricted"),
            std::fs::Permissions::from_mode(0o755),
        );

        let names: HashSet<String> = collected.iter().map(|e| e.name.clone()).collect();
        assert!(names.contains("README.txt"));
        assert!(names.contains("main.rs"));
        assert!(names.contains("empty_dir"));
        assert!(!names.contains("index.js"));
        assert!(!names.contains("config"));
        assert!(!names.contains(".env"));
        assert!(!names.contains(".env.production"));
        assert!(!names.contains("id_ed25519"));
        assert!(!names.contains("cert.pem"));
        assert!(!names.contains("escape_link"));
        assert!(!names.contains("secret.txt"));
        assert!(!names.contains("pipe.fifo"));

        // Non-UTF-8 raw bytes preserved
        assert!(collected.iter().any(|e| {
            e.path_bytes
                .windows(4)
                .any(|w| w == [b'b', b'a', b'd', 0xff])
        }));

        // Permission error counted without crashing
        assert!(summary.errors_count >= 1);
        assert_eq!(summary.files_discovered, 3); // README.txt, main.rs, non-utf8

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn traversal_cancellation_stops_promptly() {
        let base = fresh_temp_dir("findora_fs_cancel");
        for i in 0..300 {
            std::fs::write(base.join(format!("f_{i}.txt")), b"x").expect("write");
        }
        let matcher = ExclusionMatcher::from_config(&ExclusionConfig::recommended());
        let stop = AtomicBool::new(true);
        let summary = discover_root(&base, &matcher, &stop, |_| Ok(true)).expect("discover");
        assert!(summary.cancelled);
        assert_eq!(summary.files_discovered, 0);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn default_exclusions_do_not_silently_hide_env_or_project_files() {
        let base = fresh_temp_dir("findora_fs_no_silent_env");
        std::fs::write(base.join(".env"), b"PORT=3000").expect("write .env");
        std::fs::write(base.join("credentials.json"), b"{}").expect("write cred");
        std::fs::write(base.join("notes.txt"), b"hello").expect("write notes");

        let matcher = ExclusionMatcher::from_config(&ExclusionConfig::default());
        let stop = AtomicBool::new(false);
        let mut collected = Vec::new();
        discover_root(&base, &matcher, &stop, |batch| {
            collected.extend_from_slice(batch);
            Ok(true)
        })
        .expect("discover");

        let names: HashSet<String> = collected.iter().map(|e| e.name.clone()).collect();
        assert!(names.contains(".env"), ".env must NOT be silently excluded");
        assert!(names.contains("credentials.json"));
        assert!(names.contains("notes.txt"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn user_defined_exclusion_rules_support_all_rule_types_and_toggling() {
        let cfg = ExclusionConfig {
            rules: vec![
                ExclusionRule {
                    id: "r1".into(),
                    enabled: true,
                    rule_type: ExclusionRuleType::ExactPath,
                    pattern: "secrets/api.txt".into(),
                    case_sensitive: true,
                    description: None,
                },
                ExclusionRule {
                    id: "r2".into(),
                    enabled: true,
                    rule_type: ExclusionRuleType::Glob,
                    pattern: "*.log".into(),
                    case_sensitive: false,
                    description: None,
                },
                ExclusionRule {
                    id: "r3".into(),
                    enabled: false,
                    rule_type: ExclusionRuleType::FileName,
                    pattern: ".env".into(),
                    case_sensitive: true,
                    description: None,
                },
            ],
            ..ExclusionConfig::default()
        };
        let matcher = ExclusionMatcher::from_config(&cfg);
        assert!(matcher.is_entry_excluded("secrets/api.txt", OsStr::new("api.txt"), false));
        assert!(!matcher.is_entry_excluded("other/api.txt", OsStr::new("api.txt"), false));
        assert!(matcher.is_entry_excluded("app.LOG", OsStr::new("app.LOG"), false));
        assert!(!matcher.is_entry_excluded(".env", OsStr::new(".env"), false));
    }
}
