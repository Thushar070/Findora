//! Bidirectional Linux inotify watch descriptor registry.

use findora_filesystem::ExclusionMatcher;
use inotify::{WatchDescriptor, WatchMask, Watches};
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Inotify mask used for all watched directories.
pub fn dir_watch_mask() -> WatchMask {
    WatchMask::CREATE
        | WatchMask::MODIFY
        | WatchMask::CLOSE_WRITE
        | WatchMask::DELETE
        | WatchMask::MOVED_FROM
        | WatchMask::MOVED_TO
        | WatchMask::DELETE_SELF
        | WatchMask::MOVE_SELF
        | WatchMask::ONLYDIR
}

/// Tracks active inotify `WatchDescriptor <-> PathBuf` mappings for a single root.
#[derive(Default)]
pub struct WatchRegistry {
    wd_to_path: HashMap<WatchDescriptor, PathBuf>,
    path_to_wd: HashMap<PathBuf, WatchDescriptor>,
    visited_inodes: HashSet<(u64, u64)>,
}

impl WatchRegistry {
    #[must_use]
    pub fn len(&self) -> usize {
        self.wd_to_path.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.wd_to_path.is_empty()
    }

    #[must_use]
    pub fn path_for(&self, wd: &WatchDescriptor) -> Option<&PathBuf> {
        self.wd_to_path.get(wd)
    }

    /// Registers a single directory watch if not already watched.
    pub fn add_dir(&mut self, watches: &mut Watches, dir: &Path) -> Result<bool, String> {
        if self.path_to_wd.contains_key(dir) {
            return Ok(false);
        }
        let meta = std::fs::symlink_metadata(dir)
            .map_err(|e| format!("cannot stat {}: {e}", dir.display()))?;
        if !meta.file_type().is_dir() {
            return Ok(false);
        }
        let dev_ino = (meta.dev(), meta.ino());
        if !self.visited_inodes.insert(dev_ino) {
            return Ok(false);
        }

        match watches.add(dir, dir_watch_mask()) {
            Ok(wd) => {
                // Handle potential WatchDescriptor reuse by evicting any stale mapping first.
                if let Some(old_path) = self.wd_to_path.insert(wd.clone(), dir.to_path_buf())
                    && old_path != dir
                {
                    self.path_to_wd.remove(&old_path);
                }
                self.path_to_wd.insert(dir.to_path_buf(), wd);
                Ok(true)
            }
            Err(err) => {
                self.visited_inodes.remove(&dev_ino);
                Err(format!("inotify watch failed for {}: {err}", dir.display()))
            }
        }
    }

    /// Recursively registers watches for `start_dir` and non-excluded subdirectories,
    /// returning any newly discovered file paths inside `start_dir` (used to close the new-dir race).
    pub fn register_tree_and_collect_files(
        &mut self,
        watches: &mut Watches,
        canonical_root: &Path,
        start_dir: &Path,
        exclusions: &ExclusionMatcher,
    ) -> Result<Vec<PathBuf>, String> {
        let mut queue = VecDeque::new();
        queue.push_back(start_dir.to_path_buf());
        let mut discovered_files = Vec::new();

        while let Some(dir) = queue.pop_front() {
            if !dir.starts_with(canonical_root) {
                continue;
            }
            if let Err(err) = self.add_dir(watches, &dir) {
                // If inotify watch limit (ENOSPC) is hit, preserve working watches and report error.
                if err.contains("No space left on device") || err.contains("ENOSPC") {
                    return Err(format!(
                        "inotify watch limit reached while watching {}: {err}",
                        dir.display()
                    ));
                }
                continue;
            }

            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry_res in rd {
                let Ok(entry) = entry_res else {
                    continue;
                };
                let path = entry.path();
                let name = entry.file_name();
                let Ok(sym_meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                let ft = sym_meta.file_type();
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    if !exclusions.is_dir_excluded(&name) {
                        queue.push_back(path);
                    }
                } else if ft.is_file() && !exclusions.is_file_excluded(&name) {
                    discovered_files.push(path);
                }
            }
        }

        Ok(discovered_files)
    }

    /// Removes a watch descriptor (e.g. on `IN_IGNORED` or `IN_DELETE_SELF`).
    pub fn remove_by_wd(&mut self, wd: &WatchDescriptor) -> Option<PathBuf> {
        if let Some(path) = self.wd_to_path.remove(wd) {
            self.path_to_wd.remove(&path);
            Some(path)
        } else {
            None
        }
    }

    /// Updates stored paths when a watched directory is renamed from `old_dir` to `new_dir`.
    pub fn rename_subtree(&mut self, old_dir: &Path, new_dir: &Path) {
        let matching: Vec<(PathBuf, WatchDescriptor)> = self
            .path_to_wd
            .iter()
            .filter(|(p, _)| *p == old_dir || p.starts_with(old_dir))
            .map(|(p, wd)| (p.clone(), wd.clone()))
            .collect();

        for (old_p, wd) in matching {
            let new_p = if old_p == old_dir {
                new_dir.to_path_buf()
            } else if let Ok(rel) = old_p.strip_prefix(old_dir) {
                new_dir.join(rel)
            } else {
                continue;
            };
            self.path_to_wd.remove(&old_p);
            self.path_to_wd.insert(new_p.clone(), wd.clone());
            self.wd_to_path.insert(wd, new_p);
        }
    }

    /// Removes watches for `dir` and all its descendants.
    pub fn remove_subtree(&mut self, watches: &mut Watches, dir: &Path) {
        let matching: Vec<(PathBuf, WatchDescriptor)> = self
            .path_to_wd
            .iter()
            .filter(|(p, _)| *p == dir || p.starts_with(dir))
            .map(|(p, wd)| (p.clone(), wd.clone()))
            .collect();

        for (p, wd) in matching {
            self.path_to_wd.remove(&p);
            self.wd_to_path.remove(&wd);
            let _ = watches.remove(wd);
        }
    }
}
