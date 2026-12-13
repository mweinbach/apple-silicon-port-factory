#!/bin/bash
# Exercise Metal 4.1 block reads on a physical Metal device.
set -euo pipefail
if [[ "$#" != 1 || -z "$1" ]]; then
    echo "usage: bash $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(cd "$(dirname "$0")" && pwd -P)
inputs=("$src"/{main.mm,check.metal,run.sh})
umask 077
mkdir -- "$1"
cd -- "$1"
shasum -a256 "${inputs[@]}" >sources.sha256
cp "${inputs[@]}" .
sw_vers >host
xcodebuild -version >>host
xcrun -sdk macosx metal --version >>host
for dest in iphoneos:ios27.0 iphonesimulator:ios27.0-simulator macosx:macosx27.0; do
    sdk=${dest%:*}
    triple=${dest#*:}
    xcrun -sdk "$sdk" metal -std=metal4.1 -mtargetos="$triple" -O2 -Wall -Werror \
        -fno-fast-math -ffp-contract=off -Werror=date-time -c check.metal -o "$sdk.air"
    xcrun -sdk "$sdk" metallib "$sdk.air" -o "$sdk.metallib"
done
xcrun -sdk macosx clang++ -std=c++20 -O2 -mmacosx-version-min=27.0 -Wall -Werror \
    -fobjc-arc -framework Metal -framework Foundation main.mm -o probe
for fault in negative edge origin; do
    case "$fault" in
        negative) flag=DUPLICATE_NEIGHBOR ;;
        edge) flag=WRONG_BORDER ;;
        origin) flag=CLAMP_ORIGIN ;;
    esac
    mkdir "$fault"
    xcrun -sdk macosx metal -std=metal4.1 -mtargetos=macosx27.0 -O2 -Wall -Werror \
        -fno-fast-math -ffp-contract=off -Werror=date-time "-D$flag" \
        -c check.metal -o "$fault/broken.air"
    xcrun -sdk macosx metallib "$fault/broken.air" -o "$fault/macosx.metallib"
done
shasum -a256 host check.metal *.air *.metallib run.sh main.mm probe \
    {negative,edge,origin}/{broken.air,macosx.metallib} >inputs.sha256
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
    grep -qx 'bounds=25119936 cpu=11164416' "result-$v.txt"
    grep -qx 'rim=4317489 differing=0,0,0,0' "result-$v.txt"
    grep -qx 'views=261 stencils=784998 check=9419976 direct=1395552 upper=34362 faults=0' "result-$v.txt"
done
if grep -Eq 'Metal (API|GPU) Validation Enabled' device-0.log; then exit 1; fi
grep -q 'Metal API Validation Enabled' device-1.log
grep -q 'Metal GPU Validation Enabled' device-1.log
diff -u result-0.txt result-1.txt

# Introduce one error at a time. Each case must fail for the expected
# numerical reason while both forms of device validation remain active.
for fault in negative edge origin; do
    case "$fault" in
        negative) match='pair mismatch'; message='block reads' ;;
        edge) match='border mismatch'; message='border reads' ;;
        origin) match='origin mismatch'; message='inclusive coordinates' ;;
    esac
    status=0
    (cd "$fault" && ../probe 1) >"$fault/result.txt" 2>"$fault/device.log" || status=$?
    test "$status" = 2
    grep -q "^${match} " "$fault/device.log"
    grep -Fxq "$message (failed)" "$fault/device.log"
    grep -q 'Metal API Validation Enabled' "$fault/device.log"
    grep -q 'Metal GPU Validation Enabled' "$fault/device.log"
    if grep -Ei 'validation (error|failed)|MTLCommandBufferErrorDomain|failed assertion|Invalid Metal usage|shader validation error|access out of bounds' "$fault/device.log"; then
        exit 1
    fi
done
shasum -a256 --quiet -c inputs.sha256
shasum -a256 --quiet -c sources.sha256
shasum -a256 inputs.sha256 sources.sha256 result-*.txt device-*.log {negative,edge,origin}/{result.txt,device.log} >verified.sha256
cat result-0.txt
