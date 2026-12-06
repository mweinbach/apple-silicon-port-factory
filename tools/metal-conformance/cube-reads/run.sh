#!/bin/sh
# Explicit Metal 4.1 hardware diagnostic. Capture both validation modes even
# when the first comparison reports a mismatch. Never accept a missing device.
set -eu
if [ "$#" -ne 1 ]; then
    echo "usage: $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(CDPATH='' cd "$(dirname "$0")" && pwd)
umask 077
mkdir "$1"
cd "$1"
mkdir modules
sw_vers >host.txt
xcodebuild -version >>host.txt
xcrun --sdk macosx metal -std=metal4.1 -mtargetos=macosx27.0 -Wall -Werror \
    -c "$src/cube.metal" -o cube.air
xcrun --sdk macosx metallib cube.air -o cube.metallib
xcrun swiftc -O -warnings-as-errors -module-cache-path "$PWD/modules" \
    "$src/main.swift" -o probe
shasum -a 256 "$src/cube.metal" "$src/main.swift" "$src/run.sh" \
    cube.air cube.metallib probe host.txt >inputs.sha256
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
result=0
for mode in 0 1; do
    mkdir "validation-$mode"
    (
        cd "validation-$mode"
        cp ../cube.metallib .
        status=0
        MTL_SHADER_VALIDATION=$mode ../probe >report.txt 2>metal.log || status=$?
        if grep -Eiq 'Validation (Error|Failed)|MTLCommandBufferErrorDomain|failed assertion|Invalid Metal usage' metal.log; then
            status=1
        fi
        echo "$status" >exit.txt
        cat report.txt
        cat metal.log >&2
    )
    status=$(cat "validation-$mode/exit.txt")
    case "$status" in
        0) ;;
        3) if [ "$result" -eq 0 ]; then result=3; fi ;;
        *) result=1 ;;
    esac
done
cmp validation-0/expected.bin validation-1/expected.bin
shasum -a 256 validation-*/* >outputs.sha256
exit "$result"
