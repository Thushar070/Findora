# Findora

**Describe what you're looking for. Findora finds where it lives.**

Findora is a fully offline, local-first semantic filesystem search and navigation application for Linux (primary target: Kali Linux Rolling, KDE Plasma 6, Wayland, x86_64).

## Current Status: Phase 7 (Desktop Actions & User Experience)

Implemented:
- **Phase 0:** Cargo workspace, React + TypeScript + Vite frontend, CI workflow, and offline/storage/watcher/Wayland feasibility prototypes.
- **Phase 1:** Global launcher shell with single-instance Unix socket (`--activate` support), XDG Desktop Portal `GlobalShortcuts` integration (`Ctrl+Shift+Space` default), local settings persistence, `Escape` dismissal, and keyboard navigation.
- **Phase 2:** User-selected indexing roots (`crates/findora-filesystem`, `crates/findora-storage`), native XDG Portal folder picker, iterative root-bounded traversal with configurable exclusions, SQLite metadata persistence, pause/resume/remove lifecycle, and real-time scan progress UI.
- **Phase 3:** Local content extraction (`crates/findora-extract`: plain text/source, DOCX, PDF), SQLite FTS5 indexing (`entries_fts` with BM25 & snippets), metadata + full-text search, root-validated desktop file actions, and debounced launcher search UI.
- **Phase 4:** Fully offline local embeddings (`crates/findora-embeddings` with `BAAI/bge-small-en-v1.5`, SHA-256 verification, and context-preserving chunking), persistent `sqlite-vec` cosine vector storage, Reciprocal Rank Fusion (RRF) hybrid search (`crates/findora-search`), incremental background embedding indexing (`src-tauri/src/embedder.rs`), and model status / search mode controls.
- **Phase 5:** Structured AST & document understanding (`crates/findora-parse` with Tree-sitter for Rust, Python, Java, JS, TS, TSX, C, C++, HTML, CSS, plus SQL, Markdown/MDX, DOCX, and page-level PDF), SQLite V4 `symbols` / `symbol_relationships` / `document_sections` storage, incremental parsing, and structure-aware hybrid search & UI presentation.
- **Phase 6:** Incremental Linux `inotify` filesystem monitoring & synchronization (`crates/findora-sync`), V5 `root_sync_state` + incremental SQLite upsert/rename/subtree-delete operations, new-directory race closure, `IN_MOVED_FROM`/`IN_MOVED_TO` cookie pairing, bounded debounce coalescing, `IN_Q_OVERFLOW` reconciliation recovery, and live watcher status & controls in the UI.
- **Phase 7:** Polished keyboard-first desktop experience (`Ctrl+K` / `Shift+Enter` / `F10` result action menu, `Ctrl+Enter` reveal, `Ctrl+T` open terminal safely in containing folder, `Ctrl+Shift+C` / `Ctrl+Alt+C` copy absolute/relative paths, `Ctrl+,` settings, `Ctrl+Shift+F` folders), first-run onboarding, light/dark/system theming, tabbed settings (`General`, `Search`, `Local AI`, `Exclusions`, `Monitoring`, `About`), dynamic launcher/expanded window sizing, and redacted diagnostic export.

## System Prerequisites (Debian / Kali Linux)

To build the Tauri 2 desktop shell (`src-tauri`), install:

```bash
sudo apt-get update && sudo apt-get install -y \
  libwebkit2gtk-4.1-dev \
  libgtk-3-dev \
  libayatana-appindicator3-dev \
  librsvg2-dev \
  pkg-config \
  patchelf
```

## Verification Commands

```bash
# Rust core crate
cargo fmt --check
cargo check -p findora-common
cargo test -p findora-common
cargo clippy -p findora-common --all-targets -- -D warnings

# Frontend
cd frontend && npm ci && npm run typecheck && npm run build
```
