#!/bin/bash
# Builds the app for the simulator once, then runs the UI tests (UITests/ScreenshotTests.swift) on the newest iPhone
# and iPad simulators against an AgentHub at $AGENTHUB_SERVER (default: the stand-in on port 8787), and exports the
# screenshots. Works on GitHub's Macs and on any Mac with Xcode; nothing is signed with a certificate (simulator
# builds are signed "to run locally").
#
# Usage: client/ios/ci/simulator-tests.sh <output directory>
# Needs: Core/AgentHubCore.xcframework and Core/Swift (scripts/build-core.sh simulator), jq, a running AgentHub.
set -euo pipefail

out=$(mkdir -p "$1" && cd "$1" && pwd)
ios=$(cd "$(dirname "$0")/.." && pwd)
server=${AGENTHUB_SERVER:-http://127.0.0.1:8787}
username=${AGENTHUB_USERNAME:-person}
password=${AGENTHUB_PASSWORD:-standin-password}
# A second AgentHub that plays Cloudflare's browser check (the stand-in with STANDIN_APP_KEY): the app-key test runs
# only when it is there and actually stops requests without the key.
keyed_server=${AGENTHUB_KEYED_SERVER:-http://127.0.0.1:8788}
app_key=${AGENTHUB_APP_KEY:-standin-app-key}
if [ "$(curl -s -o /dev/null -w '%{http_code}' "$keyed_server/api/meta")" != 403 ]; then
  echo "No key-guarded AgentHub at $keyed_server: the app-key test is skipped"
  keyed_server= app_key=
fi
derived="$out/DerivedData"
unsigned=(CODE_SIGN_STYLE=Manual CODE_SIGN_IDENTITY=- DEVELOPMENT_TEAM= PROVISIONING_PROFILE_SPECIFIER=)

# The udid of the first available simulator whose name starts with $1, on the newest iOS runtime that has one.
newest_simulator() {
  xcrun simctl list devices available --json | jq -r --arg kind "$1" '
    .devices | to_entries
    | map(select(.key | test("SimRuntime\\.iOS-")))
    | sort_by(.key | capture("iOS-(?<v>[0-9-]+)").v | split("-") | map(tonumber))
    | map(.value | map(select(.name | startswith($kind)))) | map(select(length > 0))
    | last | first | .udid // empty'
}

xcodebuild -version
# The full log goes to the results; the console shows the compiler's errors and warnings and the outcome.
if ! xcodebuild build-for-testing -project "$ios/AgentHub.xcodeproj" -scheme AgentHub \
  -destination "generic/platform=iOS Simulator" -derivedDataPath "$derived" "${unsigned[@]}" > "$out/build.log" 2>&1; then
  grep -E "(error|warning): |^\*\* " "$out/build.log" | sort -u
  exit 1
fi
grep -E "warning: |^\*\* " "$out/build.log" | sort -u

app="$derived/Build/Products/Debug-iphonesimulator/AgentHub.app"
bundle_id=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Info.plist")

# Runs a command and kills it after $1 seconds (macOS has no `timeout`).
within() {
  local seconds=$1
  shift
  perl -e 'alarm shift; exec @ARGV' "$seconds" "$@"
}

# Runs one step of the check below within $2 seconds and says how long it took.
check_step() {
  local label=$1 seconds=$2 started=$SECONDS
  shift 2
  within "$seconds" "$@" || { echo "Simulator check: $label did not finish within $seconds s"; return 1; }
  echo "Simulator check: $label took $((SECONDS - started)) s"
}

# Boots the simulator, waits until the boot has finished (`simctl boot` alone returns at once, and tests then ran on a
# half-booted simulator), installs the app and starts it twice with simctl. On CI the first start after installing
# can take longer than 60 s, which is also XCUITest's own launch limit and once failed a first test; the second start
# must then fit within that limit, as every launch in the tests has to. Fails only when the simulator cannot do this:
# simctl merely starts the process, so a fault in the app itself does not count against the simulator.
simulator_is_usable() {
  check_step boot 600 xcrun simctl bootstatus "$1" -b &&
    check_step install 300 xcrun simctl install "$1" "$app" &&
    check_step "first start of the app" 180 xcrun simctl launch --terminate-running-process "$1" "$bundle_id" &&
    check_step "second start of the app" 60 xcrun simctl launch --terminate-running-process "$1" "$bundle_id" &&
    check_step "ending the app" 60 xcrun simctl terminate "$1" "$bundle_id"
}

# Erases the simulator and boots it again. Loud: whatever is repeated afterwards must stay visible.
reset_simulator() {
  echo "::warning::$1 simulator: $2; erasing it and repeating once"
  within 120 xcrun simctl shutdown "$3" || true
  within 300 xcrun simctl erase "$3"
}

# One run of the UI tests in one appearance. Every test has a time allowance (the scrolling test needs about two
# minutes, the tap statistics up to ten), so a hung launch fails its test instead of holding the Mac until the job's
# limit. The output also goes to $4 for the launch check below.
run_tests() {
  local udid=$1 appearance=$2 result=$3 log=$4
  rm -rf "$result"
  xcrun simctl ui "$udid" appearance "$appearance"
  TEST_RUNNER_AGENTHUB_SERVER=$server TEST_RUNNER_AGENTHUB_USERNAME=$username TEST_RUNNER_AGENTHUB_PASSWORD=$password \
    TEST_RUNNER_AGENTHUB_APPEARANCE=$appearance \
    TEST_RUNNER_AGENTHUB_KEYED_SERVER=$keyed_server TEST_RUNNER_AGENTHUB_APP_KEY=$app_key \
    xcodebuild test-without-building -project "$ios/AgentHub.xcodeproj" -scheme AgentHub \
    -destination "id=$udid" -derivedDataPath "$derived" -resultBundlePath "$result" "${unsigned[@]}" \
    -test-timeouts-enabled YES -default-test-execution-time-allowance 300 -maximum-test-execution-time-allowance 600 \
    2>&1 | tee "$log"
}

# Runs one configuration. When XCUITest could not launch the app and simctl cannot start it either, the simulator is
# broken rather than the app: it is erased and the configuration runs once more. Any other failure stands.
test_configuration() {
  local kind=$1 udid=$2 appearance=$3
  local result="$out/$kind-$appearance.xcresult" log="$out/$kind-$appearance.log"
  run_tests "$udid" "$appearance" "$result" "$log" && return 0
  grep -q "Failed to launch" "$log" || return 1
  simulator_is_usable "$udid" && return 1
  reset_simulator "$kind" "the $appearance tests could not launch the app, and simctl cannot start it either" "$udid"
  simulator_is_usable "$udid" || return 1
  run_tests "$udid" "$appearance" "$result" "$log"
}

export_results() {
  local kind=$1 appearance=$2
  local result="$out/$kind-$appearance.xcresult" pictures="$out/screenshots/$kind-$appearance"
  mkdir -p "$pictures"
  xcrun xcresulttool export attachments --path "$result" --output-path "$pictures" &&
    # Frame times of the scrolling test (simulator numbers).
    xcrun xcresulttool get test-results metrics --path "$result" > "$pictures/scrolling-metrics.json"
}

status=0
for kind in iPhone iPad; do
  udid=$(newest_simulator "$kind")
  if [ -z "$udid" ]; then echo "No $kind simulator available" >&2; status=1; continue; fi
  echo "== $kind: $(xcrun simctl list devices | grep "$udid" | sed 's/^ *//')"
  # One simulator at a time: two booted ones share the runner's memory.
  xcrun simctl shutdown all || true
  if ! simulator_is_usable "$udid"; then
    reset_simulator "$kind" "it cannot start the app before any test" "$udid"
    simulator_is_usable "$udid" || { echo "::error::The $kind simulator stays unusable"; status=1; continue; }
  fi
  for appearance in light dark; do
    test_configuration "$kind" "$udid" "$appearance" || status=1
    export_results "$kind" "$appearance" || status=1
  done
  xcrun simctl shutdown "$udid" || true
done
rm -rf "$derived"
exit $status
