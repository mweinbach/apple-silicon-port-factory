#!/bin/bash
# Validate both forms of the packed accumulator with the same unmodified inputs.
set -euo pipefail
if [[ "$#" != 1 || -z "$1" ]]; then
    echo "usage: bash $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(cd "$(dirname "$0")" && pwd -P)
helpers="$src/../../../crates/dxil-metal/src/native_dxil/texture"
inputs=("$src"/{main.mm,check.metal,run.sh} "$helpers/rgb.metal")
umask 077
mkdir -- "$1"
cd -- "$1"
grep -q '^#if defined(PF_RGB_FOLD)$' "$helpers/rgb.metal"
shasum -a256 "${inputs[@]}" >sources.sha256
cp "${inputs[@]}" .
sw_vers >host
xcodebuild -version >>host
xcrun -sdk macosx metal --version >>host
for dest in iphoneos:ios26.0 iphonesimulator:ios26.0-simulator macosx:macosx27.0; do
    sdk=${dest%:*}
    triple=${dest#*:}
    xcrun -sdk "$sdk" metal -std=metal4.0 -mtargetos="$triple" -O2 -Wall -Werror \
        -fno-fast-math -ffp-contract=off -Werror=date-time -c check.metal -o "$sdk.air"
    xcrun -sdk "$sdk" metallib "$sdk.air" -o "$sdk.metallib"
done
xcrun -sdk macosx clang++ -std=c++20 -O2 -mmacosx-version-min=26.0 -Wall -Werror \
    -fobjc-arc -framework Metal -framework Foundation main.mm -o probe
shasum -a256 host *.metal *.air *.metallib run.sh main.mm probe >inputs.sha256
shasum -a256 --quiet -c sources.sha256
unset MTL_DEBUG_LAYER MTL_SHADER_VALIDATION MTL_SHADER_VALIDATION_REPORT_TO_STDERR
unset MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING MTL_SHADER_VALIDATION_ABORT_ON_FAULT
for v in 0 1; do
    if test "$v" = 1; then
        export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
        export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
    fi
    ./probe "$v" >"result-$v.txt" 2>"device-$v.log" || {
        tail -12 "device-$v.log" >&2
        tail -12 "result-$v.txt" >&2
        exit 1
    }
    if grep -Ei 'validation (error|failed)|MTLCommandBufferErrorDomain|failed assertion|Invalid Metal usage|shader validation error|access out of bounds' "device-$v.log"; then
        exit 1
    fi
    grep -qx 'lanes=262144 strict=1572864 errors=0' "result-$v.txt"
    grep -Eq '^truncated=524288 plane_differences=[1-9][0-9]* corner_differences=[1-9][0-9]*$' "result-$v.txt"
done
if grep -Eq 'Metal (API|GPU) Validation Enabled' device-0.log; then exit 1; fi
grep -q 'Metal API Validation Enabled' device-1.log
grep -q 'Metal GPU Validation Enabled' device-1.log
diff -u result-0.txt result-1.txt
shasum -a256 --quiet -c inputs.sha256
shasum -a256 --quiet -c sources.sha256
shasum -a256 inputs.sha256 sources.sha256 result-*.txt device-*.log >verified.sha256
cat result-0.txt
