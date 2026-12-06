#!/bin/sh
# Build the production helper and an independent strict control. Both
# validation modes must run with full readbacks on a physical GPU.
set -eu
if [ "$#" -ne 1 ]; then
    echo "usage: $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(CDPATH='' cd "$(dirname "$0")" && pwd)
helper="$src/../../../crates/dxil-metal/src/native_dxil/reciprocal.metal"
umask 077
mkdir "$1"
cd "$1"
mkdir modules
sw_vers >host.txt
xcodebuild -version >>host.txt
cp "$helper" "$src/check.metal" "$src/main.swift" .
for guarded in 0 1; do
    xcrun --sdk macosx metal -std=metal4.1 -mtargetos=macosx27.0 -O2 -Wall -Werror \
        -fno-fast-math -ffp-contract=off -fmetal-rtz-fp-conversion "-DGUARDED=$guarded" \
        -c check.metal -o "unit-$guarded.air"
    xcrun --sdk macosx metallib "unit-$guarded.air" -o "unit-$guarded.metallib"
done
xcrun swiftc -O -warnings-as-errors -module-cache-path "$PWD/modules" main.swift -o probe
shasum -a 256 host.txt probe main.swift check.metal reciprocal.metal unit-* >inputs.sha256
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
result=0
for v in 0 1; do
    mkdir "$v"
    ln -s ../unit-0.metallib ../unit-1.metallib "$v/"
    status=0
    (cd "$v" && MTL_SHADER_VALIDATION="$v" ../probe >result.txt 2>device.log) || status=$?
    cat "$v/result.txt" "$v/device.log"
    if grep -Eiq 'validation (error|failed)|MTLCommandBufferErrorDomain|failed assertion|Invalid Metal usage|shader validation error' "$v/device.log"; then
        status=1
    fi
    case "$status" in
        0) ;;
        3) if [ "$result" -eq 0 ]; then result=3; fi ;;
        *) result=1 ;;
    esac
done
if [ "$result" -ne 0 ]; then exit "$result"; fi
for mode in 0 1; do
    cmp "0/basis-$mode.bin" "1/basis-$mode.bin"
done
shasum -a 256 0/*.bin 1/*.bin 0/*.txt 1/*.txt 0/*.log 1/*.log >outputs.sha256
