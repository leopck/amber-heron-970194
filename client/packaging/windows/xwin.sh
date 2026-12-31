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
# ~/.cache/agenthub-client/gpui-d3d11-shaders, or point GPUI_SHADERS_DIR at them.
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
if [[ -z "${GPUI_SHADERS_DIR:-}" && -d "$cache/gpui-d3d11-shaders" ]]; then
  export GPUI_SHADERS_DIR="$cache/gpui-d3d11-shaders"
fi

command="$1"
shift
exec cargo xwin "$command" --target x86_64-pc-windows-msvc "$@"
