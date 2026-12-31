#!/bin/sh
# Builds the Rust core (client/crates/core, feature `bindings`) for the iPhone app:
#   Core/AgentHubCore.xcframework   static library for devices and the simulator, with its C header and module map
#   Core/Swift/agenthub_core.swift  the Swift API UniFFI generates from the library
# Run it before building the app and whenever the core changed.
#
# Usage: scripts/build-core.sh [all|simulator|device]   (default: all)
# Needs Xcode (xcodebuild -create-xcframework) and the Rust targets aarch64-apple-ios and aarch64-apple-ios-sim.
set -eu

slices=${1:-all}
ios=$(cd "$(dirname "$0")/.." && pwd)
client=$(cd "$ios/.." && pwd)
target_dir=${CARGO_TARGET_DIR:-$HOME/.cache/agenthub-client/target-ios}
tools=${AGENTHUB_TOOLS:-$HOME/.cache/agenthub-client/tools}
profile=${CORE_PROFILE:-release}
crate=agenthub_core
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

case "$slices" in
all) triples="aarch64-apple-ios aarch64-apple-ios-sim" ;;
simulator) triples="aarch64-apple-ios-sim" ;;
device) triples="aarch64-apple-ios" ;;
*) echo "usage: $0 [all|simulator|device]" >&2; exit 2 ;;
esac

# The generator must be the same UniFFI version as the core's dependency.
uniffi_version=$(cargo metadata --manifest-path "$client/Cargo.toml" --format-version 1 --locked |
  jq -r '.packages[] | select(.name == "uniffi") | .version')
bindgen="$tools/bin/uniffi-bindgen-swift"
if [ ! -x "$bindgen" ] || [ "$("$bindgen" --version | awk '{print $2}')" != "$uniffi_version" ]; then
  cargo install --locked --root "$tools" uniffi --version "=$uniffi_version" --features cli --bin uniffi-bindgen-swift
fi

for triple in $triples; do
  IPHONEOS_DEPLOYMENT_TARGET=17.0 cargo build --manifest-path "$client/Cargo.toml" --locked -p agenthub-core \
    --features bindings --lib --profile "$profile" --target "$triple" --target-dir "$target_dir"
done

first_triple=${triples%% *}
library_dir() { echo "$target_dir/$1/$([ "$profile" = dev ] && echo debug || echo "$profile")"; }

mkdir -p "$work/headers" "$ios/Core/Swift"
"$bindgen" --swift-sources --headers --modulemap --module-name AgentHubCoreFFI --modulemap-filename module.modulemap \
  "$(library_dir "$first_triple")/lib$crate.a" "$work/generated"
mv "$work/generated"/*.h "$work/generated/module.modulemap" "$work/headers/"
rm -f "$ios/Core/Swift"/*.swift
mv "$work/generated"/*.swift "$ios/Core/Swift/"

set --
for triple in $triples; do
  set -- "$@" -library "$(library_dir "$triple")/lib$crate.a" -headers "$work/headers"
done
rm -rf "$ios/Core/AgentHubCore.xcframework"
xcodebuild -create-xcframework "$@" -output "$ios/Core/AgentHubCore.xcframework"
echo "Built $ios/Core/AgentHubCore.xcframework ($triples) and $(ls "$ios/Core/Swift"/*.swift | wc -l | tr -d ' ') Swift file(s)."
