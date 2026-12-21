#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

export PATH="$HOME/.cargo/bin:$PATH"

# Reuse the local cargo home that already has the release artifacts cached.
LOCAL_CARGO_HOME="${WDX_CARGO_HOME:-/private/var/folders/lh/rnwskv8d2_39vsh51yd9b5p00000gn/T/opencode/cargo-home-alt}"
if [ -d "$LOCAL_CARGO_HOME/registry" ]; then
  export CARGO_HOME="$LOCAL_CARGO_HOME"
fi

# Local Rune checkout used when the network/git dependency is unavailable.
RUNE_PATCH="${RUNE_PATCH:-/private/var/folders/lh/rnwskv8d2_39vsh51yd9b5p00000gn/T/opencode/rune-ref/repo/crates/rune}"
CARGO_ARGS=(build --release)
if [ -d "$RUNE_PATCH" ]; then
  CARGO_ARGS+=(--offline --config "patch.\"https://github.com/anomalyco/rune\".rune.path=\"$RUNE_PATCH\"")
fi

cargo "${CARGO_ARGS[@]}"

BIN="$ROOT/target/release/wdx-git-gui"
APP_SRC="$ROOT/dist/WDX Git.app"
APP_DST="/Applications/WDX Git.app"

if [ ! -f "$BIN" ]; then
  echo "missing built binary: $BIN" >&2
  exit 1
fi
if [ ! -d "$APP_SRC" ]; then
  echo "missing app bundle: $APP_SRC" >&2
  exit 1
fi

# Quit a running copy so the bundle can be replaced and relaunched cleanly.
pkill -x wdx-git-gui 2>/dev/null || true

install -m 755 "$BIN" "$APP_SRC/Contents/MacOS/wdx-git-gui"
codesign --force --deep --sign - "$APP_SRC" >/dev/null 2>&1

if [ -d "$APP_DST" ]; then
  install -m 755 "$BIN" "$APP_DST/Contents/MacOS/wdx-git-gui"
else
  rm -rf "$APP_DST"
  cp -R "$APP_SRC" "$APP_DST"
fi
codesign --force --deep --sign - "$APP_DST" >/dev/null 2>&1

codesign --verify --deep --strict "$APP_SRC"
codesign --verify --deep --strict "$APP_DST"

echo "Updated:"
ls -lh "$BIN" "$APP_SRC/Contents/MacOS/wdx-git-gui" "$APP_DST/Contents/MacOS/wdx-git-gui"
shasum -a 256 "$BIN" "$APP_SRC/Contents/MacOS/wdx-git-gui" "$APP_DST/Contents/MacOS/wdx-git-gui"
