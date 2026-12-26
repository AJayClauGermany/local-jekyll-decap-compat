#!/bin/sh
# Shows this site in the browser, on macOS and Linux. Double-click it, or run:
#     sh _local/start.command
# The first start downloads what is needed. After that it works offline.
set -eu

repo=${JEKYLL_LOCAL_RELEASES:-https://github.com/AJayClauGermany/local-jekyll-decap-compat/releases}
if [ "$(uname -s)" = Darwin ]; then
  system=macos
  cache=${JEKYLL_LOCAL_CACHE:-$HOME/Library/Caches/jekyll-local}
else
  system=linux
  cache=${JEKYLL_LOCAL_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/jekyll-local}
fi
case $(uname -m) in
  arm64 | aarch64) machine=arm64 ;;
  x86_64 | amd64) machine=x64 ;;
  *) machine=$(uname -m) ;;
esac
# A terminal in Rosetta says x86_64 on Apple's own processors.
[ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ] && machine=arm64
file=jekyll-local-$system-$machine.tar.gz
apps=$cache/app

fail() {
  echo "$1" >&2
  # A double-clicked window would close before anyone can read this.
  [ -t 0 ] && [ -z "${CI:-}" ] && { printf 'Press Enter to close.'; read -r _; }
  exit 1
}

checksum() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

download() {
  echo "Downloading jekyll-local $1 (only when there is a new version)"
  temporary=$apps/.new-$$
  rm -rf "$temporary"
  mkdir -p "$temporary/app"
  trap 'rm -rf "$temporary"' EXIT
  trap 'exit 1' INT TERM
  curl -fL --progress-bar -o "$temporary/$file" "$repo/download/$1/$file" || return 1
  curl -fsSL -o "$temporary/SHA256SUMS" "$repo/download/$1/SHA256SUMS" || return 1
  wanted=$(grep " [*]\{0,1\}$file\$" "$temporary/SHA256SUMS" | cut -d ' ' -f 1)
  if [ -z "$wanted" ] || [ "$(checksum "$temporary/$file")" != "$wanted" ]; then
    echo "The download is damaged." >&2
    return 1
  fi
  tar -xzf "$temporary/$file" -C "$temporary/app" || return 1
  rm -rf "${apps:?}/$1"
  mv "$temporary/app" "$apps/$1"
  rm -rf "$temporary"
  # Versions from long ago only take up space.
  find "$apps" -mindepth 1 -maxdepth 1 -mtime +60 ! -name "$1" -exec rm -rf {} + 2>/dev/null || true
}

cd "$(dirname "$0")/.."

if [ -n "${JEKYLL_LOCAL_HOME:-}" ]; then
  app=$JEKYLL_LOCAL_HOME
else
  mkdir -p "$apps"
  # The page of the latest release redirects to its version.
  version=${JEKYLL_LOCAL_VERSION:-$(curl -fsSL -m 10 -o /dev/null -w '%{url_effective}' "$repo/latest" 2>/dev/null | sed -n 's|.*/tag/\([A-Za-z0-9._-]*\)$|\1|p' || true)}
  if [ -n "$version" ] && [ ! -x "$apps/$version/jekyll-local" ]; then
    download "$version" || echo "The new version could not be downloaded." >&2
  fi
  if [ -z "$version" ] || [ ! -x "$apps/$version/jekyll-local" ]; then
    # Offline: go on with the newest one that is here.
    version=$(ls -t "$apps" 2>/dev/null | head -n 1)
  fi
  app=$apps/$version
  if [ -z "$version" ]; then
    app=$(dirname "$(command -v jekyll-local || echo /nowhere/x)")
  fi
fi
[ -x "$app/jekyll-local" ] || fail "jekyll-local could not be downloaded for $system-$machine. Check the internet connection and try again."
"$app/jekyll-local" "$@" || fail "jekyll-local stopped because of the problem above."
