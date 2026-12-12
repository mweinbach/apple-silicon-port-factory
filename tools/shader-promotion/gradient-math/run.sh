#!/bin/bash
# Standalone readback test. Keep the executable, libraries and logs together.
set -euo pipefail
if [[ "$#" != 1 || -z "$1" ]]; then
    echo "usage: bash $0 NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
src=$(cd "$(dirname "$0")" && pwd -P)
math=$(cd "$src/../../../crates/dxil-metal/src/native_dxil/texture" && pwd -P)
inputs=("$math"/{lod.rs,ellipse.metal,ellipse_bounded.metal,lod.metal,line_blends.metal,square.metal} "$math/../math.rs"
        "$src"/{axes.metal,blends.metal,squares.metal,scales.metal,quarters.metal,roots.metal,gaps.metal,main.mm,run.sh})
umask 077
mkdir -- "$1"
cd -- "$1"
shasum -a256 "${inputs[@]}" >control.sha256
cp "${inputs[@]}" .
# These probes exercise both variants of the emitter. Fail on template drift.
for literal in 'PFSquarePlan{{float2(0), 0.0f, 129, 128}}' \
               '"fp.span * 0.25f"' '"(fp.span / 2.0f) * 0.5f"' \
               '"span * 0.25f"' '"(span / 2.0f) * 0.5f"'; do
    test "$(grep -Fc -- "$literal" lod.rs)" = 1
done
sed 's/float d = length(float2(a - c, b));/float d = sqrt(dot(float2(a - c, b), float2(a - c, b)));/' ellipse.metal >negative.metal
if cmp -s ellipse.metal negative.metal; then
    echo "Could not construct negative control" >&2
    exit 2
fi
echo 'template<typename T>' >weighted.metal
sed -n '/^inline T pf_weighted(/,/^}/p' lod.metal >>weighted.metal
test "$(grep -c '^inline T pf_weighted(' weighted.metal)" = 1
sed -n '/^inline float pf_max(float a, float b)/p' math.rs >original.metal
sed -n '/^struct PFFootprint {/,/^template<typename Fetch>/{ /^template<typename Fetch>/!p; }' lod.metal >>original.metal
test "$(grep -c '^inline PFFootprint pf_footprint(' original.metal)" = 1
test "$(grep -c '^inline float pf_max(' original.metal)" = 1
sed -n '/^inline int pf_root_ceiling(/,/^}/p' square.metal >root_ceiling.metal
test "$(grep -c '^inline int pf_root_ceiling(' root_ceiling.metal)" = 1
test "$(grep -Fc 'int ceil_log = pf_root_ceiling(eig.major2);' square.metal)" = 1
sw_vers >host
xcodebuild -version >>host
sed -n '/^        float2 gap = float2(a - c, b);$/,/^        if (d != 0.0f) {$/p' ellipse_bounded.metal |
    sed '1d;$d' >emitted_gap.metal
test "$(grep -Fc 'float gap2 = dot(gap, gap);' emitted_gap.metal)" = 1
test "$(grep -Fc 'd = sqrt(dot(wide, wide)) * 0x1p-64f;' emitted_gap.metal)" = 1
for part in axes blends squares scales quarters roots gaps; do
    xcrun --sdk macosx metal -std=metal4.0 -mtargetos=macosx26.0 -O2 -Wall -Werror \
        -fno-fast-math -ffp-contract=off -c "$part.metal" -o "$part.air"
done
xcrun --sdk macosx metal -std=metal4.0 -mtargetos=macosx26.0 -O2 -Wall -Werror \
    -fno-fast-math -ffp-contract=off -DPF_SCALED_LINE -Dcheck_squares=check_scaled_squares \
    -c squares.metal -o scaled.air
xcrun --sdk macosx metal -std=metal4.0 -mtargetos=macosx26.0 -O2 -Wall -Werror \
    -fno-fast-math -ffp-contract=off -DPF_SCALED_LINE -DPF_ZERO_LINE -Dcheck_squares=check_zero_squares \
    -c squares.metal -o zero.air
xcrun --sdk macosx metallib axes.air blends.air squares.air scaled.air zero.air scales.air quarters.air roots.air gaps.air -o probe.metallib
xcrun --sdk macosx clang++ -std=c++20 -mmacosx-version-min=26.0 -O2 \
    -Wall -Wextra -Werror -fobjc-arc -framework Metal -framework Foundation main.mm -o probe
xcrun metal-objdump --metallib --disassemble probe.metallib >probe.ll
grep -q '^define void @check_axes(' probe.ll
grep -q '^define void @check_blends(' probe.ll
grep -q '^define void @check_squares(' probe.ll
grep -q '^define void @check_scaled_squares(' probe.ll
grep -q '^define void @check_zero_squares(' probe.ll
grep -q '^define void @check_quarters(' probe.ll
grep -q '^define void @check_scales(' probe.ll
grep -q '^define void @check_roots(' probe.ll
grep -q '^define void @check_gaps(' probe.ll
grep -q 'call .*@air.dot.v2f32(' probe.ll
sed -n '/^define .*original_ceiling.*{[[:space:]]*$/,/^}/p' probe.ll >root-reference.ll
grep -q 'call .*@air.sqrt.f32(' root-reference.ll
grep -q 'fdiv <4 x float>' probe.ll
grep -q 'call .*@air.ldexp' probe.ll
grep -q 'call .*@air.rsqrt.f32(' probe.ll
grep -q 'call .*@air.fmax.v4f32(' probe.ll
grep -q 'call .*@air.fmin.v4f32(' probe.ll
grep -q 'call .*@air.simd_sum' probe.ll
shasum -a256 probe.ll root-reference.ll host main.mm run.sh math.rs lod.rs control.sha256 *.metal probe *.air probe.metallib >inputs.sha256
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
