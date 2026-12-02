# Findora

**Your filesystem, understood.**  
*Describe what you're looking for. Findora finds where it lives.*

Findora is a fully offline, local-first semantic filesystem search and navigation application for Linux (**Kali Linux Rolling, KDE Plasma 6, Wayland, x86_64**).

## What Findora Does

Findora searches only the folders you explicitly select. It indexes file names, folder paths, file sizes, modified timestamps, extracted text (plain text, source code, Markdown, PDF, DOCX), and code/document structure completely locally — nothing is ever uploaded, and original files are never modified or deleted.

## Installation (Debian / Kali Linux)

```bash
# Build the .deb package
./packaging/linux/build-deb.sh

# Install the package
sudo apt install ./target/release/bundle/deb/findora_0.1.1_amd64.deb

# Launch from KDE Application Menu or via desktop ID
gtk-launch findora
```

Runtime dependencies: `libwebkit2gtk-4.1-0`, `libgtk-3-0`, `xdg-desktop-portal`, `xdg-utils`.

### Uninstall & Data Preservation

```bash
sudo apt remove findora
```

Removing the package removes `/usr/bin/findora-desktop`, `/usr/share/applications/findora.desktop`, and icons. User data under `~/.config/findora/settings.json`, `~/.local/share/findora/findora.db`, and `~/.local/share/findora/models/` is preserved across upgrades and normal removal.

## First-Time Setup

1. **Onboarding:** On first launch, Findora guides you through a 6-step setup (Welcome → Select Folders → Exclusions → Local AI → Indexing → First Search). You can revisit the full **Help** guide anytime (`F1` or the **Help** button).
2. **Adding Folders:** Open **Folders** (`Ctrl+Shift+F`) and click **Add Folder…** to select project or document folders.
3. **Search Modes:**
   - **Keyword Search:** Works immediately with zero AI model installed.
   - **Semantic Search:** Finds conceptually related files when exact words differ (requires a verified local ONNX model).
   - **Hybrid Search:** Combines Keyword, Semantic, and code/document structure ranking.

## User-Controlled Exclusions

Findora does **not** silently exclude `.env` or secret files by default. In **Settings → Exclusions**, you can:
- Click **Review Recommended Exclusions** to explicitly review and apply recommended rules (`.git`, `node_modules`, `target`, `.venv`, `.env`, `.env.*`, `*.pem`, `*.key`, `credentials.json`, `id_rsa`, `id_ed25519`).
- Add custom rules by **File Name**, **Directory Name**, **Extension**, **Glob (`*` / `?`)**, or **Exact Relative Path**, preview matches, toggle rules on/off, and click **Apply & Update Index** without deleting files on disk.

## Local Embedding Models (100% Offline)

Findora never downloads models automatically. To enable Semantic & Hybrid search, open **Settings → Local AI** and point Findora to a local directory containing:
- `model.onnx`
- `tokenizer.json`
- `config.json` (`hidden_size` 64–4096)
- `special_tokens_map.json`
- `tokenizer_config.json`

Use **Validate & Test Sample Input** to verify files, optional SHA-256 checksum, and sample inference before clicking **Save, Load & Switch Model**.

| Model | Dimensions / RAM | Status |
|---|---|---|
| `BAAI/bge-small-en-v1.5` | 384d / ~330 MiB | Tested & Supported |
| `intfloat/e5-small-v2`, `BAAI/bge-base-en-v1.5` | 384d–768d / ~350–650 MiB | Compatible in Principle (Untested) |
| GGUF / PyTorch-only / LLM chat models | — | Unsupported |

Switching to a model with different dimensions safely rebuilds the vector table while preserving your indexed file metadata and keyword search.

## Troubleshooting

- **Global shortcut (`Ctrl+Shift+Space`) not working:** Open **Settings → General → Retry Portal Registration**, or bind `findora-desktop --activate` in KDE System Settings → Shortcuts.
- **Semantic search says unavailable:** Load a local ONNX model in **Settings → Local AI** or switch the search mode dropdown to **Keyword Search**.
- **Missing files in search:** Check **Folders** for scan/permission status and **Settings → Exclusions** for active rules.

## Build & Verification Commands

```bash
cargo fmt --check
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p findora-desktop --features custom-protocol
cd frontend && npm ci && npm run typecheck && npm run build
```
