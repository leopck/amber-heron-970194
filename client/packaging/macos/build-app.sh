#!/usr/bin/env bash
# Builds AgentHub.app for Apple silicon and a zip of it, the same bytes from the same sources and toolchain:
# file times come from the last commit (or SOURCE_DATE_EPOCH), build paths are left out of the binary, and the
# signature carries no time stamp.
#
#   client/packaging/macos/build-app.sh [output folder]      (default: client/target/macos)
#
# Build into a new folder while an earlier copy may be running: replacing an open app's files can make macOS end it.
#
# Signing: ad-hoc by default, which needs no account but changes with every build; see README.md in this folder for
# what that means for Screen Recording and Accessibility, and for using a real identity instead:
#   AGENTHUB_SIGN_IDENTITY="AgentHub Local Signing" client/packaging/macos/build-app.sh
# The bundle identifier defaults to org.agenthub.desktop; set AGENTHUB_BUNDLE_ID to use your own. Never change it
# for an installed app: macOS keeps its permissions per identifier.
#
# AGENTHUB_APP_BINARY=<path> packages that binary instead of building the release one, e.g. the debug build for the
# live test on a CI runner (client/ci/shell-live-test.sh); such an app is not reproducible.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
client_dir="$(cd "$here/../.." && pwd)"
repo_dir="$(cd "$client_dir/.." && pwd)"
out_dir="${1:-$client_dir/target/macos}"
mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"
bundle_id="${AGENTHUB_BUNDLE_ID:-org.agenthub.desktop}"
identity="${AGENTHUB_SIGN_IDENTITY:--}"
target=aarch64-apple-darwin
# The linker derives the binary's UUID from the paths of the object files, so identical bytes need the same build
# folder path on every machine; the default is one that does not depend on the user.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/agenthub-client-macos-release}"

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$client_dir/Cargo.toml" | head -n 1)"
epoch="${SOURCE_DATE_EPOCH:-$(git -C "$repo_dir" log -1 --format=%ct 2>/dev/null || echo 0)}"
stamp="$(/bin/date -u -r "$epoch" +%Y%m%d%H%M.%S)"

# The oldest macOS the app runs on (Info.plist says the same); without it, C code is built for the build machine's.
export MACOSX_DEPLOYMENT_TARGET=13.0
# Paths of this machine must not end up in the binary: they differ between machines and name the user.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$client_dir=/agenthub/client --remap-path-prefix=$HOME=/home"
binary="${AGENTHUB_APP_BINARY:-}"
if [[ -z "$binary" ]]; then
  (cd "$client_dir" && cargo build --locked --release --target "$target" -p agenthub)
  binary="$CARGO_TARGET_DIR/$target/release/agenthub"
fi

app="$out_dir/AgentHub.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/AgentHub"
sed -e "s/@VERSION@/$version/g" -e "s/@BUNDLE_ID@/$bundle_id/g" "$here/Info.plist.in" >"$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist" >/dev/null
printf 'APPL????' >"$app/Contents/PkgInfo"

# The app's icon (a copy of the website's web/public/icon-512.png, kept in this folder so the public client repository
# has it too) at every size the Finder and the Dock ask for.
iconset="$(mktemp -d)/AgentHub.iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$here/icon-512.png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  if [[ $double -le 512 ]]; then
    sips -z "$double" "$double" "$here/icon-512.png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
  fi
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/AgentHub.icns"
rm -rf "$(dirname "$iconset")"

# The hardened runtime in every build: the app holds Screen Recording and Accessibility, so no other code may be
# injected into it. It needs no exceptions (no JIT, no plug-ins, no Apple events), hence no entitlements file.
codesign --force --sign "$identity" --timestamp=none --options runtime --identifier "$bundle_id" "$app"
codesign --verify --strict "$app"
# File times are not part of the signature; set them last, after signing rewrote the binary.
find "$app" -exec /usr/bin/touch -h -t "$stamp" {} +

zip="$out_dir/AgentHub-$version-macos-arm64.zip"
rm -f "$zip"
(cd "$out_dir" && TZ=UTC ditto -c -k --norsrc --noextattr --keepParent AgentHub.app "$zip")
echo "$app"
echo "$zip"
shasum -a 256 "$app/Contents/MacOS/AgentHub" "$zip"
