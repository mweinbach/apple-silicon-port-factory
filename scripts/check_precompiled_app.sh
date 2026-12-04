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
IFS="$(printf '\t')" read -r version namespace minimum family vk requests recipes game compiler platform < "$cache/precompiled.tsv"
case "$version" in
  port-precompiled-v1) ;; # Historical launchers predate producer reporting.
  port-precompiled-v2) [ "$platform" = macos ] || usage ;;
  *) echo "Unsupported precompiled shader inventory $version" >&2; exit 1 ;;
esac
exe=$(/usr/libexec/PlistBuddy -c 'Print CFBundleExecutable' "$app/Contents/Info.plist")
tmp=$(mktemp -d "${TMPDIR:-/tmp}/port-check.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM HUP
home=$tmp
if [ "${2-}" = --prepare ]; then
  home=${HOME:?Set HOME to prepare the Metal cache}
fi
echo "Checking $app on $(/usr/sbin/sysctl -n machdep.cpu.brand_string), macOS $(sw_vers -productVersion) ($(sw_vers -buildVersion))" >&2
expect() {
  actual=$(/usr/bin/plutil -extract "data.$1" raw -o - "$tmp/report.json")
  if [ "$actual" != "$2" ]; then
    echo "Expected $1=$2, got $actual" >&2
    exit 1
  fi
}
run() {
  mode=$1
  set -- "$app/Contents/MacOS/$exe" "$@" --json
  if [ -n "${MTL_DEBUG_LAYER-}" ]; then
    set -- "MTL_DEBUG_LAYER=$MTL_DEBUG_LAYER" "$@"
  fi
  if [ -n "${PORT_PREWARM_SHADER_THREADS-}" ]; then
    set -- "PORT_PREWARM_SHADER_THREADS=$PORT_PREWARM_SHADER_THREADS" "$@"
  fi
  status=0
  env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME="$home" TMPDIR="$tmp/" \
    PORT_LOG_DIR="$tmp/logs" PORT_HEADLESS=1 "$@" > "$tmp/report.json" || status=$?
  cat "$tmp/report.json"
  [ "$status" = 0 ] || exit "$status"
  if [ "$version" = port-precompiled-v2 ]; then
    expect shader_namespace "$namespace"
    expect shader_compiler "$compiler"
    expect shader_backend cache-only
    if [ "$mode" = --verify-pso-cache ]; then
      expect verify.tier1_total "$requests"
      expect verify.tier1_hits "$requests"
      expect verify.tier1_misses 0
    else
      expect tier1_total "$requests"
      expect tier1_compiled "$requests"
      expect tier1_failed 0
    fi
  fi
  expect tier1_new_compiles 0
  if [ "$mode" = --verify-pso-cache ]; then
    expect verify.passed true
    expect verify.pso_total "$recipes"
    expect verify.pso_hits "$recipes"
    expect verify.pso_misses 0
    expect verify.compiles 0
    expect verify.tier1_compiles 0
  else
    expect pso_total "$recipes"
    expect pso_compiled "$recipes"
    expect pso_failed 0
  fi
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
