#!/bin/bash
# Use a new evidence directory for each run. A driver can change precision.
set -euo pipefail
if [[ "$#" != 1 || -z "$1" ]]; then
    echo "usage: bash $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(cd "$(dirname "$0")" && pwd -P)
helpers="$src/../../../crates/dxil-metal/src/native_dxil/texture"
inputs=("$src"/{main.mm,check.metal,run.sh} "$helpers"/{lod.metal,packed.metal,plane_weights.metal})
umask 077
mkdir -- "$1"
cd -- "$1"
shasum -a256 "${inputs[@]}" >sources.sha256
cp "${inputs[@]}" .
sw_vers >host
xcodebuild -version >>host
# Only the two signed accumulator representations and their helpers.
awk '/^struct PFVolumeSum / {on=1} /^template<typename Fetch>/ {exit} on' lod.metal >accumulator.metal
grep -q '^inline float4 pf_packed_result(PFPlaneSum' accumulator.metal
for dest in iphoneos:ios26.0 iphonesimulator:ios26.0-simulator macosx:macosx27.0; do
    sdk=${dest%:*}
    triple=${dest#*:}
    for kind in words wide; do
        opts=()
        if test "$kind" = words; then opts=(-DPF_PLANE_WORDS=1); fi
        xcrun -sdk "$sdk" metal -std=metal4.0 -mtargetos="$triple" -O2 -Wall -Werror \
            -fno-fast-math -ffp-contract=off -Werror=date-time ${opts[@]+"${opts[@]}"} -c check.metal -o "$sdk.$kind.air"
        xcrun -sdk "$sdk" metallib "$sdk.$kind.air" -o "$sdk.$kind.metallib"
    done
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
    ./probe >"result-$v.txt" 2>"device-$v.log" || {
        tail -12 "device-$v.log" >&2
        tail -12 "result-$v.txt" >&2
        exit 1
    }
    if grep -Ei 'validation (error|failed)|MTLCommandBufferErrorDomain|failed assertion|Invalid Metal usage|shader validation error|access out of bounds' "device-$v.log"; then
        exit 1
    fi
    test "$(grep -Ec '^library=macosx\.(words|wide)\.metallib rows=131072 visits=522052 eligible=85935 strict_errors=0$' "result-$v.txt")" = 2
    test "$(grep -c '^boundary=1 expected=4659d586 unchecked=4659d584$' "result-$v.txt")" = 2
    test "$(grep -c '^boundary=2 expected=46a449b8 unchecked=46a449b7$' "result-$v.txt")" = 2
done
if grep -Eq 'Metal (API|GPU) Validation Enabled' device-0.log; then exit 1; fi
grep -q 'Metal API Validation Enabled' device-1.log
grep -q 'Metal GPU Validation Enabled' device-1.log
diff -u result-0.txt result-1.txt
shasum -a256 --quiet -c inputs.sha256
shasum -a256 --quiet -c sources.sha256
shasum -a256 inputs.sha256 sources.sha256 result-*.txt device-*.log >verified.sha256
cat result-0.txt
