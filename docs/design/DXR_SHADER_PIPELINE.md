# DXR state capture and replay

The current full DXR producer is **`msc-reference`**. It translates DXIL on a build host. A player with the resulting libraries can rebuild the linked Metal pipeline for its own GPU and OS without the converter. An archive-only verification pass also forbids new device pipeline builds.

Inline `RayQuery` in a compute or graphics shader stays on the ordinary stage path. The [D3D12 shim](../../crates/win32-rt/src/d3d12/pso.rs) sends both `CreateStateObject` and `AddToStateObject` through `StateObject::new`. Full `DispatchRays` states use [the ray linker](../../crates/d3d12-metal/src/rt/link.rs). Both paths can use acceleration structures.

## What gets captured

[State creation](../../crates/d3d12-metal/src/rt/pipeline.rs) resolves libraries, aliases, collections and root associations. A collection can be assembled without conversion. Each successfully created executable state, including an addition to an earlier state, records its complete resolved graph when PSO recording is enabled. `PsoManifestWriter::record_raytracing(&StateObjectDesc)` also records a resolved description offline.

The [portable codec](../../crates/dxil-metal/src/pso_manifest/ray.rs) adds `PsoRecipe::Raytracing` as kind 8 in the existing `records.p2m` frame. Older recipe kinds retain their original bytes. The portable state describes the inputs so a future producer can build its own artifacts. Producer identity enters the artifact and device keys. The ray payload has its own version and specialization tag. Upgrade readers before giving them a mixed manifest. An old reader can stop at the first unknown kind. Strict verification rejects an incomplete or undecodable tail.

| Identity | Inputs |
| --- | --- |
| Portable recipe | State type, flags, node mask, shader and pipeline configs, global and local roots, per-export associations, public names, original entries, stages, library hashes, hit groups, imports and specialization policy |
| Visible export | Existing standalone request key, including original code, entry, roots, options, lowering revisions and compiler fingerprint |
| Fused export | Separate tagged intersection and any-hit requests, each with its own code and entry, plus producer and fusion schema |
| Generated helper | Producer, fingerprint, role, effective target and compiler options, including the complete ray configuration |
| Linked pipeline | Portable key, producer, fingerprint, ordered shader keys, hashes of the actual libraries, reflected function names and stages, effective function constants and named function-table slots |

Names have deterministic order. The only recipe blobs are original DXIL containers and canonical RTS0 root descriptions. [The capture code](../../crates/d3d12-metal/src/rt/recipe.rs) excludes raw subobject pointers, GPU addresses, Metal handles, dispatch dimensions and application shader table contents. Replay recreates visible and intersection tables and the local sampler addresses in shader identifiers. Applications still supply their live shader binding tables, local argument values, resources and acceleration structures. A recipe can recreate a pipeline but cannot replay a frame by itself.

The linker assigns slots in sorted export and group order for each resolved state. It regenerates identifiers for that state. Capture does not add support for retaining an old shader table across a state addition that changes slot numbering.

The indirect link uses full read and write masks for typed buffers and zero for other reflected specializations. A changed specialization, group mapping, producer or emitted library changes the device key. Warm coverage resolves the exact ray dependencies even when a logical manifest digest is already marked warm. It uses the device key index when available. If a loaded archive lacks an index, as with an offline `metal-tt` archive, the linker can check the actual descriptor with compilation disabled. This check can load Metal libraries and the pipeline. It skips dispatch table allocation. Strict verification clears the in-memory shader cache and reopens device archives.

## Production paths and policy

- [`dxil_metal::ray::ReferenceCompiler`](../../crates/dxil-metal/src/ray.rs) resolves the entire group against one exact namespace. Ordinary exports also participate in `records.aw2m`. The fused function, dispatch kernel and both intersection wrappers live in the same checksummed `.aw2s` cache and are reproducible from the PSO recipe. Packaging must include those files even though they have no standalone request rows.
- MSC 4.0.1 requires both fused entries in one library and the same converter object for both inputs. The emitted name can have a numeric suffix. The linker uses the reflected spelling. Cross-library fusion, unknown or incorrectly typed imports, ambiguous ray entry names and conflicting explicit local roots produce diagnostics.
- The supported state model uses one global root and uniform shader and pipeline configs. An explicit global root takes precedence. Otherwise the linker resolves a common embedded global root from RTS0 or RDAT. Other RDAT subobjects, named DXIL subobject associations, different per-export global roots and differing configs are unsupported. Local roots can vary by export and group. The codec checks the [DXR configuration limits and association rules](https://microsoft.github.io/DirectX-Specs/d3d/Raytracing.html), including the 32-byte hit attribute limit and maximum trace depth of 31.
- The default and `PORT_SHADER_COMPILER=msc` use the reference path. `prefer-native` keeps this linked group together on the reference path. The ray linker rejects `native` before consulting reference hits. Direct conversion, intrinsic gathering, synthesis and fusion also check policy. Standalone requests and inline queries rely on the general shader pipeline for policy on cache hits and worker selection. The raw conversion guard also recognizes the inline ray tracing SFI0 flag. The observable `RaytracingPipeline` fields are `recipe_key`, `cache_key`, `producer`, `compiler_fingerprint` and `shader_keys`. The last lists dispatch, triangle and procedural helpers followed by the visible slots in order.
- `ReferenceCompiler::{visible, combined, helper}` return cached `Arc<CompiledShader>` values. `ray::combined_key` and `RayHelper::cache_key` expose the additional keys. The historical untyped cache format carries the producer through the selected MSC namespace. The linked pipeline labels the whole group explicitly. A reader with per-artifact producer metadata must also require compatible reference provenance for every member, including generated helpers.
- With `PORT_SHADER_BACKEND=helper`, ordinary exports can run in the worker. Fusion and synthesis on a miss require an in-process converter matching the selected build identity. The worker protocol is unchanged. `cache-only` forbids these conversions. A missing ray artifact reports its key and requires rebuilding the captured recipe. A cache-only miss cannot persist a negative conversion result.
- [Acceleration-structure utilities](../../crates/d3d12-metal/src/rt/kernels.rs) are authored MSL. New offline utility libraries include instance conversion, header writes and copies. Device prewarm prepares their three dispatch descriptors. A partial utility set fails. A legacy utility library containing none can still use local source compilation with a diagnostic on first use. Utility prewarm counts only the descriptors it actually prepares. Archive-only use requires the bundled kernels. Unpackaged development retains on-demand MSL compilation.
- Older standalone ray exports can still be read with their original MSC request keys. Existing captures without ray recipes cannot reconstruct an unrecorded group or its helpers. Recapture the executable state on a conversion host. Portable libraries still require a compatible Metal target. Keep device archives local.

## Reproduce

On a conversion host with Metal ray tracing, use a private directory. The tests build synthetic scenes and compare GPU output, including triangle any-hit, collection growth, inline queries and two procedural states that differ only in their any-hit import. A fresh-process test rebuilds from recipes alone, exercises cache-only cold and warm paths, and tests missing, damaged and forbidden artifacts. With the offline Metal toolchain it also seals a temporary resource inventory and runs the full procedural dispatch under archive-only lookup. The test exercises the legacy utility fallback and rejects an incomplete set. It does not sign or launch a game.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4 MTL_DEBUG_LAYER=1
scratch=$(mktemp -d)
export PORT_SHADER_COMPILER=msc PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$scratch/shaders" PORT_SHADER_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST="$scratch/requests"
export PORT_PSO_CACHE="$scratch/device" PORT_PSO_MANIFEST="$scratch/recipes"

cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- ray:: --test-threads=1
cargo test -p d3d12-metal --lib --target aarch64-apple-darwin -- 'rt::' --test-threads=1
cargo test -p d3d12-metal --target aarch64-apple-darwin \
  --test gpu_dispatch_rays --test gpu_rayquery -- --skip shipped_game --test-threads=1 --nocapture
cargo opsdb -- pso-prewarm --pso-manifest "$scratch/recipes" --inspect --verify-blobs --json
```

To rebuild from just the PSO manifest and verify in a fresh process, keep fallback disabled. To exercise the worker for ordinary exports, build `dxil-metald`, set `PORT_SHADER_BACKEND=helper` and point `PORT_SHADERD` at that executable for the rebuild. The first command that uses the new device directory can compile local pipelines. The final command must report archive hits and zero new conversions or pipeline builds.

```sh
cargo runner-build
runner="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/port-runner"
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_CACHE="$scratch/rebuilt" PORT_PSO_CACHE="$scratch/build-device"
"$runner" --pso-manifest "$scratch/recipes" --prewarm-shaders --prewarm-jobs 1 --json
export PORT_SHADER_BACKEND=cache-only PORT_PSO_CACHE="$scratch/new-device"
"$runner" --pso-manifest "$scratch/recipes" --prewarm-shaders --prewarm-jobs 1 --json
"$runner" --pso-manifest "$scratch/recipes" --verify-pso-cache --prewarm-jobs 1 --json
```

Check the logs for skips on machines without ray tracing, MSC or the offline Metal toolchain. The authored procedural HLSL fixture includes its DXC regeneration command. A hit must return `0x80111141` and the rejection variant must return `0xdeadbeef`. Both must preserve the adjacent guard words.

For the optional installed-input test, first point `AW2_GAME_DIR` at an owned installation and use fresh directories with recording enabled. Run the following command on a conversion host. Repeat with the same shader cache, a fresh device cache, both manifests disabled and `PORT_SHADER_BACKEND=cache-only`. It constructs sample states from real libraries, checks hit-group identifiers and builds compute pipelines. It supplies no evidence about full game dispatch, frame parity or performance.

```sh
cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_dispatch_rays \
  -- shipped_game --test-threads=1 --nocapture
```

For offline device code, the [package builder](../../crates/port-factory/src/steam_library/precompiled.rs) uses `PORT_METAL_PIPELINE_EXPORT` on the build host to capture file-backed library references and the real linked descriptors. The `steam-convert --precompiled-shaders --native-pipelines host` packaging option runs `metal-tt` for the host architecture. On a matching machine, run the packaged runner with `--verify-pso-cache --prewarm-jobs 1 --json` in a fresh home to check direct archive coverage. The portable-only path needs its initial local prewarm first.

## Evidence boundaries

A Metal-validated run on an M3 Ultra with MSC 4.0.1 rebuilt the two procedural states from three blobs. It produced eight libraries, then reused them in fresh processes. The sealed test exercised 71 runtime utility descriptors and both ray pipelines with zero new builds on the warm pass. Separate host-only `metal-tt` archives covered the five fixture states plus one inline query pipeline, and the 19 installed sample states plus 28 compute pipelines. Both also covered the 71 utility descriptors. Both procedural variants dispatched correctly from the host archive with converter access blocked. These tests used temporary resource inventories on one GPU and OS. A device archive compiled from these libraries still contains reference code.

Two captures of the installed sample produced byte-identical request and recipe trees, and all 113 Metal libraries matched byte for byte. Twelve ordinary compute cache entries differed in the converter's JSON `ResourceCount` and the consequent checksum. Portable graph determinism does not imply identical complete bundle bytes.

## Independent lowering still required

A native producer needs DXIL library and inline query import, stage and resource reflection, lowering for query traversal, trace and callable control flow, payloads, attributes, intersection reporting and hit decisions. It must implement global and local bindings, shader-table addressing, the dispatch and intersection wrappers, group linking and function-table ABI together. It also needs independent target identities, optimization passes with differential GPU evidence, and explicit handling of unsupported intrinsics and association forms. Reusing an MSC library from disk supplies reference output only.
