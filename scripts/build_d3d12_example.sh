#!/bin/sh
# Build a Windows test guest, capture its original requests and package it.
set -eu

if [ "$#" != 2 ]; then
    echo "Usage: scripts/build_d3d12_example.sh KIT_DIRECTORY NEW_DIRECTORY" >&2
    exit 2
fi
root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd -P)
kit=$(CDPATH='' cd "$1" && pwd -P)
test -x "$kit/port-runner" && test -x "$kit/port-factory" || {
    echo "Expected port-runner and port-factory in $kit" >&2
    exit 2
}
umask 077
mkdir -p "$(dirname "$2")"
mkdir "$2"
out=$(CDPATH='' cd "$2" && pwd -P)
mkdir "$out/Game" "$out/logs" "$out/drive" "$out/aot" "$out/stages" "$out/pipelines"
cd "$root"

# Keep debug symbols, build products and capture logs outside the game directory.
"${ZIG:-zig}" cc -target x86_64-windows-gnu -O2 -Wall -Wextra \
    crates/port-loader/tests/d3d12/triangle_compute.c -o "$out/triangle.exe" -ld3d12 -lkernel32
cp "$out/triangle.exe" "$out/Game/triangle.exe"

unset PORT_FACTORY_WORKSPACE PORT_RUNNER PORT_SHADERD
export PORT_LOG_DIR="$out/logs" TRANSLATOR_HOME="$out/drive" PORT_AOT_DIR="$out/aot"
export PORT_SHADER_COMPILER=native PORT_SHADER_TARGET=macos-27.0
export PORT_SHADER_CACHE="$out/shaders" PORT_PSO_CACHE="$out/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
unset PORT_SHADER_FINGERPRINT AW2_SHADER_FINGERPRINT PORT_SHADER_SELECTION
unset PORT_SHADER_MANIFEST PORT_PSO_MANIFEST PORT_SHADER_BACKEND
PORT_HEADLESS=1 PORT_SHADER_BACKEND=inprocess \
    PORT_SHADER_MANIFEST="$out/stages" PORT_PSO_MANIFEST="$out/pipelines" \
    MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
    "$kit/port-runner" --pe "$out/Game/triangle.exe" --report-json "$out/capture.json" \
    >"$out/capture.log" 2>&1 || {
        echo "Guest capture failed. See $out/capture.log and $out/logs" >&2
        exit 1
    }
grep -F 'D3D12_E2E: PASS ALL' "$out/capture.log" ||
    grep -F 'D3D12_E2E: PASS ALL' "$out/logs/port-runner.log"
test -s "$out/stages/records.aw2m"
test -s "$out/pipelines/records.p2m"
python3 - "$out/capture.json" <<'PY'
import json
from pathlib import Path
import sys

report = json.loads(Path(sys.argv[1]).read_bytes())
if report["exit"]["kind"] != "clean_exit" or report["exit"]["code"] != 0:
    raise SystemExit("The Windows guest did not exit cleanly")
for field, expected in {
    "tier1_compiles": 3, "pso_compiles": 2, "tier1_failures": 0, "pso_failures": 0
}.items():
    value = report["shaders"][field]
    if value != expected:
        raise SystemExit(f"Expected {expected} for {field}, got {value}")
PY

app="$out/Direct3D.app"
"$kit/port-factory" steam-convert "$out/Game/triangle.exe" --out "$app" \
    --shader-kit "$kit" --sign-identity - --precompiled-shaders \
    --shader-manifest "$out/stages" --pso-manifest "$out/pipelines"
"$kit/port-factory" bundle-verify "$app" --full --json >"$out/bundle.json"
python3 scripts/check_d3d12_example.py "$app"
printf 'Signed example at %s\n' "$app"
