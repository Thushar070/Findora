//! Event normalization, cookie-based rename pairing, and bounded debouncing.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_PENDING_OPS: usize = 16_384;
const COOKIE_TTL: Duration = Duration::from_millis(300);

/// Normalized filesystem operation ready for incremental indexing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NormalizedOp {
    UpsertFile(PathBuf),
    DeleteFile(PathBuf),
    RenameFile { from: PathBuf, to: PathBuf },
    CreateDir(PathBuf),
    DeleteDir(PathBuf),
    RenameDir { from: PathBuf, to: PathBuf },
    FullReconcile(String),
}

#[derive(Debug, Clone)]
struct PendingMove {
    path: PathBuf,
    is_dir: bool,
    seen_at: Instant,
}

/// Pairs `IN_MOVED_FROM` and `IN_MOVED_TO` events using inotify cookies.
#[derive(Default)]
pub struct RenameCookieTracker {
    pending: HashMap<u32, PendingMove>,
}

impl RenameCookieTracker {
    pub fn record_moved_from(&mut self, cookie: u32, path: PathBuf, is_dir: bool, now: Instant) {
        self.pending.insert(
            cookie,
            PendingMove {
                path,
                is_dir,
                seen_at: now,
            },
        );
    }

    pub fn pair_moved_to(&mut self, cookie: u32, to_path: PathBuf, is_dir: bool) -> NormalizedOp {
        if let Some(from) = self.pending.remove(&cookie) {
            if from.is_dir || is_dir {
                NormalizedOp::RenameDir {
                    from: from.path,
                    to: to_path,
                }
            } else {
                NormalizedOp::RenameFile {
                    from: from.path,
                    to: to_path,
                }
            }
        } else if is_dir {
            NormalizedOp::CreateDir(to_path)
        } else {
            NormalizedOp::UpsertFile(to_path)
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Flushes unmatched `IN_MOVED_FROM` events (e.g. moved outside root) as deletions.
    pub fn drain_expired(&mut self, now: Instant) -> Vec<NormalizedOp> {
        let mut expired = Vec::new();
        self.pending.retain(|_, mv| {
            if now.duration_since(mv.seen_at) >= COOKIE_TTL {
                if mv.is_dir {
                    expired.push(NormalizedOp::DeleteDir(mv.path.clone()));
                } else {
                    expired.push(NormalizedOp::DeleteFile(mv.path.clone()));
                }
                false
            } else {
                true
            }
        });
        expired
    }
}

#[derive(Debug, Clone)]
struct CoalescedEntry {
    op: NormalizedOp,
    first_seen: Instant,
    last_seen: Instant,
}

/// Bounded per-root debounce & coalescing queue.
pub struct DebounceQueue {
    debounce: Duration,
    max_delay: Duration,
    entries: HashMap<PathBuf, CoalescedEntry>,
    order: VecDeque<PathBuf>,
    pub needs_full_reconcile: Option<String>,
}

impl DebounceQueue {
    #[must_use]
    pub fn new(debounce: Duration) -> Self {
        Self {
            debounce,
            max_delay: debounce.saturating_mul(4).max(Duration::from_millis(500)),
            entries: HashMap::new(),
            order: VecDeque::new(),
            needs_full_reconcile: None,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.needs_full_reconcile.is_none()
    }

    fn key_for(op: &NormalizedOp) -> Option<PathBuf> {
        match op {
            NormalizedOp::UpsertFile(p)
            | NormalizedOp::DeleteFile(p)
            | NormalizedOp::CreateDir(p)
            | NormalizedOp::DeleteDir(p) => Some(p.clone()),
            NormalizedOp::RenameFile { to, .. } | NormalizedOp::RenameDir { to, .. } => {
                Some(to.clone())
            }
            NormalizedOp::FullReconcile(_) => None,
        }
    }

    /// Pushes `op` into the bounded queue, coalescing rapid events on the same path.
    pub fn push(&mut self, op: NormalizedOp, now: Instant) {
        if let NormalizedOp::FullReconcile(reason) = op {
            self.entries.clear();
            self.order.clear();
            self.needs_full_reconcile = Some(reason);
            return;
        }

        if self.needs_full_reconcile.is_some() {
            return;
        }

        let Some(key) = Self::key_for(&op) else {
            return;
        };

        // Coalesce rename-from if the source had a pending upsert/create.
        if let NormalizedOp::RenameFile { ref from, .. } = op
            && let Some(prev) = self.entries.get(from)
            && matches!(prev.op, NormalizedOp::UpsertFile(_))
        {
            self.entries.remove(from);
        }

        if let Some(existing) = self.entries.get_mut(&key) {
            existing.last_seen = now;
            existing.op = coalesce_pair(&existing.op, op);
            return;
        }

        if self.entries.len() >= MAX_PENDING_OPS {
            self.entries.clear();
            self.order.clear();
            self.needs_full_reconcile = Some("debounce queue capacity exceeded".to_string());
            return;
        }

        self.order.push_back(key.clone());
        self.entries.insert(
            key,
            CoalescedEntry {
                op,
                first_seen: now,
                last_seen: now,
            },
        );
    }

    /// Drains operations whose debounce window or max-delay has elapsed.
    pub fn drain_ready(&mut self, now: Instant) -> Vec<NormalizedOp> {
        if let Some(reason) = self.needs_full_reconcile.take() {
            return vec![NormalizedOp::FullReconcile(reason)];
        }

        let mut ready = Vec::new();
        let mut remaining_order = VecDeque::with_capacity(self.order.len());

        while let Some(key) = self.order.pop_front() {
            let Some(entry) = self.entries.get(&key) else {
                continue;
            };
            let settled = now.duration_since(entry.last_seen) >= self.debounce;
            let max_elapsed = now.duration_since(entry.first_seen) >= self.max_delay;
            if settled || max_elapsed {
                if let Some(removed) = self.entries.remove(&key) {
                    ready.push(removed.op);
                }
            } else {
                remaining_order.push_back(key);
            }
        }

        self.order = remaining_order;
        ready
    }
}

fn coalesce_pair(prev: &NormalizedOp, next: NormalizedOp) -> NormalizedOp {
    match (prev, &next) {
        (NormalizedOp::UpsertFile(p), NormalizedOp::UpsertFile(_)) => {
            NormalizedOp::UpsertFile(p.clone())
        }
        (NormalizedOp::UpsertFile(p), NormalizedOp::DeleteFile(_)) => {
            NormalizedOp::DeleteFile(p.clone())
        }
        (NormalizedOp::DeleteFile(p), NormalizedOp::UpsertFile(_)) => {
            NormalizedOp::UpsertFile(p.clone())
        }
        (NormalizedOp::RenameFile { from, .. }, NormalizedOp::UpsertFile(to)) => {
            NormalizedOp::RenameFile {
                from: from.clone(),
                to: to.clone(),
            }
        }
        _ => next,
    }
}

/// Returns true if a filename looks like an ephemeral editor/atomic-save temp file.
#[must_use]
pub fn is_ephemeral_temp_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.ends_with('~')
        || name.ends_with(".swp")
        || name.ends_with(".swo")
        || name.ends_with(".tmp")
        || (name.starts_with(".#") || (name.starts_with('#') && name.ends_with('#')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_coalesces_bursts_and_bounds_queue() {
        let mut q = DebounceQueue::new(Duration::from_millis(100));
        let t0 = Instant::now();
        let p = PathBuf::from("/tmp/root/a.rs");

        q.push(NormalizedOp::UpsertFile(p.clone()), t0);
        q.push(
            NormalizedOp::UpsertFile(p.clone()),
            t0 + Duration::from_millis(20),
        );
        assert_eq!(q.len(), 1);
        assert!(q.drain_ready(t0 + Duration::from_millis(50)).is_empty());

        let ready = q.drain_ready(t0 + Duration::from_millis(130));
        assert_eq!(ready, vec![NormalizedOp::UpsertFile(p)]);
    }

    #[test]
    fn rename_cookie_pairs_moved_from_and_moved_to_and_expires_unmatched() {
        let mut tracker = RenameCookieTracker::default();
        let t0 = Instant::now();
        tracker.record_moved_from(42, PathBuf::from("/tmp/a.txt"), false, t0);
        let op = tracker.pair_moved_to(42, PathBuf::from("/tmp/b.txt"), false);
        assert_eq!(
            op,
            NormalizedOp::RenameFile {
                from: PathBuf::from("/tmp/a.txt"),
                to: PathBuf::from("/tmp/b.txt")
            }
        );

        tracker.record_moved_from(99, PathBuf::from("/tmp/gone.txt"), false, t0);
        let expired = tracker.drain_expired(t0 + Duration::from_millis(350));
        assert_eq!(
            expired,
            vec![NormalizedOp::DeleteFile(PathBuf::from("/tmp/gone.txt"))]
        );
    }
}
