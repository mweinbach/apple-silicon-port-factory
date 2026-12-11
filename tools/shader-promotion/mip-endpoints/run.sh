#!/bin/bash
# Compile offline, then compare the bits from two fresh Metal processes.
set -euo pipefail
if [[ "$#" != 1 || -z "$1" ]]; then
    echo "usage: bash $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(cd "$(dirname "$0")" && pwd -P)
inputs=("$src"/{endpoints.metal,main.mm,run.sh})
umask 077
mkdir -- "$1"
cd -- "$1"
shasum -a256 "${inputs[@]}" >control.sha256
cp "${inputs[@]}" .
sw_vers >host
xcodebuild -version >>host
xcrun --sdk macosx metal -std=metal4.0 -mtargetos=macosx26.0 -O2 -Wall -Werror \
    -fno-fast-math -ffp-contract=off -c endpoints.metal -o probe.air
xcrun --sdk macosx metallib probe.air -o probe.metallib
xcrun --sdk macosx clang++ -std=c++20 -mmacosx-version-min=26.0 -O2 \
    -Wall -Wextra -Werror -fobjc-arc -framework Metal -framework Foundation main.mm -o probe
xcrun metal-objdump --metallib --disassemble probe.metallib >probe.ll
grep -q '^define void @check_endpoints(' probe.ll
grep -q 'call .*@air.get_num_mip_levels_texture_2d(' probe.ll
grep -q 'call .*@air.sample_texture_2d' probe.ll
shasum -a256 probe.ll host main.mm run.sh control.sha256 endpoints.metal probe probe.air probe.metallib >inputs.sha256
for mode in 0 1; do
    if [[ "$mode" == 1 ]]; then
        export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
        export MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
        export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
    else
        unset MTL_DEBUG_LAYER MTL_SHADER_VALIDATION MTL_SHADER_VALIDATION_ABORT_ON_FAULT
        unset MTL_SHADER_VALIDATION_REPORT_TO_STDERR MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING
    fi
    ./probe "$mode" >"$mode.txt" 2>"$mode.log" || { cat "$mode.log" "$mode.txt" >&2; exit 1; }
    if grep -Eiq 'validation (error|failed)|MTLCommandBufferErrorDomain|failed assertion|Invalid Metal usage|access out of bounds' "$mode.log"; then
        cat "$mode.log" >&2
        exit 1
    fi
done
if grep -Eq 'Metal (GPU|API) Validation Enabled' 0.log; then
    echo "Validation was enabled in the control process" >&2
    exit 1
fi
grep -q 'Metal GPU Validation Enabled' 1.log
grep -q 'Metal API Validation Enabled' 1.log
diff -u <(sed "s/validation=1/validation=0/" 1.txt) 0.txt
shasum -a256 -c --quiet control.sha256
shasum -a256 -c --quiet inputs.sha256
shasum -a256 0.log 0.txt 1.log 1.txt inputs.sha256 >outputs.sha256
cat 0.txt
