#!/bin/sh
# Runs AgentHubKit's tests on this Mac. With only the Command Line Tools installed, swift-testing lives outside the
# default search paths, so they are added here; with Xcode (DEVELOPER_DIR) nothing extra is needed.
set -eu
cd "$(dirname "$0")/../AgentHubKit"
developer=$(xcode-select -p)
case "${DEVELOPER_DIR:-$developer}" in
*CommandLineTools*)
  lib=/Library/Developer/CommandLineTools/Library/Developer
  exec swift test "$@" -Xswiftc -F -Xswiftc "$lib/Frameworks" \
    -Xlinker -F -Xlinker "$lib/Frameworks" -Xlinker -rpath -Xlinker "$lib/Frameworks" -Xlinker -rpath -Xlinker "$lib/usr/lib"
  ;;
*)
  exec swift test "$@"
  ;;
esac
