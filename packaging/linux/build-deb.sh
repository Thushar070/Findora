#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${FINDORA_VERSION:-0.1.0}"
ARCH="${FINDORA_ARCH:-amd64}"
PKG_NAME="findora"
STAGE_DIR="$ROOT_DIR/target/release/bundle/deb/${PKG_NAME}_${VERSION}_${ARCH}"
OUT_DEB="$ROOT_DIR/target/release/bundle/deb/${PKG_NAME}_${VERSION}_${ARCH}.deb"

cd "$ROOT_DIR"

echo "[1/5] Building frontend production bundle..."
(cd frontend && npm run build)

echo "[2/5] Building findora-desktop release binary..."
cargo build --release -p findora-desktop

BIN_PATH="$ROOT_DIR/target/release/findora-desktop"
if [[ ! -x "$BIN_PATH" ]]; then
  echo "error: release binary missing at $BIN_PATH" >&2
  exit 1
fi

echo "[3/5] Validating .desktop entry..."
desktop-file-validate "$ROOT_DIR/packaging/linux/org.findora.desktop.desktop"

echo "[4/5] Staging Debian package tree..."
rm -rf "$STAGE_DIR"
mkdir -p \
  "$STAGE_DIR/DEBIAN" \
  "$STAGE_DIR/usr/bin" \
  "$STAGE_DIR/usr/share/applications" \
  "$STAGE_DIR/usr/share/icons/hicolor/32x32/apps" \
  "$STAGE_DIR/usr/share/icons/hicolor/128x128/apps" \
  "$STAGE_DIR/usr/share/icons/hicolor/256x256/apps" \
  "$STAGE_DIR/usr/share/icons/hicolor/512x512/apps" \
  "$STAGE_DIR/usr/share/icons/hicolor/scalable/apps"

install -m 0755 "$BIN_PATH" "$STAGE_DIR/usr/bin/findora-desktop"
install -m 0644 "$ROOT_DIR/packaging/linux/org.findora.desktop.desktop" \
  "$STAGE_DIR/usr/share/applications/org.findora.desktop.desktop"
install -m 0644 "$ROOT_DIR/src-tauri/icons/32x32.png" \
  "$STAGE_DIR/usr/share/icons/hicolor/32x32/apps/findora.png"
install -m 0644 "$ROOT_DIR/src-tauri/icons/128x128.png" \
  "$STAGE_DIR/usr/share/icons/hicolor/128x128/apps/findora.png"
install -m 0644 "$ROOT_DIR/src-tauri/icons/128x128@2x.png" \
  "$STAGE_DIR/usr/share/icons/hicolor/256x256/apps/findora.png"
install -m 0644 "$ROOT_DIR/src-tauri/icons/icon.png" \
  "$STAGE_DIR/usr/share/icons/hicolor/512x512/apps/findora.png"
install -m 0644 "$ROOT_DIR/src-tauri/icons/findora.svg" \
  "$STAGE_DIR/usr/share/icons/hicolor/scalable/apps/findora.svg"

INSTALLED_KB="$(du -sk "$STAGE_DIR/usr" | awk '{print $1}')"
cat > "$STAGE_DIR/DEBIAN/control" <<EOF
Package: ${PKG_NAME}
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_KB}
Maintainer: Findora Contributors <https://github.com/Thushar070/Findora>
Homepage: https://github.com/Thushar070/Findora
Depends: libwebkit2gtk-4.1-0, libgtk-3-0, xdg-desktop-portal, xdg-utils
Description: Your filesystem, understood.
 Findora is a fully offline, local-first semantic filesystem search and
 navigation utility for Linux (KDE Plasma 6 Wayland / Debian-based systems).
 Local embedding models (BAAI/bge-small-en-v1.5) are imported separately.
EOF

echo "[5/5] Building .deb archive..."
dpkg-deb --root-owner-group --build "$STAGE_DIR" "$OUT_DEB"
echo "Built package: $OUT_DEB ($(du -h "$OUT_DEB" | awk '{print $1}'))"
