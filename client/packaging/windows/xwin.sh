#!/usr/bin/env bash
# Runs a cargo command for Windows (x86_64-pc-windows-msvc) from a Mac or Linux machine with cargo-xwin, which fetches
# Microsoft's CRT and Windows SDK libraries once into a cache. Everything lives under ~/.cache/agenthub-client; nothing
# is installed system-wide.
#
#   client/packaging/windows/xwin.sh check -p agenthub-device
#   client/packaging/windows/xwin.sh clippy --workspace -- -D warnings
#   client/packaging/windows/xwin.sh build --release -p agenthub
#
# gpui compiles its Direct3D shaders with fxc.exe, which exists only on Windows. Debug builds from here get empty
# placeholder shaders: fine for check, clippy and linking, but such an exe cannot draw. A release build needs the
# compiled shaders: download the `gpui-d3d11-shaders` artifact of a CI run (.github/workflows/client.yml) into
# ~/.cache/agenthub-client/gpui-d3d11-shaders, or point GPUI_SHADERS_DIR at them. Those files come from a public
# repository, so they are used only when every one matches gpui-d3d11-shaders.sha256 in this folder (the CI job prints
# the hashes it compiled; update the list from a run you trust when gpui changes).
set -euo pipefail

cache="${AGENTHUB_CLIENT_CACHE:-$HOME/.cache/agenthub-client}"
tools="$cache/tools"
client_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$client_dir"

if [[ ! -x "$tools/bin/cargo-xwin" ]]; then
  cargo install --locked cargo-xwin --root "$tools"
fi

# C dependencies (ring, SQLite) are archived with llvm-ar, which Apple's command line tools do not include; the
# toolchain's llvm-tools component does.
sysroot="$(rustc --print sysroot)"
host="$(rustc -vV | sed -n 's/^host: //p')"
llvm_bin="$sysroot/lib/rustlib/$host/bin"
if [[ ! -x "$llvm_bin/llvm-ar" ]]; then
  rustup component add llvm-tools
fi

export PATH="$tools/bin:$llvm_bin:$PATH"
# Windows resources (gpui's manifest, the app's icon) without rc.exe or llvm-rc; see rc.py.
export RC_x86_64_pc_windows_msvc="$client_dir/packaging/windows/rc.py"
export XWIN_CACHE_DIR="$cache/xwin"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$cache/target-windows}"
# Windows builds from here are for checking; keep their folder small.
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-line-tables-only}"
if [[ -z "${GPUI_SHADERS_DIR:-}" && -d "$cache/gpui-d3d11-shaders" ]]; then
  export GPUI_SHADERS_DIR="$cache/gpui-d3d11-shaders"
fi
if [[ -n "${GPUI_SHADERS_DIR:-}" ]]; then
  expected="$client_dir/packaging/windows/gpui-d3d11-shaders.sha256"
  [[ -s "$expected" ]] || { echo "xwin.sh: no $expected to check the shaders in $GPUI_SHADERS_DIR against" >&2; exit 1; }
  (cd "$GPUI_SHADERS_DIR" && shasum -a 256 -c "$expected" >/dev/null) || {
    echo "xwin.sh: the shaders in $GPUI_SHADERS_DIR do not match $expected; not using them" >&2
    exit 1
  }
fi

command="$1"
shift
exec cargo xwin "$command" --target x86_64-pc-windows-msvc "$@"
