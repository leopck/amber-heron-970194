#!/usr/bin/env bash
# CPU and memory of AgentHub left alone for 60 seconds: once with its window open and untouched, once after the
# window was closed (the app then sits in the menu bar). Meant for a CI runner or a spare Mac: it opens a window and
# a menu-bar icon. Uses a local AgentHub (tests/e2e/mock/server.mjs) and a scratch data folder, never the Keychain.
#
#   client/packaging/macos/measure-idle.sh <AgentHub.app> [seconds]
#
# Needs Node 24 on PATH (or AGENTHUB_NODE) and a debug build of the client for the one-time sign-in
# (`cargo build -p agenthub`; its --sign-in flag exists only in debug builds).
set -euo pipefail

app="${1:?usage: measure-idle.sh <AgentHub.app> [seconds]}"
seconds="${2:-60}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
client_dir="$(cd "$here/../.." && pwd)"
repo_dir="$(cd "$client_dir/.." && pwd)"
node="${AGENTHUB_NODE:-node}"
debug_bin="${CARGO_TARGET_DIR:-$client_dir/target}/debug/agenthub"
work="$(mktemp -d)"
port=47831
password="idle-measure-password"
server_pid=""
app_pid=""

cleanup() {
  [[ -n "$app_pid" ]] && kill "$app_pid" 2>/dev/null || true
  [[ -n "$server_pid" ]] && kill "$server_pid" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

start_server() {
  mkdir -p "$work/server"
  (cd "$repo_dir/server" && DATA_DIR="$work/server" PORT="$port" WEB_DIR="$repo_dir/web/dist" SESSION_SECRET=idle-measure \
    ADMIN_USERNAME=admin ADMIN_PASSWORD="$password" CLAUDE_ACCOUNTS= CODEX_ACCOUNTS= DEEPINFRA_ACCOUNTS= GEMINI_ACCOUNTS= \
    "$node" "$repo_dir/tests/e2e/mock/server.mjs" >"$work/server.log" 2>&1) &
  server_pid=$!
  for _ in $(seq 100); do
    curl -sf "http://127.0.0.1:$port/api/health" >/dev/null && return
    sleep 0.1
  done
  echo "the server did not start:" >&2
  cat "$work/server.log" >&2
  exit 1
}

# One sign-in with the debug build saves the login in the data folder; the app under test restores it.
sign_in_once() {
  # The seeded password is a temporary one: change it to a permanent one through the API first.
  local cookie
  cookie="$(curl -si -H 'content-type: application/json' -d "{\"username\":\"admin\",\"password\":\"$password\"}" \
    "http://127.0.0.1:$port/api/auth/login" | sed -n 's/^[Ss]et-[Cc]ookie: \([^;]*\).*/\1/p')"
  curl -sf -X PATCH -H 'content-type: application/json' -H "cookie: $cookie" \
    -d "{\"newPassword\":\"$password-2\"}" "http://127.0.0.1:$port/api/me" >/dev/null
  AGENTHUB_PASSWORD="$password-2" "$debug_bin" --data-dir "$work/data" --sign-in "http://127.0.0.1:$port" admin &
  local pid=$!
  sleep 8
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}

# Prints the average CPU % and the largest physical footprint of `pid` over `seconds`.
sample() {
  local pid=$1 label=$2 cpu_sum=0 samples=0 peak_kib=0
  for _ in $(seq "$seconds"); do
    sleep 1
    read -r cpu rss < <(ps -o %cpu=,rss= -p "$pid")
    cpu_sum=$(echo "$cpu_sum + $cpu" | bc)
    samples=$((samples + 1))
    if ((rss > peak_kib)); then peak_kib=$rss; fi
  done
  local footprint
  footprint="$(footprint -p "$pid" 2>/dev/null | sed -n 's/.*phys_footprint: *\(.*\)$/\1/p' | head -n 1)"
  printf '%-28s CPU avg %5.2f %%   resident peak %6.1f MiB   footprint at end %s\n' "$label" \
    "$(echo "$cpu_sum / $samples" | bc -l)" "$(echo "$peak_kib / 1024" | bc -l)" "${footprint:-n/a}"
}

measure() {
  local label=$1
  shift
  "$app/Contents/MacOS/AgentHub" --data-dir "$work/data" "$@" >"$work/app.log" 2>&1 &
  app_pid=$!
  sleep 15
  sample "$app_pid" "$label"
  kill "$app_pid"
  wait "$app_pid" 2>/dev/null || true
  app_pid=""
}

start_server
sign_in_once
measure "window open, untouched"
measure "window closed (menu bar)" --close-windows-after 5
