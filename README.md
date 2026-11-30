# Findora

**Describe what you're looking for. Findora finds where it lives.**

Findora is a fully offline, local-first semantic filesystem search and navigation application for Linux (primary target: Kali Linux Rolling, KDE Plasma 6, Wayland, x86_64).

## Current Status: Phase 1 (Global Launcher)

Implemented:
- **Phase 0:** Cargo workspace (`crates/findora-common`, `src-tauri`), React + TypeScript + Vite frontend, CI workflow, and offline/storage/watcher/Wayland feasibility prototypes under `experiments/`.
- **Phase 1:** Global launcher shell with single-instance Unix socket (`--activate` support), XDG Desktop Portal `GlobalShortcuts` integration (`Ctrl+Shift+Space` default), local settings persistence (`settings.json`), `Escape` dismissal, keyboard navigation, and manual KDE System Settings fallback guidance.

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
