#!/usr/bin/env bash
# Runs on the emulator that .github/workflows/android.yml starts: the end-to-end tests against the AgentHub stand-in
# (client/ci/standin, reached from the emulator at 10.0.2.2), with screenshots, then the scroll benchmark.
# Usage: emulator-tests.sh <directory with the APKs> <results directory>
set -euo pipefail

apks=$1
out=$2
APP=com.agenthub.android
SERVER=http://10.0.2.2:8787
ACCOUNT=(-e username person -e password standin-password)
# The stand-in behind a Cloudflare-like browser check (test o). The core sends the app key over plain http only to a
# loopback address, so the emulator reaches it on its own 127.0.0.1 through `adb reverse`.
KEYED=(-e keyedServer http://127.0.0.1:8789 -e appKey standin-app-key)
mkdir -p "$out"

# `am instrument` exits 0 even when tests fail; its report ends in "OK (n tests)" only when all passed.
instrument() {
  local name=$1
  shift
  adb shell am instrument -w -r "$@" | tee "$out/$name.txt"
  grep -q '^OK (' "$out/$name.txt"
}

# Whatever happens, the last log goes with the results.
trap 'adb logcat -d >"$out/logcat-last.txt" 2>/dev/null || true' EXIT

# Answers when the package and activity services and shared storage all work.
system_answers() {
  adb shell pm path android >/dev/null 2>&1 &&
    adb shell cmd activity get-current-user >/dev/null 2>&1 &&
    adb shell ls /sdcard/Android >/dev/null 2>&1
}

# Android's services settle only some time after sys.boot_completed: on new images they restart right after boot
# ("Failure calling service package: Broken pipe", "/sdcard: Transport endpoint is not connected"). Waits until
# everything has answered three times in a row, 2 s apart (at most 3 minutes).
wait_for_system() {
  local stable=0
  for _ in $(seq 90); do
    adb wait-for-device
    if system_answers; then stable=$((stable + 1)); else stable=0; fi
    [[ $stable -ge 3 ]] && return 0
    sleep 2
  done
  echo "Android's services did not settle within 3 minutes" >&2
  return 1
}

install() {
  for attempt in 1 2 3; do
    wait_for_system
    if adb install -r "$@"; then
      return 0
    fi
    echo "Install attempt $attempt of $* failed" >&2
    sleep 5
  done
  adb logcat -d >"$out/logcat-install.txt" || true
  return 1
}

adb wait-for-device
# shellcheck disable=SC2016 # expanded by the emulator's shell, not here
adb shell 'while [ "$(getprop sys.boot_completed)" != 1 ]; do sleep 1; done'
wait_for_system
status=0

# A notification's banner would lie over the app's toolbar when the next test starts and take its taps.
adb shell settings put global heads_up_notifications_enabled 0
adb reverse tcp:8789 tcp:8789
install -g "$apks/agenthub-debug.apk"
install "$apks/agenthub-e2e.apk"
E2E_RUNNER="$APP.test/androidx.test.runner.AndroidJUnitRunner"
shots="/sdcard/Android/data/$APP/files/screenshots"

# The end-to-end tests in their order (EndToEndTest's names sort in it), listed without running them.
e2e_tests() {
  adb shell am instrument -w -r -e log true -e server "$SERVER" "$E2E_RUNNER" | tr -d '\r' |
    awk -F= '/^INSTRUMENTATION_STATUS: class=/ { class = $2 } /^INSTRUMENTATION_STATUS: test=/ { print class "#" $2 }' | uniq
}

# Copies the screenshots taken so far, so a crash later in the run still leaves them.
pull_screenshots() {
  local dest=$1
  mkdir -p "$dest"
  for name in $(adb shell ls "$shots" 2>/dev/null | tr -d '\r'); do
    [[ -f "$dest/$name" ]] || adb pull "$shots/$name" "$dest/$name" >/dev/null
  done
}

# The whole run once in the light theme and once in the dark one, each test on its own so that its screenshots are
# collected as soon as it ends.
mapfile -t tests < <(e2e_tests)
[[ ${#tests[@]} -gt 0 ]] || { echo "No end-to-end tests found" >&2; exit 1; }
for theme in light dark; do
  night=no
  [[ $theme == dark ]] && night=yes
  wait_for_system
  adb shell cmd uimode night "$night"
  adb shell rm -rf "$shots"
  adb logcat -c
  for test in "${tests[@]}"; do
    # A test that failed with the notification shade open would leave it over every later one.
    adb shell cmd statusbar collapse
    instrument "e2e-$theme-${test#*#}" -e class "$test" -e server "$SERVER" "${ACCOUNT[@]}" "${KEYED[@]}" "$E2E_RUNNER" || status=1
    pull_screenshots "$out/screenshots-$theme" || status=1
  done
  adb logcat -d >"$out/logcat-e2e-$theme.txt"
done
adb shell cmd uimode night no
adb uninstall "$APP.test"
adb uninstall "$APP"

adb shell cmd statusbar collapse
install -g "$apks/agenthub-benchmark.apk"
install "$apks/scroll-benchmark.apk"
# An emulator's frame times say little about a phone; the run shows the benchmark works and catches big regressions.
instrument benchmark -e androidx.benchmark.suppressErrors EMULATOR -e server "$SERVER" "${ACCOUNT[@]}" \
  "$APP.macrobenchmark/androidx.test.runner.AndroidJUnitRunner" || status=1
adb pull "/sdcard/Android/media/$APP.macrobenchmark" "$out/benchmark" || status=1

exit "$status"
