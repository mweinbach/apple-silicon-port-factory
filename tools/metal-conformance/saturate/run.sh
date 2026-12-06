#!/bin/sh
set -eu
if [ "$#" -ne 1 ]; then
    echo "usage: $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(CDPATH='' cd "$(dirname "$0")" && pwd)
math="$src/../../../crates/dxil-metal/src/native_dxil/math.rs"
umask 077
mkdir "$1"
cd "$1"
sw_vers >host.txt
xcodebuild -version >>host.txt
cp "$src/check.metal" "$src/main.mm" .
# Use the exact helper definitions. Fail when their source form changes.
awk '/^inline float pf_m(in|ax)\(/ { print; n++ } END { if (n != 2) exit 1 }' \
    "$math" >control.metal
xcrun --sdk macosx metal -std=metal4.1 -mtargetos=macosx27.0 -O2 -Wall -Werror \
    -fno-fast-math -ffp-contract=off -fmetal-rtz-fp-conversion -c check.metal -o check.air
xcrun --sdk macosx metallib check.air -o check.metallib
xcrun --sdk macosx clang++ -std=c++20 -O3 -Wall -Werror -fobjc-arc \
    -framework Metal -framework Foundation main.mm -o probe
shasum -a 256 host.txt main.mm probe check.metal control.metal check.air check.metallib >inputs.sha256
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
result=0
for v in 0 1; do
    status=0
    MTL_SHADER_VALIDATION="$v" ./probe >"result-$v.txt" 2>"device-$v.log" || status=$?
    cat "result-$v.txt" "device-$v.log"
    if grep -Eiq 'validation (error|failed)|MTLCommandBufferErrorDomain|failed assertion|Invalid Metal usage|shader validation error' "device-$v.log"; then
        status=1
    fi
    case "$status" in
        0) ;;
        3) if [ "$result" -eq 0 ]; then result=3; fi ;;
        *) result=1 ;;
    esac
done
shasum -a 256 result-*.txt device-*.log >outputs.sha256
if [ "$result" -ne 0 ]; then exit "$result"; fi
cmp result-0.txt result-1.txt
