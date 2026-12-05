#!/bin/bash
# Rebuild the authored probes, translate original Vulkan-Samples words, then
# exercise only the resulting offline libraries and interfaces on Metal 4.
set -euo pipefail
if [[ $# -ne 3 ]]; then
    echo "usage: $0 VULKAN_SAMPLES_SHADERS GLSLC SPIRV_VAL" >&2
    exit 2
fi
shaders=$(cd "$1" && pwd -P)
glslc=$(command -v "$2")
validator=$(command -v "$3")
case "$glslc" in /*) ;; *) glslc=$PWD/$glslc ;; esac
case "$validator" in /*) ;; *) validator=$PWD/$validator ;; esac
here=$(cd "$(dirname "$0")" && pwd -P)
cd "$here/../../../.."
mkdir -p out/vulkan-ray
work=$(mktemp -d "$PWD/out/vulkan-ray/check.XXXXXX")
echo "Evidence will be in $work"
mkdir -p "$work"/{authored,build,replay,missing,empty,home,tmp,cache}
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export TMPDIR="$work/tmp/" CLANG_MODULE_CACHE_PATH="$work/cache/clang"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
target=aarch64-apple-darwin
cargo test --locked -p dxil-metal --lib --target "$target" -- vulkan_shader::program::ray --test-threads=1
cargo build --locked -p dxil-metal --example vulkan_ray --target "$target"
driver="$CARGO_TARGET_DIR/$target/debug/examples/vulkan_ray"
"$validator" --version > "$work/validator.txt"
"$glslc" --version > "$work/glslc.txt"
xcrun --sdk macosx metal --version > "$work/metal.txt" 2>&1
for src in "$here"/fixtures/*; do
    "$glslc" --target-env=vulkan1.2 "$src" -o "$work/authored/${src##*/}.spv"
done
"$driver" authored "$work/authored" "$work/build" "$validator" | tee "$work/authored.log"
"$driver" samples "$shaders" "$work/build" "$validator" | tee "$work/samples.log"

# The production toolchain returns library bytes. Also inspect offline Metal
# diagnostics with the same target and math settings, promoting warnings.
for source in "$work"/build/*.metal; do
    xcrun --sdk macosx metal -std=metal4.0 -mtargetos=macosx26.0 -O2 \
        -fno-fast-math -ffp-contract=off -Wno-unused-variable -Werror \
        -c "$source" -o "$work/tmp/check.air"
done

cp "$work"/build/*.{json,metallib} "$work/replay/"
cp "$work/build/probe-box.json" "$work/missing/"
cp "$driver" "$work/replay/"
# Process-local restrictions only. Device pipeline compilation from the
# supplied library still runs through Apple's normal Metal service.
cat > "$work/replay.sb" <<'PROFILE'
(version 1)
(allow default)
(deny process-exec (regex #"/(xcrun|metal|metallib|glslc|spirv-val|dxc|dxil-metald)$"))
(deny file-read*
    (subpath (param "BUILD"))
    (subpath (param "SHADERS"))
    (regex #"\.(metal|spv|air)$")
    (regex #"/lib(metalirconverter|dxilconv)\.dylib$"))
PROFILE
cd "$work/replay"
isolated() {
    env -i HOME="$work/home" CFFIXED_USER_HOME="$work/home" TMPDIR="$work/tmp/" \
        XDG_CACHE_HOME="$work/home/cache" PATH="$work/empty" \
        PORT_SHADER_BACKEND=cache-only PORT_SHADER_CACHE_FALLBACK=0 \
        MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
        /usr/bin/sandbox-exec -D "BUILD=$work/build" -D "SHADERS=$shaders" \
        -f "$work/replay.sb" "$@"
}
# Check the sandbox itself with a readable source and an installed tool.
if isolated /bin/cat "$work/build/probe-box.metal" > /dev/null 2>"$work/source-denied.log"; then
    echo "unexpected source access" >&2
    exit 1
fi
grep -q 'Operation not permitted' "$work/source-denied.log"
if isolated /usr/bin/xcrun --version >"$work/tool-denied.log" 2>&1; then
    echo "unexpected source tool access" >&2
    exit 1
fi
grep -q 'Operation not permitted' "$work/tool-denied.log"
isolated "$PWD/vulkan_ray" replay "$PWD" 2>"$work/metal.stderr" | tee "$work/readback.log"
grep -qx 'verified 52 libraries' "$work/readback.log"
grep -q 'Metal API Validation Enabled' "$work/metal.stderr"
grep -q 'Metal GPU Validation Enabled' "$work/metal.stderr"
awk '/Metal (API|GPU) Validation Enabled$/ {next} NF {print; bad=1} END {exit bad}' "$work/metal.stderr"
if isolated "$PWD/vulkan_ray" replay "$work/missing" >"$work/missing.log" 2>&1; then
    echo "unexpected success without a library" >&2
    exit 1
fi
grep -q 'offline ray library required for probe-box' "$work/missing.log"
echo "Verified the expected missing-library refusal. Evidence is in $work"
