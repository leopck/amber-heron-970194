#!/usr/bin/env bash
# Copies the native clients into an empty directory for the public CI repository: `client/` and the client
# workflows, nothing else and no git history. Everything there can be read by anyone, so the copy is checked for
# build output and scanned for private things. Unless the scan passes, the directory is emptied again on exit (also
# when the script stops on an error) and the script fails.
#
# Usage: client/ci/export.sh <empty directory outside the repository>
#
# Private words (host names, the repository owner, …) come from a file outside the repository, so this script names
# none of them: $AGENTHUB_EXPORT_DENYLIST, by default ~/.cache/agenthub-client/export-denylist.txt, one
# case-insensitive word per line. The git author's name and e-mail, the login name, the computer's name and the owner
# in the `origin` address are added automatically.
#
# Private and shared (CGNAT) IPv4 addresses are refused unless they are on EXAMPLE_ADDRESSES below, and even then when
# they lie in this computer's networks or in a network the rest of the repository names (the home network). Files
# that are not UTF-8 text are refused unless BINARY_FILES lists them. Every file is searched as text, binary or not.
set -euo pipefail
# Byte-wise matching: the same results from GNU, BSD and other greps, whatever bytes a file holds.
export LC_ALL=C

WORKFLOWS=(.github/workflows/android.yml .github/workflows/client.yml .github/workflows/ios.yml)
DENYLIST=${AGENTHUB_EXPORT_DENYLIST:-$HOME/.cache/agenthub-client/export-denylist.txt}
# The only files that may be other than UTF-8 text.
BINARY_FILES=(
  client/android/gradle/wrapper/gradle-wrapper.jar
  client/ci/standin/tile-0.jpg
  client/ci/standin/tile-1.jpg
  client/packaging/macos/icon-512.png
  client/packaging/windows/agenthub.ico
)
# Private addresses the code and tests use as examples (the Android emulator's host, made-up servers).
EXAMPLE_ADDRESSES=(
  10.0.2.2 10.20.30.4 10.20.30.40 100.100.1.2 100.64.0.0 100.64.77.7 172.20.0.5 172.20.1.2 192.168.1.20 192.168.77.1
  192.168.77.20
)
# Runs of digits and dots: every IPv4 address is one, and a match never takes the character beside it, so two
# addresses with one character between them are two matches.
DOTTED='[0-9]+(\.[0-9]+)+'
# awk: whether a run is an address in 10/8, 172.16/12, 192.168/16 or 100.64/10.
IS_PRIVATE='function is_private(run,    part, i) {
  if (split(run, part, ".") != 4) return 0
  for (i = 1; i <= 4; i++) if (length(part[i]) > 3 || part[i] + 0 > 255) return 0
  return part[1] == 10 || (part[1] == 192 && part[2] == 168) || (part[1] == 172 && part[2] + 0 >= 16 && part[2] + 0 <= 31) ||
    (part[1] == 100 && part[2] + 0 >= 64 && part[2] + 0 <= 127)
}'

fail() { echo "export: $*" >&2; exit 1; }

dest=""
work=""
may_empty=no
passed=no
cleanup() {
  [ -z "$work" ] || rm -rf "$work"
  if [ "$may_empty" = yes ] && [ "$passed" != yes ]; then
    find "$dest" -mindepth 1 -delete
    echo "export: the export directory was emptied again." >&2
  fi
}
trap cleanup EXIT

# grep with its own exit codes kept apart: 0 found, 1 found nothing; anything else (a bad pattern, an unreadable
# file) stops the export. Never prints the arguments, which may be private.
search() {
  local status=0
  grep "$@" || status=$?
  [ "$status" -le 1 ] || fail "grep stopped with status $status"
}

repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
dest=${1:?usage: client/ci/export.sh <empty directory>}
[ -d "$dest" ] || fail "$dest is not a directory"
[ -z "$(ls -A "$dest")" ] || fail "$dest is not empty"
dest=$(cd "$dest" && pwd -P)
case "$dest/" in "$repo"/*) fail "the export directory must be outside the repository" ;; esac
[ -s "$DENYLIST" ] || fail "no deny list at \$AGENTHUB_EXPORT_DENYLIST (default ~/.cache/agenthub-client/export-denylist.txt)"
may_empty=yes

work=$(mktemp -d)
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

is_listed_binary() {
  local listed
  for listed in "${BINARY_FILES[@]}"; do [ "$1" = "$listed" ] && return 0; done
  return 1
}

# Prints the files of a NUL-separated list on stdin that are not UTF-8 text: a NUL byte, or bytes that strict UTF-8
# decoding refuses. (Perl, because macOS's iconv also refuses some valid text.)
non_text_files() {
  perl -MEncode -0 -ne '
    chomp; my $path = $_;
    open(my $file, "<:raw", $path) or die "export: cannot read $path\n";
    my $bytes = do { local $/; <$file> } // "";
    my $text = eval { Encode::decode("UTF-8", $bytes, Encode::FB_CROAK) };
    print "$path\n" if !defined $text || $bytes =~ /\x00/;
  '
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

# Every file in the copy is one the allow list names (catches anything the copy step let through by mistake), and
# only listed files are other than UTF-8 text.
check_tree() {
  local path relative
  find "$dest" -type f -print0 >"$work/copied"
  find "$dest" -type l >"$work/links"
  while IFS= read -r -d '' path; do
    relative=${path#"$dest"/}
    is_allowed "$relative" || echo "$relative: not on the allow list" >>"$findings"
  done <"$work/copied"
  non_text_files <"$work/copied" >"$work/binary"
  while IFS= read -r path; do
    relative=${path#"$dest"/}
    is_listed_binary "$relative" || echo "$relative: not UTF-8 text and not on the list of binary files" >>"$findings"
  done <"$work/binary"
  sed "s|^$dest/|| ; s|$|: symbolic link|" "$work/links" >>"$findings"
}

# `git config` answers 1 for a key that is not set; anything above that is an error.
git_config() {
  local status=0
  git -C "$repo" config "$1" || status=$?
  [ "$status" -le 1 ] || fail "git config stopped with status $status"
}

private_words() {
  local remotes
  search -v '^[[:space:]]*$' "$DENYLIST"
  git_config user.name | tr -s ' ' '\n'
  git_config user.email
  id -un
  hostname -s
  remotes=$(git -C "$repo" remote)
  case $'\n'"$remotes"$'\n' in
    *$'\n'origin$'\n'*) git -C "$repo" remote get-url origin | sed -E 's#^.*[:/]([^/]+)/[^/]+$#\1#' ;;
  esac
}

# The /24 networks (as `192.168.0`) of the private addresses among the runs on stdin, one per line.
private_networks() {
  awk "$IS_PRIVATE"' is_private($0) { sub(/\.[0-9]+$/, ""); print }' | sort -u
}

# Networks whose addresses never go out: the ones the rest of the repository names, and this computer's own.
refused_networks() {
  search -rhoaE "$DOTTED" --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=client \
    --exclude-dir=data --exclude-dir=dist "$repo" | private_networks
  local interfaces
  if command -v ifconfig >/dev/null; then interfaces=$(ifconfig); else interfaces=$(ip -4 addr show); fi
  printf '%s\n' "$interfaces" | search -oaE "$DOTTED" | private_networks
}

# Prints `file:line: what` for each finding, never the private text itself.
scan_text() {
  local label=$1
  shift
  (cd "$dest" && search -rnoa "$@" .) | cut -d: -f1,2 | sort -u | sed "s|^\./||; s|$|: $label|" >>"$findings"
}

# Private addresses: only listed examples, and none in a refused network.
scan_addresses() {
  refused_networks | sort -u >"$work/networks"
  (cd "$dest" && search -rnoaE "$DOTTED" .) |
    awk -v examples="${EXAMPLE_ADDRESSES[*]}" -v networks="$work/networks" "$IS_PRIVATE"'
      BEGIN {
        n = split(examples, listed, " "); for (i = 1; i <= n; i++) example[listed[i]] = 1
        while ((getline line < networks) > 0) refused[line] = 1
      }
      {
        if (match($0, /:[0-9]+:/) == 0) next
        place = substr($0, 1, RSTART + RLENGTH - 2); address = substr($0, RSTART + RLENGTH)
        if (!is_private(address)) next
        network = address; sub(/\.[0-9]+$/, "", network)
        if (!(address in example)) print place ": private address that is not a listed example"
        else if (network in refused) print place ": address in this computer'"'"'s network or the home network"
      }' | sort -u | sed 's|^\./||' >>"$findings"
}

# AgentHub's own secrets, in the formats server/src makes them: the login cookie (users.js), project and run tokens
# (tokens.js), personal tokens (pat.js) and device tokens (devicetools.js, 32 random bytes in base64url). A device
# token has an upper-case letter or a digit somewhere, which tells it from a long snake_case name.
scan_agenthub_tokens() {
  scan_text "AgentHub login cookie" -E 'ah_session=[A-Za-z0-9._%-]{40,}'
  scan_text "AgentHub project token" -E '(^|[^A-Za-z0-9_])pt_[A-Za-z0-9_-]{1,100}(\.[A-Za-z0-9_-]{1,100})?\.[0-9a-f]{40}([^0-9a-f]|$)'
  scan_text "AgentHub personal token" -E 'ahp_[0-9a-f]{16}_[A-Za-z0-9_-]{32}'
  (cd "$dest" && search -rnoaE '(^|[^A-Za-z0-9_])dm_[A-Za-z0-9_-]{43}' .) |
    awk '{ token = $0; sub(/^.*dm_/, "", token); if (token ~ /[A-Z0-9]/) print }' |
    cut -d: -f1,2 | sort -u | sed 's|^\./||; s|$|: AgentHub device token|' >>"$findings"
}

scan() {
  private_words | awk 'length($0) >= 4' | sort -u >"$work/words"
  scan_text "private word (deny list, git author, login, computer or repository owner)" -iF -f "$work/words"
  find "$dest" -type f >"$work/names"
  sed "s|^$dest/||" "$work/names" | search -iF -f "$work/words" | sed 's|$|: private word in the file name|' >>"$findings"

  scan_text "/Users/ path" -E '/Users/[A-Za-z0-9_.-]+|[A-Za-z]:\\\\?Users\\\\?[A-Za-z0-9_.-]+'
  scan_text "home directory path" -F "$HOME"
  scan_addresses

  (cd "$dest" && search -rnoaE '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}' .) |
    search -vE ':[A-Za-z0-9._%+-]+@(example\.(invalid|com|org|net)|users\.noreply\.github\.com)$' |
    cut -d: -f1,2 | sort -u | sed 's|^\./||; s|$|: e-mail address|' >>"$findings"

  scan_text "private key" -E -- '-----BEGIN [A-Z ]*PRIVATE KEY-----'
  scan_text "access token" -E \
    'gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}|sk-ant-[A-Za-z0-9_-]{10,}|sk-[A-Za-z0-9]{32,}|AKIA[0-9A-Z]{16}|xox[abposr]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{35}|eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.'
  scan_text "Cloudflare Access cookie value" -E 'CF_Authorization=[A-Za-z0-9._-]{20,}'
  scan_agenthub_tokens
}

copy_allowed_files
check_tree
scan

if [ -s "$findings" ]; then
  echo "export: refused. Findings:" >&2
  sort -u "$findings" >&2
  exit 1
fi
passed=yes
echo "export: $(find "$dest" -type f | wc -l | tr -d ' ') files in $dest"
