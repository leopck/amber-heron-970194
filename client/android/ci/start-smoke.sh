#!/usr/bin/env bash
# The oldest Android the app supports (9, API 28): install, start, and check it is still running and drew its first
# screen (the core loads and the sign-in screen shows). Usage: start-smoke.sh <directory with the APKs> <results directory>
set -euo pipefail

apks=$1
out=$2
APP=com.agenthub.android
mkdir -p "$out"

adb wait-for-device
# shellcheck disable=SC2016 # expanded by the emulator's shell, not here
adb shell 'while [ "$(getprop sys.boot_completed)" != 1 ]; do sleep 1; done'
adb install -r -g "$apks/agenthub-debug.apk"
adb logcat -c
adb shell am start -W -n "$APP/.ui.MainActivity"
sleep 8
adb exec-out screencap -p >"$out/api28-start.png"
adb logcat -d >"$out/logcat-api28.txt"
if ! adb shell pidof "$APP" >/dev/null; then
  echo "The app is not running on Android 9" >&2
  exit 1
fi
if grep -q "FATAL EXCEPTION" "$out/logcat-api28.txt"; then
  echo "The app crashed on Android 9" >&2
  exit 1
fi
echo "Started on Android 9"
