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

install -g "$apks/agenthub-debug.apk"
install "$apks/agenthub-e2e.apk"
# On this throwaway emulator the test turns AgentHub control on directly; on a phone the person does it in Settings.
adb shell settings put secure enabled_accessibility_services "$APP/$APP.device.ControlService"
adb shell settings put secure accessibility_enabled 1
# The whole run once in the light theme and once in the dark one, each with its own screenshots.
shots="/sdcard/Android/data/$APP/files/screenshots"
for theme in light dark; do
  night=no
  [[ $theme == dark ]] && night=yes
  wait_for_system
  adb shell cmd uimode night "$night"
  adb shell rm -rf "$shots"
  adb logcat -c
  instrument "e2e-$theme" -e server "$SERVER" "${ACCOUNT[@]}" "$APP.test/androidx.test.runner.AndroidJUnitRunner" || status=1
  adb pull "$shots" "$out/screenshots-$theme" || status=1
  adb logcat -d >"$out/logcat-e2e-$theme.txt"
done
adb shell cmd uimode night no
adb uninstall "$APP.test"
adb uninstall "$APP"

install -g "$apks/agenthub-benchmark.apk"
install "$apks/scroll-benchmark.apk"
# An emulator's frame times say little about a phone; the run shows the benchmark works and catches big regressions.
instrument benchmark -e androidx.benchmark.suppressErrors EMULATOR -e server "$SERVER" "${ACCOUNT[@]}" \
  "$APP.macrobenchmark/androidx.test.runner.AndroidJUnitRunner" || status=1
adb pull "/sdcard/Android/media/$APP.macrobenchmark" "$out/benchmark" || status=1

exit "$status"
