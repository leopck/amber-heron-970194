#!/usr/bin/env bash
# Copies the native clients into an empty directory for the public CI repository: `client/` and the client
# workflows, nothing else and no git history. Everything there can be read by anyone, so the copy is checked for
# build output and scanned for private things; on any finding the directory is emptied again and the script fails.
#
# Usage: client/ci/export.sh <empty directory outside the repository>
#
# Private words (host names, the repository owner, …) come from a file outside the repository, so this script names
# none of them: $AGENTHUB_EXPORT_DENYLIST, by default ~/.cache/agenthub-client/export-denylist.txt, one
# case-insensitive word per line. The git author's name and e-mail, the login name, the computer's name and the owner
# in the `origin` address are added automatically. Private IPv4 addresses that the rest of the repository uses (the
# home network) are refused with their whole /24 network; tests use 192.0.2.x, example.invalid or other networks.
set -euo pipefail

WORKFLOWS=(.github/workflows/android.yml .github/workflows/client.yml .github/workflows/ios.yml)
DENYLIST=${AGENTHUB_EXPORT_DENYLIST:-$HOME/.cache/agenthub-client/export-denylist.txt}

fail() { echo "export: $*" >&2; exit 1; }

repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
dest=${1:?usage: client/ci/export.sh <empty directory>}
[ -d "$dest" ] || fail "$dest is not a directory"
[ -z "$(ls -A "$dest")" ] || fail "$dest is not empty"
dest=$(cd "$dest" && pwd -P)
case "$dest/" in "$repo"/*) fail "the export directory must be outside the repository" ;; esac
[ -s "$DENYLIST" ] || fail "no deny list at \$AGENTHUB_EXPORT_DENYLIST (default ~/.cache/agenthub-client/export-denylist.txt)"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
findings="$work/findings"
: >"$findings"

# Whether a path (relative to the repository) may go to the public repository.
is_allowed() {
  local path=$1
  case "$path" in
    .github/workflows/android.yml | .github/workflows/client.yml | .github/workflows/ios.yml) return 0 ;;
    client/*) ;;
    *) return 1 ;;
  esac
  case "/$path/" in
    */target/* | */build/* | */.build/* | */.gradle/* | */.kotlin/* | */node_modules/* | */DerivedData/* | */xcuserdata/*) return 1 ;;
  esac
  case "$path" in
    *.so | *.a | *.dylib | *.dll | *.exe | *.apk | *.aab | *.ipa | *.app | *.xcarchive) return 1 ;;
    *.jks | *.keystore | *.p12 | *.p8 | *.pem | *.key | *.mobileprovision | *.cer) return 1 ;;
    */.env | */.env.* | */local.properties | *.DS_Store | *.log) return 1 ;;
  esac
  return 0
}

copy_allowed_files() {
  local list="$work/files" path
  git -C "$repo" ls-files -z --cached --others --exclude-standard -- client "${WORKFLOWS[@]}" >"$work/candidates"
  : >"$list"
  while IFS= read -r -d '' path; do
    [ -e "$repo/$path" ] || continue # tracked but deleted in the working tree
    if [ -L "$repo/$path" ]; then echo "$path: symbolic link" >>"$findings"; continue; fi
    if is_allowed "$path"; then printf '%s\0' "$path" >>"$list"; else echo "$path: not on the allow list" >>"$findings"; fi
  done <"$work/candidates"
  tar -C "$repo" --null -T "$list" -cf - | tar -C "$dest" -xf -
  for workflow in "${WORKFLOWS[@]}"; do [ -f "$dest/$workflow" ] || echo "export: note: $workflow does not exist yet" >&2; done
}

# Every file in the copy is one the allow list names (catches anything the copy step let through by mistake).
check_tree() {
  local path
  while IFS= read -r -d '' path; do
    path=${path#"$dest"/}
    is_allowed "$path" || echo "$path: not on the allow list" >>"$findings"
  done < <(find "$dest" -type f -print0)
  find "$dest" -type l | sed "s|^$dest/|| ; s|$|: symbolic link|" >>"$findings"
}

private_words() {
  grep -v '^[[:space:]]*$' "$DENYLIST" || true
  git -C "$repo" config user.name | tr -s ' ' '\n' || true
  git -C "$repo" config user.email || true
  id -un
  hostname -s
  git -C "$repo" remote get-url origin 2>/dev/null | sed -E 's#^.*[:/]([^/]+)/[^/]+$#\1#' || true
}

# 192.168.0. style prefixes of the private networks the rest of the repository names, as one extended regex.
home_networks_regex() {
  grep -rhoIE '(^|[^0-9.])(10\.[0-9]{1,3}|192\.168|172\.(1[6-9]|2[0-9]|3[01])|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7]))\.[0-9]{1,3}\.[0-9]{1,3}' \
    --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=client --exclude-dir=data --exclude-dir=dist \
    "$repo" 2>/dev/null |
    sed -E 's/^[^0-9]//; s/\.[0-9]+$//; s/\./\\./g' | sort -u | paste -sd '|' -
}

# Prints `file:line: what` for each finding, never the private text itself.
scan_text() {
  local label=$1
  shift
  (cd "$dest" && grep -rnIo "$@" . 2>/dev/null || true) | cut -d: -f1,2 | sort -u | sed "s|^\./||; s|$|: $label|" >>"$findings"
}

scan() {
  private_words | awk 'length($0) >= 4' | sort -u >"$work/words"
  scan_text "private word (deny list, git author, login, computer or repository owner)" -iF -f "$work/words"
  (cd "$dest" && find . -type f | grep -iF -f "$work/words" || true) | sed 's|^\./||; s|$|: private word in the file name|' >>"$findings"

  scan_text "/Users/ path" -E '/Users/[A-Za-z0-9_.-]+|[A-Za-z]:\\\\?Users\\\\?[A-Za-z0-9_.-]+'
  scan_text "home directory path" -F "$HOME"

  local networks
  networks=$(home_networks_regex)
  [ -z "$networks" ] || scan_text "address in the home network" -E "(^|[^0-9.])($networks)\\.[0-9]{1,3}([^0-9]|$)"

  (cd "$dest" && grep -rnIoE '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}' . 2>/dev/null || true) |
    { grep -vE ':[A-Za-z0-9._%+-]+@(example\.(invalid|com|org|net)|users\.noreply\.github\.com)$' || true; } |
    cut -d: -f1,2 | sort -u | sed 's|^\./||; s|$|: e-mail address|' >>"$findings"

  scan_text "private key" -E -- '-----BEGIN [A-Z ]*PRIVATE KEY-----'
  scan_text "access token" -E \
    'gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}|sk-ant-[A-Za-z0-9_-]{10,}|sk-[A-Za-z0-9]{32,}|AKIA[0-9A-Z]{16}|xox[abposr]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{35}|eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.'
  scan_text "Cloudflare Access cookie value" -E 'CF_Authorization=[A-Za-z0-9._-]{20,}'
}

copy_allowed_files
check_tree
scan

if [ -s "$findings" ]; then
  find "$dest" -mindepth 1 -delete
  echo "export: refused; the export directory was emptied again. Findings:" >&2
  sort -u "$findings" >&2
  exit 1
fi
echo "export: $(find "$dest" -type f | wc -l | tr -d ' ') files in $dest"
