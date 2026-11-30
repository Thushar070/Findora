# Findora

**Describe what you're looking for. Findora finds where it lives.**

Findora is a fully offline, local-first semantic filesystem search and navigation application for Linux (primary target: Kali Linux Rolling, KDE Plasma 6, Wayland, x86_64).

## Current Status: Phase 0 (Repository Foundation & Technical Feasibility)

Implemented in Phase 0:
- Cargo workspace (`crates/findora-common`, `src-tauri`) with Rust 2024 edition (`rust-toolchain.toml` pinned to `1.95.0`).
- Minimal React + TypeScript + Vite frontend shell (`frontend/`).
- CI workflow (`.github/workflows/ci.yml`).
- Isolated technical feasibility prototypes under `experiments/`:
  - `exp_a_wayland_shortcut`: XDG Desktop Portal `GlobalShortcuts` session & `Ctrl+Shift+Space` binding on KDE Plasma 6 Wayland.
  - `exp_b_embeddings`: Offline local `BAAI/bge-small-en-v1.5` ONNX inference with SHA-256 verification (tested under `unshare -rn`).
  - `exp_c_storage_vec`: SQLite WAL + FTS5 + `sqlite-vec` persistence and query benchmarks.
  - `exp_d_inotify`: Linux `inotify` lifecycle, burst, and race-condition observations.
- Architecture decisions ([docs/architecture-decisions.md](docs/architecture-decisions.md)) and Phase 0 report ([docs/phase0-completion.md](docs/phase0-completion.md)).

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
