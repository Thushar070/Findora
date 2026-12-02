# Findora

**Your filesystem, understood.**  
*Describe what you're looking for. Findora finds where it lives.*

Findora is a fully offline, local-first semantic filesystem search and navigation application for Linux (primary target: **Kali Linux Rolling, KDE Plasma 6, Wayland, x86_64**).

## Current Status: Release Candidate v0.1.1 (Phase 9 Complete)

- **Phases 0–8:** Global launcher shell with single-instance Unix socket (`--activate`), XDG Desktop Portal `GlobalShortcuts` (`Ctrl+Shift+Space`), user-selected roots (`crates/findora-filesystem`), SQLite + FTS5 + `sqlite-vec` (`crates/findora-storage`), plain/PDF/DOCX extraction (`crates/findora-extract`), local `BAAI/bge-small-en-v1.5` ONNX embeddings (`crates/findora-embeddings`), Tree-sitter AST & document structure parsing (`crates/findora-parse`), hybrid RRF search (`crates/findora-search`), live `inotify` incremental sync (`crates/findora-sync`), keyboard-first UI (`Ctrl+K` action menu, light/dark/system themes), and consistency/security hardening.
- **Phase 9:** Production release binary, `.deb` packaging (`packaging/linux/build-deb.sh`), Freedesktop `.desktop` entry & hicolor SVG/PNG icons, XDG data separation, and CI release-candidate workflow.

## Installation (Debian / Kali Linux)

### Option 1: Install from `.deb` Package

```bash
# Build the .deb package locally (requires build prerequisites below)
./packaging/linux/build-deb.sh

# Install the generated package
sudo apt install ./target/release/bundle/deb/findora_0.1.1_amd64.deb

# Launch from KDE Application Menu or via desktop ID:
gtk-launch findora
```

Runtime dependencies: `libwebkit2gtk-4.1-0`, `libgtk-3-0`, `xdg-desktop-portal`, `xdg-utils`.

### Uninstall

```bash
# Remove Findora binary, desktop entry, and icons (preserves user settings, DB, and models)
sudo apt remove findora
```

User data is stored under XDG directories (`~/.config/findora/settings.json`, `~/.local/share/findora/findora.db`, `~/.local/share/findora/models/`) and is preserved across upgrades and normal package removal.

## Offline Local Embedding Model Setup (`BAAI/bge-small-en-v1.5`)

Findora works immediately in **Keyword & Metadata** mode without any model. For **Semantic & Hybrid** search, manually place the verified `BAAI/bge-small-en-v1.5` ONNX files (`model.onnx`, `tokenizer.json`, `config.json`, `special_tokens_map.json`, `tokenizer_config.json`) in:

```text
~/.local/share/findora/models/bge-small-en-v1.5/
```

Then open **Settings → Local AI → Verify & Load Model**. Findora verifies the SHA-256 checksum locally and never downloads models automatically.

## Build Prerequisites (Debian / Kali Linux)

```bash
sudo apt-get update && sudo apt-get install -y \
  libwebkit2gtk-4.1-dev \
  libgtk-3-dev \
  libayatana-appindicator3-dev \
  librsvg2-dev \
  pkg-config \
  patchelf \
  desktop-file-utils \
  dpkg
```

## Verification Commands

```bash
cargo fmt --check
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p findora-desktop --features custom-protocol
cd frontend && npm ci && npm run typecheck && npm run build
```
