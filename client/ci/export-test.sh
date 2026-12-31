#!/usr/bin/env bash
# Tests client/ci/export.sh on throwaway repositories in a temporary folder, never on the real tree: a clean one must
# pass, and for each rule one planted example must be refused with the export directory left empty. The planted
# examples are put together at run time, so this file itself passes the export.
#
#   client/ci/export-test.sh
set -euo pipefail
export LC_ALL=C

script="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/export.sh"
root=$(mktemp -d)
trap 'chmod -R u+rwX "$root"; rm -rf "$root"' EXIT
denylist="$root/denylist.txt"
printf 'qwertzuiop\n' >"$denylist"
failures=0

# A repository with the shape the export expects and nothing private in it.
make_repo() {
  local repo=$1
  mkdir -p "$repo/client/ci" "$repo/client/src" "$repo/client/android/gradle/wrapper" "$repo/.github/workflows" "$repo/server"
  cp "$script" "$repo/client/ci/export.sh"
  printf 'name: client\n' >"$repo/.github/workflows/client.yml"
  printf '# Client\nPlain text, an emulator host 10.0.2.2, a made-up server 192.168.77.20.\n' >"$repo/client/README.md"
  printf 'fn retries_the_attempt_for_the_first_server() {}\nfn sends_dm_when_the_connection_comes_back_after_a_long_pause_here() {}\n' \
    >"$repo/client/src/names.rs"
  printf 'PK\003\004\000\000binary\000' >"$repo/client/android/gradle/wrapper/gradle-wrapper.jar"
  printf 'const lan = "%s.%s";\n' 192.168.40 3 >"$repo/server/config.js"
  git -C "$repo" init -q
  git -C "$repo" config user.name "Zyxwv Qutsr"
  git -C "$repo" config user.email "zyxwv@example.invalid"
}

# Runs the export of `repo`; prints its messages, returns its status.
export_of() {
  local repo=$1 dest=$2
  AGENTHUB_EXPORT_DENYLIST="$denylist" bash "$repo/client/ci/export.sh" "$dest" 2>&1
}

check() {
  local name=$1 expected=$2 plant=$3
  local repo="$root/$name/repo" dest="$root/$name/dest" output status=0
  mkdir -p "$dest"
  make_repo "$repo"
  "$plant" "$repo"
  output=$(export_of "$repo" "$dest") || status=$?
  if [ "$expected" = pass ]; then
    if [ "$status" -ne 0 ] || [ -z "$(ls -A "$dest")" ]; then
      echo "FAIL $name: expected to pass, got status $status:"
      echo "$output" | sed 's/^/  /'
      failures=$((failures + 1))
      return
    fi
  else
    if [ "$status" -eq 0 ] || [ -n "$(ls -A "$dest")" ] || ! grep -qF -- "$expected" <<<"$output"; then
      echo "FAIL $name: expected a refusal with \"$expected\" and an empty directory; status $status, output:"
      echo "$output" | sed 's/^/  /'
      failures=$((failures + 1))
      return
    fi
  fi
  echo "ok   $name"
}

nothing() { :; }
binary_with_private_word() { printf 'PK\000\000 qwertzuiop \000' >"$1/client/src/blob.dat"; }
invalid_byte_with_private_word() { printf 'one bad byte \377 then qwertzuiop\n' >"$1/client/src/notes.txt"; }
home_network_named_in_a_binary() {
  printf 'x\000 %s.%s \000' 192.168.77 9 >"$1/server/dump.bin"
  printf 'example 192.168.77.1\n' >"$1/client/src/example.txt"
}
private_address_behind_an_example() { printf 'hosts %s,%s.%s\n' 10.0.2.2 10.9.8 7 >"$1/client/src/hosts.txt"; }
unlisted_private_address() { printf 'server = "http://%s.%s:3000"\n' 10.9.8 7 >"$1/client/src/config.rs"; }
listed_address_in_this_computers_network() {
  local own network
  own=$( (ifconfig 2>/dev/null || ip -4 addr show) | tr -c '0-9.\n' ' ' | tr ' ' '\n' |
    awk -F. 'NF == 4 && !found && ($1 == 10 || ($1 == 192 && $2 == 168) || ($1 == 172 && $2 >= 16 && $2 <= 31) || ($1 == 100 && $2 >= 64 && $2 <= 127)) { found = $0 } END { print found }')
  [ -n "$own" ] || { echo "this computer has no private address; using a made-up network instead" >&2; own=10.255.255.$((1)); }
  network=${own%.*}
  # The planted copy lists an address of this computer's network as an example; it must still be refused.
  sed -i.bak "s/^  10\.0\.2\.2 /  $network.250 10.0.2.2 /" "$1/client/ci/export.sh" && rm "$1/client/ci/export.sh.bak"
  printf 'host %s.250\n' "$network" >"$1/client/src/near.txt"
}
unlisted_picture() { printf '\211PNG\r\n\032\n\000\000\000\rIHDR' >"$1/client/src/screenshot.png"; }
login_cookie() {
  printf 'Cookie: %s=%s.%s\n' ah_session 6f1c2d3e-0000-4000-8000-123456789abc.1798685939000.abcd "$(printf '%064d' 7)" >"$1/client/src/c.txt"
}
project_token() { printf 'AGENTHUB_TOKEN=pt_proj01.%s\n' "$(printf '%040d' 1 | tr 0 a)" >"$1/client/src/t.env.txt"; }
personal_token() { printf '%s_%s_%s\n' ahp 0123456789abcdef AbCdEfGhIjKlMnOpQrStUvWxYz012345 >"$1/client/src/p.txt"; }
device_token() { printf 'token: %s_%s\n' dm Q2Fyb2xpbmUtaXMtYS1yYW5kb20tYmFzZTY0LXN0cmluZw0 >"$1/client/src/d.txt"; }
unreadable_file() { printf 'secret?\n' >"$1/client/src/locked.txt"; chmod 000 "$1/client/src/locked.txt"; }

check clean-tree pass nothing
check binary-file-searched "private word" binary_with_private_word
check invalid-utf8-searched "private word" invalid_byte_with_private_word
check home-network-from-binary "home network" home_network_named_in_a_binary
check private-address "not a listed example" unlisted_private_address
check address-behind-an-example "not a listed example" private_address_behind_an_example
check this-computers-network "this computer's network" listed_address_in_this_computers_network
check unlisted-binary "not UTF-8 text and not on the list of binary files" unlisted_picture
check login-cookie "AgentHub login cookie" login_cookie
check project-token "AgentHub project token" project_token
check personal-token "AgentHub personal token" personal_token
check device-token "AgentHub device token" device_token
check unreadable-file "the export directory was emptied again" unreadable_file

[ "$failures" -eq 0 ] || { echo "$failures case(s) failed"; exit 1; }
echo "all export checks behave"
