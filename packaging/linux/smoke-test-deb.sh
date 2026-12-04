#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${FINDORA_VERSION:-0.1.3}"
ARCH="${FINDORA_ARCH:-amd64}"
DEB_PATH="$ROOT_DIR/target/release/bundle/deb/findora_${VERSION}_${ARCH}.deb"

if [[ ! -f "$DEB_PATH" ]]; then
  echo "error: .deb package not found at $DEB_PATH" >&2
  exit 1
fi

TMP_ROOT="$(mktemp -d /tmp/findora_smoke_XXXXXX)"
cleanup() {
  rm -rf "$TMP_ROOT"
}
trap cleanup EXIT

PKG_DIR="$TMP_ROOT/pkg"
XDG_CFG="$TMP_ROOT/xdg/cfg"
XDG_DATA="$TMP_ROOT/xdg/data"
XDG_RUN="$TMP_ROOT/xdg/run"
mkdir -p "$PKG_DIR" "$XDG_CFG" "$XDG_DATA" "$XDG_RUN"
chmod 700 "$XDG_RUN"

echo "[smoke 1/5] Extracting $DEB_PATH..."
dpkg-deb -x "$DEB_PATH" "$PKG_DIR"

BIN="$PKG_DIR/usr/bin/findora-desktop"
DESKTOP="$PKG_DIR/usr/share/applications/findora.desktop"
if [[ ! -x "$BIN" ]]; then
  echo "error: missing executable $BIN" >&2
  exit 1
fi
if [[ ! -f "$DESKTOP" ]]; then
  echo "error: missing desktop entry $DESKTOP" >&2
  exit 1
fi

echo "[smoke 2/5] Validating desktop entry & production binary..."
desktop-file-validate "$DESKTOP"
if ! grep -Fqa "tauri://localhost" "$BIN"; then
  echo "error: packaged binary missing custom-protocol marker (tauri://localhost)!" >&2
  exit 1
fi

echo "[smoke 3/5] Launching packaged binary offline in isolated XDG dirs..."
LAUNCH_PREFIX=()
if [[ -z "${DISPLAY:-}" && -z "${WAYLAND_DISPLAY:-}" ]]; then
  if command -v xvfb-run >/dev/null 2>&1; then
    LAUNCH_PREFIX=(xvfb-run -a)
  else
    echo "error: no DISPLAY/WAYLAND_DISPLAY and xvfb-run not installed" >&2
    exit 1
  fi
fi

UNSHARE_PREFIX=()
if unshare -rn true 2>/dev/null; then
  UNSHARE_PREFIX=(unshare -rn)
fi

LOG_FILE="$TMP_ROOT/findora.log"
env -u VITE_DEV_SERVER \
  XDG_CONFIG_HOME="$XDG_CFG" \
  XDG_DATA_HOME="$XDG_DATA" \
  XDG_RUNTIME_DIR="$XDG_RUN" \
  "${LAUNCH_PREFIX[@]}" "${UNSHARE_PREFIX[@]}" "$BIN" >"$LOG_FILE" 2>&1 &
PID=$!

SOCK="$XDG_RUN/findora-instance.sock"
for _ in $(seq 1 30); do
  if [[ -S "$SOCK" ]]; then
    break
  fi
  if ! kill -0 "$PID" 2>/dev/null; then
    echo "error: packaged binary exited prematurely:" >&2
    cat "$LOG_FILE" >&2
    exit 1
  fi
  sleep 0.5
done

echo "[smoke 4/5] Verifying single-instance socket & --activate..."
if [[ ! -S "$SOCK" ]]; then
  echo "error: missing single-instance socket $SOCK" >&2
  cat "$LOG_FILE" >&2
  kill "$PID" 2>/dev/null || true
  exit 1
fi
ACT_OUT="$(env XDG_CONFIG_HOME="$XDG_CFG" XDG_DATA_HOME="$XDG_DATA" XDG_RUNTIME_DIR="$XDG_RUN" "$BIN" --activate 2>&1)"
echo "$ACT_OUT"
if ! echo "$ACT_OUT" | grep -q "Existing instance activated"; then
  echo "error: --activate did not activate primary instance" >&2
  kill "$PID" 2>/dev/null || true
  exit 1
fi

echo "[smoke 5/5] Verifying SQLite DB initialization & clean stop..."
if [[ ! -f "$XDG_DATA/findora/findora.db" ]]; then
  echo "error: SQLite database not created at $XDG_DATA/findora/findora.db" >&2
  kill "$PID" 2>/dev/null || true
  exit 1
fi

kill "$PID" 2>/dev/null || true
wait "$PID" 2>/dev/null || true
echo "[smoke] Production .deb package smoke test PASSED."
