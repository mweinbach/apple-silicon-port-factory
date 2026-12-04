#!/bin/sh
# Exercise a packaged game's own launcher on the destination Mac.
set -eu
if [ "$#" -lt 1 ] || [ "$#" -gt 2 ] || { [ "$#" -eq 2 ] && [ "$2" != --test-rebuild ]; }; then
  echo "Usage: sh ${0##*/} /path/to/Game.app [--test-rebuild]" >&2
  exit 2
fi
app=$(cd "$1" && pwd -P)
if [ ! -f "$app/Contents/Resources/ShaderCache/precompiled.tsv" ]; then
  echo "Missing precompiled shader index in $app" >&2
  exit 1
fi
exe=$(/usr/libexec/PlistBuddy -c 'Print CFBundleExecutable' "$app/Contents/Info.plist")
home=$(mktemp -d "${TMPDIR:-/tmp}/port-check.XXXXXXXX")
trap 'rm -rf "$home"' EXIT
trap 'exit 1' INT TERM HUP
echo "Checking $app on $(/usr/sbin/sysctl -n machdep.cpu.brand_string), macOS $(sw_vers -productVersion) ($(sw_vers -buildVersion))" >&2
run() {
  env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME="$home" TMPDIR="$home/" \
    PORT_LOG_DIR="$home/logs" PORT_HEADLESS=1 \
    "$app/Contents/MacOS/$exe" "$@" --verify-pso-cache --json
}
if [ "${2-}" = --test-rebuild ]; then
  echo "Allowing local Metal pipeline builds in a temporary cache" >&2
  run --prewarm-shaders
fi
echo "Replaying with compilation disabled" >&2
run
