#!/usr/bin/env bash
# Runs the desktop app's live test (`agenthub --shell-live-test`, crates/desktop/src/shell/live_test) on a CI runner,
# twice: against the stand-in server (client/ci/standin) as it is, and with the stand-in playing Cloudflare's browser
# check (STANDIN_APP_KEY). On the Mac the debug build runs as AgentHub.app, so the system sees the bundle it will see.
# Afterwards no AgentHub process may be left: the test ends through the app's own Quit.
#
# Only for disposable machines (it refuses otherwise): it shows windows, posts system notifications, changes login
# items, answers the Mac's notification permission question through Accessibility and removes the app's data folder.
#
#   AGENTHUB_DEVICE_LIVE_TESTS=disposable-runner client/ci/shell-live-test.sh
set -euo pipefail

[ "${AGENTHUB_DEVICE_LIVE_TESTS:-}" = disposable-runner ] || { echo "refusing to run outside a disposable machine" >&2; exit 2; }
client_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$client_dir"
work="${RUNNER_TEMP:-$(mktemp -d)}"
export AGENTHUB_LIVE_PICTURES="${AGENTHUB_LIVE_PICTURES:-$work/pictures/shell}"
export STANDIN_PORT=47810
standin_url="http://127.0.0.1:$STANDIN_PORT"
export AGENTHUB_LIVE_SERVER="$standin_url/"
app_key="live-test-app-key-$RANDOM$RANDOM$RANDOM"
standin_pid=""
clicker_pid=""

cleanup() {
  [ -z "$standin_pid" ] || kill "$standin_pid" 2>/dev/null || true
  [ -z "$clicker_pid" ] || kill "$clicker_pid" 2>/dev/null || true
}
trap cleanup EXIT

cargo build -p agenthub
case "$(uname -s)" in
  Darwin)
    AGENTHUB_APP_BINARY=target/debug/agenthub packaging/macos/build-app.sh "$work/live-app" >/dev/null
    app="$work/live-app/AgentHub.app/Contents/MacOS/AgentHub"
    data_dir="$HOME/Library/Application Support/AgentHub"
    process=AgentHub
    ;;
  *)
    app=target/debug/agenthub.exe
    data_dir="$APPDATA/AgentHub"
    process=agenthub.exe
    ;;
esac

start_standin() {
  node ci/standin/server.mjs >"$work/standin-$1.log" 2>&1 &
  standin_pid=$!
  for _ in $(seq 100); do
    # 200, or 403 with the browser check on (every request without the key gets it): the stand-in is up.
    case "$(curl -s -o /dev/null -w '%{http_code}' "$standin_url/api/health")" in 200 | 403) return ;; esac
    sleep 0.1
  done
  echo "the stand-in did not start:" >&2
  cat "$work/standin-$1.log" >&2
  exit 1
}

stop_standin() {
  kill "$standin_pid" 2>/dev/null || true
  wait "$standin_pid" 2>/dev/null || true
  standin_pid=""
}

# The Mac asks the person before an app may show notifications; on the runner this clicks Allow (Accessibility).
start_permission_clicker() {
  [ "$(uname -s)" = Darwin ] || return 0
  (
    for _ in $(seq 240); do
      osascript >/dev/null 2>&1 <<'SCRIPT' || true
tell application "System Events"
  repeat with processName in {"NotificationCenter", "UserNotificationCenter"}
    if exists process processName then
      tell process processName
        repeat with theWindow in windows
          repeat with candidate in (entire contents of theWindow)
            try
              if (class of candidate is button) and (name of candidate is in {"Allow", "Allow Notifications"}) then click candidate
            end try
          end repeat
        end repeat
      end tell
    end if
  end repeat
end tell
SCRIPT
      sleep 1
    done
  ) &
  clicker_pid=$!
}

no_process_left() {
  sleep 2
  case "$(uname -s)" in
    Darwin) ! pgrep -x "$process" >/dev/null ;;
    *) ! tasklist //FI "IMAGENAME eq $process" | grep -qi "$process" ;;
  esac
}

run_variant() {
  local variant=$1 status=0
  rm -rf "$data_dir"
  "$app" --shell-live-test $variant || status=$?
  if [ "$status" -ne 0 ]; then
    echo "the live test ($variant) failed with status $status" >&2
    return 1
  fi
  if ! no_process_left; then
    echo "an AgentHub process is left after Quit ($variant)" >&2
    return 1
  fi
  echo "PASS Quit ends the app ($variant)"
  [ -z "${GITHUB_STEP_SUMMARY:-}" ] || echo "- PASS Quit ends the app, no process left ($variant)" >>"$GITHUB_STEP_SUMMARY"
}

failed=0
start_permission_clicker
start_standin plain
run_variant "" || failed=1
stop_standin

STANDIN_APP_KEY="$app_key" start_standin app-key
STANDIN_APP_KEY="$app_key" run_variant app-key || failed=1
stop_standin

exit "$failed"
