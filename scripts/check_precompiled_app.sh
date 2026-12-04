#!/bin/sh
# Exercise a packaged game's own launcher on the destination Mac.
set -eu
usage() {
  echo "Usage: sh ${0##*/} /path/to/Game.app [--test-rebuild | --prepare]" >&2
  exit 2
}
[ "$#" -ge 1 ] && [ "$#" -le 2 ] || usage
case ${2-} in ''|--test-rebuild|--prepare) ;; *) usage ;; esac
app=$(cd "$1" && pwd -P)
cache=$app/Contents/Resources/ShaderCache
if [ ! -f "$cache/precompiled.tsv" ]; then
  echo "Missing precompiled shader index in $app" >&2
  exit 1
fi
exe=$(/usr/libexec/PlistBuddy -c 'Print CFBundleExecutable' "$app/Contents/Info.plist")
tmp=$(mktemp -d "${TMPDIR:-/tmp}/port-check.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM HUP
home=$tmp
if [ "${2-}" = --prepare ]; then
  home=${HOME:?Set HOME to prepare the Metal cache}
fi
echo "Checking $app on $(/usr/sbin/sysctl -n machdep.cpu.brand_string), macOS $(sw_vers -productVersion) ($(sw_vers -buildVersion))" >&2
run() {
  env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME="$home" TMPDIR="$tmp/" \
    PORT_LOG_DIR="$tmp/logs" PORT_HEADLESS=1 \
    "$app/Contents/MacOS/$exe" "$@" --json
}
if [ -n "${2-}" ] || [ ! -f "$cache/pipelines.metallib" ]; then
  if [ "${2-}" = --prepare ]; then
    echo "Preparing Metal pipelines in the current user's cache for future launches" >&2
  else
    echo "Allowing local Metal pipeline builds in a temporary cache" >&2
  fi
  run --prewarm-shaders
fi
echo "Replaying with compilation disabled" >&2
run --verify-pso-cache
