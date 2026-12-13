#!/bin/bash
# Use a new evidence directory for each run. A driver can change precision.
set -euo pipefail
if [[ "$#" -lt 1 || "$#" -gt 2 || -z "$1" ]]; then
    echo "usage: bash $0 NEW_OUTPUT_DIRECTORY [--guarded|--hardware-clamp|--implicit-mip|--cells]" >&2
    exit 2
fi
mode=${2:---guarded}
case "$mode" in
    --guarded|--hardware-clamp|--implicit-mip|--cells) ;;
    *) echo "unknown comparison $mode" >&2; exit 2 ;;
esac
src=$(cd "$(dirname "$0")" && pwd -P)
source_file=check.metal
expected_rows=18
inputs=("$src"/{main.mm,cells.hpp,run.sh})
if [[ "$mode" == --cells ]]; then
    source_file=cells.metal
    expected_rows=4
    helpers="$src/../../../crates/dxil-metal/src/native_dxil/texture"
    inputs+=("$helpers"/{lod,rgb,rgb_split,cube,cube_centers}.metal)
fi
inputs+=("$src/$source_file")
umask 077
mkdir -- "$1"
cd -- "$1"
shasum -a256 "${inputs[@]}" >sources.sha256
cp "${inputs[@]}" .
if [[ "$mode" == --cells ]]; then
    # Extract the compiler's signed accumulator dependencies, as in plane-filter.
    awk '/^struct PFVolumeSum / {on=1} /^template<typename Fetch>/ {exit} on' lod.metal >accumulator.metal
    grep -q '^inline float4 pf_packed_thirds(PFPlaneSum' accumulator.metal
    # Alter only a follower's primary red tap, in a separate test copy.
    awk -v site='        first = as_type<float4>(simd_shuffle(as_type<uint4>(first), ushort(pf_owner)));' '
        { print }
        $0 == site { ++hits; print "        if (pf_owner != pf_lane) first.x *= 0.5f;" }
        END { if (hits != 1) exit 1 }
    ' cube_centers.metal >fault.metal
fi
sw_vers >host
xcodebuild -version >>host
xcrun -sdk macosx metal --version >>host
for dest in iphoneos:ios27.0 iphonesimulator:ios27.0-simulator macosx:macosx27.0; do
    sdk=${dest%:*}
    triple=${dest#*:}
    xcrun -sdk "$sdk" metal -std=metal4.1 -mtargetos="$triple" -O2 -Wall -Werror \
        -fno-fast-math -ffp-contract=off -Werror=date-time -c "$source_file" -o "$sdk.air"
    xcrun -sdk "$sdk" metallib "$sdk.air" -o "$sdk.metallib"
done
xcrun -sdk macosx clang++ -std=c++20 -O2 -mmacosx-version-min=27.0 -Wall -Werror \
    -fobjc-arc -framework Metal -framework Foundation main.mm -o probe
xcrun metal-objdump --metallib --disassemble macosx.metallib >probe.ll
grep -q 'call .*@air.block_read_texture_cube' probe.ll
if [[ "$mode" == --cells ]]; then
    grep -q 'call .*@air.simd_ballot' probe.ll
    grep -q 'call .*@air.simd_shuffle' probe.ll
fi
shasum -a256 probe.ll host *.metal *.air *.metallib run.sh main.mm cells.hpp probe >inputs.sha256
shasum -a256 --quiet -c sources.sha256
unset MTL_DEBUG_LAYER MTL_SHADER_VALIDATION MTL_SHADER_VALIDATION_REPORT_TO_STDERR
unset MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING MTL_SHADER_VALIDATION_ABORT_ON_FAULT
status=0
for v in 0 1; do
    if test "$v" = 1; then
        export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
        export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
    fi
    rc=0
    ./probe "$v" "$mode" >"result-$v.txt" 2>"device-$v.log" || rc=$?
    case "$rc" in
        0) grep -qx 'complete' "result-$v.txt" ;;
        3) status=3 ;;
        *) tail -12 "device-$v.log" >&2; exit "$rc" ;;
    esac
    if grep -Ei 'validation (error|failed)|MTLCommandBufferErrorDomain|failed assertion|Invalid Metal usage|shader validation error|access out of bounds' "device-$v.log"; then
        exit 1
    fi
    grep -q "^mode=$mode " "result-$v.txt"
    test "$(grep -c '^first=' "result-$v.txt")" = "$expected_rows"
done
if grep -Eq 'Metal (API|GPU) Validation Enabled' device-0.log; then exit 1; fi
grep -q 'Metal API Validation Enabled' device-1.log
grep -q 'Metal GPU Validation Enabled' device-1.log
diff -u result-0.txt result-1.txt
shasum -a256 --quiet -c inputs.sha256
shasum -a256 --quiet -c sources.sha256
shasum -a256 inputs.sha256 sources.sha256 result-*.txt device-*.log >readbacks.sha256
cat result-0.txt
if [[ "$status" != 0 ]]; then
    echo "$mode failed the CPU comparison" >&2
    exit "$status"
fi
shasum -a256 readbacks.sha256 >verified.sha256
