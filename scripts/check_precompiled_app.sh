#!/bin/sh
# Exercise a packaged game's own launcher on the destination Mac.
set -eu
usage() {
  echo "Usage: sh ${0##*/} /path/to/Game.app [--test-rebuild | --prepare | --verify-only]" >&2
  exit 2
}
[ "$#" -ge 1 ] && [ "$#" -le 2 ] || usage
case ${2-} in ''|--test-rebuild|--prepare|--verify-only) ;; *) usage ;; esac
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
case ${2-} in
  --prepare|--verify-only) home=${HOME:?Set HOME for the destination Metal cache} ;;
esac
echo "Checking $app on $(/usr/sbin/sysctl -n machdep.cpu.brand_string), macOS $(sw_vers -productVersion) ($(sw_vers -buildVersion))" >&2
require_field() {
  if ! actual=$(/usr/bin/plutil -extract "$1" raw -expect "$2" -o - "$tmp/report.json"); then
    echo "Missing or mistyped $1 in launcher report. Expected $2." >&2
    exit 1
  fi
  if [ "$actual" != "$3" ]; then
    echo "Expected $1=$3, got $actual" >&2
    exit 1
  fi
}
expect() {
  require_field "data.$1" "${3-integer}" "$2"
}
check_verify_phase() {
  # A successful nested probe cannot excuse builds in the same process.
  # Mirror checked_runner_prewarm_json for a separate verify-only launch.
  for field in tier1_total tier1_compiled tier1_failed pso_total pso_compiled pso_failed pso_new_compiles; do
    expect "$field" 0
  done
  require_null data.archive_written
  if /usr/bin/plutil -type data.msl_reuse "$tmp/report.json" >/dev/null 2>&1; then
    echo "Expected no MSL build statistics on the verify-only launch" >&2
    exit 1
  fi
}
require_null() {
  # plutil cannot extract a JSON null as a raw value. Compare types
  # with an explicit null so an omitted field or a path cannot pass.
  if ! actual=$(/usr/bin/plutil -type "$1" "$tmp/report.json") ||
      [ "$actual" != "$null_type" ]; then
    echo "Expected a null $1 in launcher report" >&2
    exit 1
  fi
}
check_report() {
  if [ "$version" = port-precompiled-v2 ]; then
    null_type=$(printf '%s' '{"value":null}' | /usr/bin/plutil -type value -- -)
    require_null error
    require_field schema_version integer 1
    require_field command string port-runner
    require_field ok bool true
    require_field exit_code integer 0
    expect shader_namespace "$namespace" string
    expect shader_compiler "$compiler" string
    expect shader_backend cache-only string
    if [ "$mode" = --verify-pso-cache ]; then
      check_verify_phase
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
    expect verify.passed true bool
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
  check_report
}
if [ "${2-}" != --verify-only ] &&
    { [ -n "${2-}" ] || [ ! -f "$cache/pipelines.metallib" ]; }; then
  if [ "${2-}" = --prepare ]; then
    echo "Preparing Metal pipelines in the current user's cache for future launches" >&2
  else
    echo "Allowing local Metal pipeline builds in a temporary cache" >&2
  fi
  run --prewarm-shaders
fi
echo "Replaying with compilation disabled" >&2
run --verify-pso-cache
