#!/bin/bash
# Standalone readback test. Keep the executable, libraries and logs together.
set -euo pipefail
if [[ "$#" != 1 || -z "$1" ]]; then
    echo "usage: bash $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(cd "$(dirname "$0")" && pwd -P)
math="$src/../../../crates/dxil-metal/src/native_dxil/math.rs"
compact="$(dirname "$math")/compact_ftou.metal"
test -s "$math" && test -s "$compact"
umask 077
mkdir -- "$1"
cd -- "$1"
cp "$src"/{probe.metal,main.mm,run.sh} .
sed -n '/^inline float pf_m[a-z]*(float a, float b)/p' "$math" >control.metal
test "$(wc -l <control.metal)" -eq 2
# Copy both existing helpers, changing only their function names.
sed -n '/^const CHECKED: .*inline uint pf_ftou(float x) {/,/^}/p' "$math" |
    sed '1s/.*inline uint pf_ftou/inline uint checked_ftou/' >>control.metal
sed -n '/^inline uint pf_ftou(float x) {/,/^}/p' "$math" |
    sed '1s/pf_ftou/predicated_ftou/' >>control.metal
test "$(grep -c '^inline uint .*_ftou(float x) {' control.metal)" -eq 2
# Only compare the actual guarded and predicated forms used by this compiler.
test "$(grep -Fc '22 => format!("(isfinite({x}) ? fract({x}) : ({x} - {x}))")' "$math")" -eq 1
sed -n '/^inline float pf_fract(float x) {/,/^}/p' "$math" >>control.metal
test "$(grep -c '^inline float pf_fract(float x) {' control.metal)" -eq 1
cp "$compact" .
lod="$(dirname "$math")/texture/lod.rs"
for line in 'float l = min(last, pf_max(0.0f, pf_min(last, lod)));' \
            'float l = metal::fmax(0.0f, metal::fmin(last, lod));'; do
    test "$(grep -Fc "$line" "$lod")" -eq 1
    test "$(grep -Fc "$line" probe.metal)" -eq 1
done
emit="$(dirname "$math")/emit.rs"
test "$(grep -Fc 'format!("abs(metal::fmax(0.0f, {}))", v(1)?)' "$emit")" -eq 1
test "$(grep -Fc 'float floor = abs(metal::fmax(0.0f, x));' probe.metal)" -eq 1
shasum -a256 "$emit" "$math" "$compact" "$lod" >control.sha256
sw_vers >host
xcodebuild -version >>host
xcrun --sdk macosx metal -std=metal4.0 -mtargetos=macosx26.0 -O2 -Wall -Werror \
    -fno-fast-math -ffp-contract=off -c probe.metal -o probe.air
xcrun --sdk macosx metallib probe.air -o probe.metallib
xcrun --sdk macosx clang++ -std=c++20 -mmacosx-version-min=26.0 -O2 \
    -Wall -Wextra -Werror -fobjc-arc -framework Metal -framework Foundation main.mm -o probe
xcrun metal-objdump --metallib --disassemble probe.metallib >probe.ll
grep -q '^define void @check_words(' probe.ll
grep -q 'call .*@air.fmax.f32(' probe.ll
grep -q 'call .*@air.fmin.f32(' probe.ll
grep -q 'call .*@air.sqrt.f32(' probe.ll
grep -q 'call .*@air.fract.f32(' probe.ll
for fn in checked_fraction predicated_fraction floor_step integer_step bounded_fraction; do
    grep -q "call .*$fn" probe.ll
done
grep -q 'call .*ordered_extrema' probe.ll
grep -q 'call .*native_extrema' probe.ll
grep -q 'call .*@air.simd_sum' probe.ll
grep -q 'call .*@air.convert.u.i32.f.f32' probe.ll
shasum -a256 compact_ftou.metal probe.ll host main.mm run.sh control.sha256 control.metal probe probe.air probe.metal probe.metallib >inputs.sha256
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
grep -q 'Metal GPU Validation Enabled' 1.log
grep -q 'Metal API Validation Enabled' 1.log
diff -u <(sed "s/validation=1/validation=0/" 1.txt) 0.txt
shasum -a256 -c --quiet control.sha256
shasum -a256 -c --quiet inputs.sha256
shasum -a256 0.log 0.txt 1.log 1.txt inputs.sha256 >outputs.sha256
cat 0.txt
