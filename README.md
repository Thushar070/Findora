# Findora

**Your filesystem, understood.**  
*Describe what you're looking for. Findora finds where it lives.*

[![Rust](https://img.shields.io/badge/Rust-2024%20Edition%20(1.85%2B)-orange.svg)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB.svg)](https://v2.tauri.app/)
[![Platform](https://img.shields.io/badge/Platform-Linux%20x86__64%20(Wayland%20%2F%20X11)-blue.svg)](#installation)
[![Version](https://img.shields.io/badge/Version-0.1.3-2E6F40.svg)](#installation)
[![License](https://img.shields.io/badge/License-MIT-green.svg)](#license)

Findora is a **100% offline, local-first semantic filesystem search and navigation application** for Linux. It indexes only the folders you explicitly choose and combines SQLite FTS5 keyword matching, symbol-aware code/document parsing, and optional local ONNX vector embeddings — all running locally with zero network requests, zero telemetry, and zero automatic file modifications.

---

## Preview

<p align="center">
  <img src="assets/findora-demo.gif" alt="Findora Demo — Hybrid search, folder management, and local ONNX embeddings" width="880" />
</p>

### Screenshots

| Hybrid Search & Symbol Matches | Indexed Folders |
| :---: | :---: |
| <img src="assets/screenshots/search-results.png" alt="Findora Hybrid Search Results" width="440" /> | <img src="assets/screenshots/folder-management.png" alt="Findora Indexed Folders" width="440" /> |

| Local ONNX Embeddings (`bge-small-en-v1.5`) | User-Controlled Settings |
| :---: | :---: |
| <img src="assets/screenshots/local-ai.png" alt="Findora Local AI Models" width="440" /> | <img src="assets/screenshots/settings.png" alt="Findora Settings" width="440" /> |

---

## Why Findora?

- **Local & Private by Design:** Everything — scanning, text extraction, AST/symbol parsing, ONNX inference, and SQLite storage — runs strictly on your machine. Nothing is uploaded or logged externally.
- **Works Immediately Without AI:** Keyword search (FTS5 + exact/prefix filename + parsed symbol signatures) works out of the box with no model installed.
- **Natural-Language & Hybrid Recall:** Drop in a local ONNX embedding model (such as `BAAI/bge-small-en-v1.5`) to search conceptually when you remember *what* a file was about rather than its exact filename.
- **User-Controlled Defaults:** Global shortcuts (`shortcut_enabled: false`), live `inotify` watching (`monitoring_enabled: false`), and folder exclusions are all opt-in and configurable from the UI.
- **Read-Only on Your Files:** Removing a folder or updating exclusions only updates Findora's local SQLite index (`findora.db`); original files on disk are never moved, edited, or deleted.

---

## Features

- **Three Search Modes:** **Hybrid** (keyword + structure + semantic cosine), **Keyword** (FTS5 + filename + symbols), and **Semantic** (local vector search).
- **Rich Text & Code Extraction:** Indexes filenames, paths, metadata, and extracted content across `txt`, `md`, `mdx`, `json`, `yaml`, `yml`, `toml`, `xml`, `html`, `htm`, `css`, `js`, `mjs`, `cjs`, `ts`, `tsx`, `jsx`, `java`, `py`, `rs`, `c`, `h`, `cpp`, `hpp`, `cc`, `sql`, `sh`, `bash`, `zsh`, `csv`, `docx`, and `pdf`.
- **Structure & Symbol Awareness:** Surfaces matched code symbols and document sections (`interface AuthSession`, `function buildAuthHeaders`, headings, line ranges) directly in search cards.
- **Incremental Multi-Layer Caching:** Skips unchanged files on repeat scans using `(size, modified_ts, inode, device_id)` metadata checks alongside persistent extraction and embedding caches.
- **Transparent Exclusions:** Zero hidden exclusions by default. Review recommended rules (`.git`, `node_modules`, `target`, `.env`, `*.pem`, `*.key`, `credentials.json`, etc.) or define custom directory, filename, extension, glob, and relative-path rules.
- **Linux Desktop & Wayland Support:** Built with Tauri 2 + WebKitGTK, XDG Base Directory compliance, single-instance activation (`findora-desktop --activate`), and optional `xdg-desktop-portal` GlobalShortcuts registration.

---

## How It Works

```mermaid
flowchart LR
    A["Selected Folders"] --> B["findora-filesystem\nParallel Walker & Exclusions"]
    B --> C["findora-sync\nIncremental Metadata Cache"]
    C --> D["findora-extract\nText, PDF, DOCX & Code"]
    D --> E["findora-parse\nSymbols & Sections"]
    D --> F["findora-embeddings\nLocal ONNX (Optional)"]
    E --> G["findora-storage\nSQLite + FTS5 + Vector Index"]
    F --> G
    H["User Query"] --> I["findora-search\nKeyword / Semantic / Hybrid"]
    G --> I
```

1. **Discovery (`findora-filesystem` & `findora-sync`):** Walks only your chosen roots, applies your explicit exclusion rules, and checks cached file metadata to skip unmodified files.
2. **Extraction & Parsing (`findora-extract` & `findora-parse`):** Extracts bounded text from code, documents, PDFs, and DOCX files, then extracts symbols and document sections.
3. **Storage & Vectors (`findora-storage` & `findora-embeddings`):** Persists entries, FTS5 full-text indexes, and optional 384d–4096d ONNX chunk embeddings in `$XDG_DATA_HOME/findora/findora.db`.
4. **Search (`findora-search`):** Ranks results across filename, FTS5 content, symbol/section structure, and cosine vector similarity.

---

## Search Modes

| Mode | Requires Local AI Model? | Best Used For |
| :--- | :---: | :--- |
| **Hybrid** *(default)* | Optional (falls back cleanly to Keyword) | General daily search combining exact terms, symbols, and conceptual meaning |
| **Keyword** | No | Exact filenames, identifiers, error strings, extensions, and fast zero-AI setups |
| **Semantic** | Yes | Conceptual queries when you remember the topic rather than exact wording |

---

## Installation

### Option 1: Build & Install the `.deb` Package (Debian / Kali Linux)

Target environment: **Linux `x86_64` (tested on Kali Linux Rolling, KDE Plasma 6, Wayland)**.  
Runtime dependencies: `libwebkit2gtk-4.1-0`, `libgtk-3-0`, `xdg-desktop-portal`, `xdg-utils`.

```bash
git clone https://github.com/Thushar070/Findora.git
cd Findora

# Build frontend + Rust release binary + .deb package
./packaging/linux/build-deb.sh

# Install the generated package
sudo apt install ./target/release/bundle/deb/findora_0.1.3_amd64.deb

# Launch from your desktop menu or terminal
gtk-launch findora
```

To uninstall while preserving your configuration and index:

```bash
sudo apt remove findora
```

### Option 2: Build from Source

Requires **Rust 1.85+** (workspace pinned to `1.95.0` in `rust-toolchain.toml`) and **Node.js / npm**.

```bash
cd frontend && npm ci && npm run build && cd ..
cargo build --release -p findora-desktop --features custom-protocol
./target/release/findora-desktop
```

---

## First Launch & Usage

1. **Onboarding:** On first launch, Findora presents a 6-step guide (*Welcome → Folders → Exclusions → Local AI → Indexing → First Search*). You can dismiss it anytime or reopen **Help & Guide** (`F1`).
2. **Add Folders:** Open **Folders**, click **Add Folder…** (or paste a path and click **Add Path**), then run **Scan**.
3. **Search:** Type keywords or natural language, filter by folder, file type, or extension, and click a result card (or use its action menu) to open the file or reveal its location.
4. **Optional Shortcuts & Watching:** Global shortcut registration and live `inotify` filesystem monitoring are disabled by default; enable either in **Settings → General** when desired.

---

## Local AI Model Setup (100% Offline)

Findora never downloads models automatically. To enable Semantic and Vector-boosted Hybrid search, place an exported ONNX embedding model directory at `~/.local/share/findora/models/<model-name>/` (or point **Settings / Models → Local Model Directory** to any local folder) containing:

- `model.onnx`
- `tokenizer.json`
- `config.json` (`hidden_size` between `64` and `4096`)
- `special_tokens_map.json`
- `tokenizer_config.json`

Then open **Models**, optionally provide an expected `model.onnx` SHA-256 checksum, click **Validate & Test Sample Input**, and click **Save, Load & Switch Model** followed by **Generate Embeddings**.

| Model | Dimensions | Status |
| :--- | :---: | :--- |
| `BAAI/bge-small-en-v1.5` | 384d | Tested & Supported |
| `intfloat/e5-small-v2`, `all-MiniLM-L6-v2` | 384d | Compatible in Principle |
| GGUF / PyTorch-only / Chat LLMs | — | Unsupported |

---

## Configuration & Privacy

Findora follows the XDG Base Directory Specification:

- **Settings:** `$XDG_CONFIG_HOME/findora/settings.json` (`~/.config/findora/settings.json`)
- **Database & Index:** `$XDG_DATA_HOME/findora/findora.db` (`~/.local/share/findora/findora.db`)
- **Local Models (default path):** `$XDG_DATA_HOME/findora/models/` (`~/.local/share/findora/models/`)
- **Single-Instance Socket:** `$XDG_RUNTIME_DIR/findora-instance.sock`

All indexing, extraction, and vector search stay strictly on-device.

---

## Performance

Measured using the `findora-sync` `stress_bench` harness on a disk-backed **ext4 NVMe SSD** (`Intel Core i7-12650H`, `15 GiB RAM`) across synthetic file trees (metadata discovery, incremental skip caching, and SQLite persistence; does not include full ONNX embedding across 500k files):

| Dataset Size | Cold Index Time | Cold Throughput | Warm Re-Scan Time | Warm Throughput |
| ---: | ---: | ---: | ---: | ---: |
| `10,000` (`9,993` files) | `1.90 s` | `5,267 files/s` | `0.08 s` | `121,958 files/s` |
| `100,000` (`99,917` files) | `22.96 s` | `4,352 files/s` | `0.83 s` | `120,892 files/s` |
| `250,000` (`249,788` files) | `49.85 s` | `5,011 files/s` | `2.06–2.75 s` | `90,710–121,301 files/s` |
| `500,000` (`499,575` files) | `110.26 s` | `4,531 files/s` | `6.81 s` | `73,312 files/s` |

---

## Development

Run the full verification suite locally:

```bash
cargo fmt --all -- --check
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=2

cd frontend
npm ci
npm run typecheck
npm run build
```

---

## Project Structure

```text
Findora/
├── crates/
│   ├── findora-common/       # Shared types, XDG paths, settings & error definitions
│   ├── findora-embeddings/   # Local ONNX runtime + tokenizer inference
│   ├── findora-extract/      # Bounded text extraction (code, docs, PDF, DOCX)
│   ├── findora-filesystem/   # Parallel directory traversal & exclusion matching
│   ├── findora-parse/        # Code symbol & document section extraction
│   ├── findora-search/       # Keyword, semantic, and hybrid ranking engine
│   ├── findora-storage/      # SQLite schema, FTS5, vector tables & caches
│   └── findora-sync/         # Incremental scan/reconcile pipeline & benchmarks
├── frontend/                 # React 19 + TypeScript + Vite UI
├── packaging/linux/          # .deb packaging script, .desktop entry & smoke test
├── src-tauri/                # Tauri 2 desktop shell, IPC commands & portal integration
└── assets/                   # README demo GIF and application screenshots
```

---

## Roadmap

- Expanded language-specific symbol parsers and richer document previews
- Additional verified ONNX embedding model presets
- Broader Linux distribution packaging beyond `.deb`

---

## Contributing

Contributions, bug reports, and pull requests are welcome. Please run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace -- --test-threads=2`, and `cd frontend && npm run typecheck && npm run build` before opening a PR.

---

## License

Findora is licensed under the **MIT License** (see `Cargo.toml`).
