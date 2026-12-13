#!/bin/bash
# Standalone readback test. Keep the executable, libraries and logs together.
set -euo pipefail
if [[ "$#" != 1 || -z "$1" ]]; then
    echo "usage: bash $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(cd "$(dirname "$0")" && pwd -P)
umask 077
mkdir -- "$1"
cd -- "$1"
cp "$src"/{probe.metal,main.mm,run.sh} .
sw_vers >host
xcodebuild -version >>host
xcrun --sdk macosx metal -std=metal4.0 -mtargetos=macosx26.0 -O2 -Wall -Werror \
    -fno-fast-math -ffp-contract=off -c probe.metal -o probe.air
xcrun --sdk macosx metallib probe.air -o probe.metallib
xcrun --sdk macosx clang++ -std=c++20 -mmacosx-version-min=26.0 -O2 \
    -Wall -Wextra -Werror -fobjc-arc -framework Metal -framework Foundation main.mm -o probe
shasum -a256 host main.mm run.sh probe probe.air probe.metal probe.metallib >inputs.sha256
for mode in 1 0; do
    if [[ "$mode" == 1 ]]; then
        export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
        export MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
        export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
    else
        unset MTL_DEBUG_LAYER MTL_SHADER_VALIDATION MTL_SHADER_VALIDATION_ABORT_ON_FAULT
        unset MTL_SHADER_VALIDATION_REPORT_TO_STDERR MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING
    fi
    ./probe "$mode" >"$mode.txt" 2>"$mode.log" || { cat "$mode.log" >&2; exit 1; }
    ./probe "$mode" --visibility >"$mode.mask.txt" 2>"$mode.mask.log" || {
        cat "$mode.mask.log" >&2
        exit 1
    }
    if grep -Eiq 'validation (error|failed)|MTLCommandBufferErrorDomain|failed assertion|Invalid Metal usage|access out of bounds|shader validation error' "$mode.log" "$mode.mask.log"; then
        cat "$mode.log" "$mode.mask.log" >&2
        exit 1
    fi
done
grep -q 'Metal GPU Validation Enabled' 1.log
grep -q 'Metal API Validation Enabled' 1.log
grep -q 'Metal GPU Validation Enabled' 1.mask.log
grep -q 'Metal API Validation Enabled' 1.mask.log
if grep -Eq 'Metal (API|GPU) Validation Enabled' 0.log 0.mask.log; then exit 1; fi
cmp 0.txt 1.txt
cmp 0.mask.txt 1.mask.txt
shasum -a256 -c --quiet inputs.sha256
shasum -a256 0.log 0.txt 1.log 1.txt ?.mask.log ?.mask.txt inputs.sha256 >outputs.sha256
cat 0.txt 0.mask.txt
