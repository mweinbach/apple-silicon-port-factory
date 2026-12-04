# Native DXIL inline ray queries

Inline queries run inside an ordinary shader. The shared DXIL importer, verifier, optimizer and Metal emitter handle the original container. A query needs no ray generation function, shader table or state object. The native path leaves compiler selection and runtime feature advertisement unchanged.

## Scene bindings

- `dxil_metal::native_dxil::ResourceKind::AccelerationStructure` identifies an SRV of DXIL kind 16. DXC uses the raw SRV category in PSV0. The kind distinguishes the scene from a byte buffer. An SM 6.6 scene annotation must be exactly `(16, 0)`.
- `dxil_metal::native_dxil::ACCELERATION_STRUCTURE_MSL` declares `PFAccelerationStructure` for both inline queries and ray stages. The 64-byte D3D result header contains a Metal instance acceleration structure at byte zero and a device pointer at byte eight. The pointer addresses one hit-group contribution per instance. Index it by Metal instance ID, which is the D3D instance index. Metal user instance ID carries the separate D3D instance ID.
- A root SRV holds the header GPU address. A table or direct heap SRV stores the same address in word zero of the existing 24-byte slot, followed by two zero words. Address zero means a miss. The root image stays at buffer 2. Direct resource heaps use buffer 0.
- `Translation.access` and persisted `NativeBindings::Dxil` carry the read and its selection range. Use the shared table expression for indexed handles. A direct heap scene needs no metadata declaration. In that case the importer requires the heap flags, a checked annotation and an actual trace to justify the tier requirement.
- `ResourceAccess::check_descriptor` checks the slot encoding. Command recording requires a provable range. The D3D queue checks the live bindings at submission, including every candidate in that range. A nonzero address must be a 256-byte aligned live TLAS. The runtime keeps the header, contributions and Metal structures resident. An unprovable binding elsewhere in the same shader can still prevent dispatch.
- Loading a native library that reads a scene requires Metal ray tracing support on the destination. Render stages also require `supportsRaytracingFromRender`. Hardware tests below cover compute, vertex and pixel. Linked stage paths retain their own limits.

Stage integrations that call the common body emitter directly must run the shared verifier, include `ray_query::preamble` for each input shader, and supply its root and heap parameters, or decline queries. The regular `emit::source` path already includes the guarded declarations. Resolve a handle through `plan.access`, since several selectors may use the same declared resource.

## Traversal semantics

The [DXIL operations](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst) here are 178 through 212 and 214 through 215. Opcode 213 belongs to a ray stage. The verifier checks the shader model, tier requirements, signatures, operands, kind, constant flags, indices and initialization across branches and loops. A query allocation is opaque despite its i32 spelling. Escaped or merged query identities decline translation. The optimizer must preserve the order and identity of the calls, including an unused `Proceed` result.

Each allocation owns a function-local Metal `intersection_query` and companion state. A new trace resets the state and can select another scene. The effective flags are the union of the template and trace flags. Only the low eight instance-mask bits participate. The initial committed distance is the upper bound. Abort preserves committed data and further advances return false. Matrix reads map DXIL row and column to Metal column and row.

The [DXR traversal rules](https://microsoft.github.io/DirectX-Specs/d3d/Raytracing.html#rayquery-intrinsics) permit different traversal orders. Triangle intersections use an open interval. Procedural commits can equal either endpoint, including a previous commit. The emitter uses the following order.

1. Search triangles on the original interval. Metal handles automatic opaque hits and explicit nonopaque commits. On M3 Ultra, combining a dynamic force-opaque override with Metal bounding-box culling lost triangle hits. For that combination the shader discards box candidates in the triangle pass.
2. If procedural traversal is enabled and still needed, save the committed triangle before reusing the query. Search boxes on an outward-rounded interval. A stationary point uses a short nonzero search segment and reports the original object ray direction. DXR permits extra box candidates. The caller tests actual intersections against the original ray and current committed distance.
3. Store procedural commits in shader state without shrinking Metal's interval. This preserves equal-distance candidates. A first-hit request ends traversal on acceptance. Statically skipping procedural geometry removes the box search.

Callers must supply legal dynamic DXR 1.1 flags, in-range matrix rows and valid hit-kind accesses. For constant inputs the verifier rejects contradictory flags, invalid extents, NaNs and infinite origin or direction components. Dynamic coordinates must be finite and geometry must be representable by [Metal](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf). Positive infinity is allowed as an extent. Variable vector components and matrix columns, newer query flags, opacity micromaps, cluster queries and triangle-position fetches are outside this implementation.

## Reproduce the authored tests

Run in a fresh cache on a ray-tracing Metal 4 Mac with the Metal tools. The reference run needs the Metal Shader Converter. The cross-build test also needs the iPhoneOS SDK.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
mkdir -p "$CARGO_TARGET_DIR"
work=$(mktemp -d "$CARGO_TARGET_DIR/query.XXXXXX")
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_BACKEND=inprocess
target=aarch64-apple-darwin
cargo test -p dxil-metal --target "$target" --lib -- native_dxil::ray_query --test-threads=1
cargo test -p dxil-metal --target "$target" --test native_rayquery_manifest -- link_authored_query_targets --ignored --test-threads=1
PORT_SHADER_COMPILER=msc cargo test -p d3d12-metal --target "$target" --test gpu_rayquery -- --test-threads=1 --nocapture
export PORT_SHADER_COMPILER=native METAL_IRCONVERTER_DYLIB="$work/missing"
cargo test -p d3d12-metal --target "$target" --test gpu_rayquery -- --test-threads=1 --nocapture
export PORT_SHADER_BACKEND=cache-only
export PORT_SHADER_FINGERPRINT=$(basename "$PORT_SHADER_CACHE"/pf2-native-*)
export PORT_PSO_CACHE="$work/replay-pso"
cargo test -p d3d12-metal --target "$target" --test gpu_rayquery -- --test-threads=1 --nocapture
```

For the stricter replay check, build the test with `cargo test -p d3d12-metal --target "$target" --test gpu_rayquery --no-run` and run the printed executable with `--test-threads=1 --nocapture`. Add `PATH=/nonexistent PORT_SHADERD="$work/missing"` to the cache-only environment for that invocation. Use the same executable and namespace for both runs. Pointing `PORT_SHADER_CACHE` at an empty directory should then fail with a cache miss.

The native tests require the device and assert the producer. The SM 6.5 cases include direct Metal binding, D3D construction, clone, compaction, refit, inactive instances and vertex/pixel readback. The SM 6.6 state fixture covers every supported opcode. A CPU oracle checks complete records against both legal orders for overlapping candidates, including unwritten rows. Cases cover masks, winding, opacity, transforms and inverses, endpoint rules, null bindings, multiple live queries and retracing.

The six authored shaders linked with and without the shared optimizer for macOS 26 and iPhoneOS 26, giving 24 libraries. The following platform checks passed. Device execution was tested on macOS only.

```sh
cargo check -p dxil-metal --lib --no-default-features --target aarch64-apple-darwin
cargo check -p dxil-metal --lib --no-default-features --target aarch64-apple-ios
cargo check -p d3d12-metal --lib --test gpu_rayquery --target aarch64-apple-ios
```

On M3 Ultra with Metal validation, native execution and cache-only replay passed all 71 cases with three root/table configurations. Metal Shader Converter 4.0.1 passed the 58 shared cases. To reproduce the reference differences, set `PORT_TEST_RAY_QUERY_BOUNDARIES=1` on the reference command above. This diagnostic applies the same assertions to all 13 additional inclusive and stationary cases. It failed on 11 of those cases with a non-null table, yielding 22 mismatched records. Native always runs the extra cases.

The indexed fixtures select distinct TLASes and a null slot within a threadgroup. Submission controls reject a BLAS through either root or table and reject a volatile heap entry changed after recording. Repairing the entry permits the original list. Regenerate the authored DXIL with `crates/dxil-metal/tools/build_fixtures.sh` and local DXC.

## Audit external recordings

Set `PORT_RAY_QUERY_MANIFEST` to an existing read-only Tier-1 manifest directory. Keep the isolated output caches above. Run the pipeline test in process first. A later cache-only run can reuse that namespace.

```sh
export PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=native
cargo test -p dxil-metal --target "$target" --test native_rayquery_manifest \
  -- replay_recorded_inline_compute_requests --ignored --test-threads=1 --nocapture
cargo test -p d3d12-metal --target "$target" --test gpu_rayquery \
  -- recorded_compute_pipelines --ignored --test-threads=1 --nocapture
export PORT_SHADER_BACKEND=cache-only PORT_PSO_CACHE="$work/recorded-replay-pso"
export PORT_SHADER_FINGERPRINT=$(basename "$PORT_SHADER_CACHE"/pf2-native-*)
cargo test -p d3d12-metal --target "$target" --test gpu_rayquery \
  -- recorded_compute_pipelines --ignored --test-threads=1 --nocapture
```

The first test reads the original entries, roots and options, selects Tier 1.1 compute requests and links successful translations. It counts project fixtures separately, reports capability declines and counts linked queries with unbounded accesses. The second test creates device pipelines for distinct shader/root pairs when the recorded translation equals the production compute recipe. On replay it still compares those CPU translations before loading the cached library and creating the device pipeline. Neither test dispatches arbitrary recorded shaders. Shader manifests lack the scene and dispatch resources.

## Measured scope

The two portable collections available during development contained no inline queries. A separate local recording contained 173 external Tier 1.1 compute requests and one project fixture. With the shared compiler at `970ea503` plus these changes, 89 external requests linked, covering 84 of 165 distinct external shaders. Of the remaining requests, 74 declined on coherent, counter or raster-ordered UAV properties and 10 on potentially live undefined phi operands. No external DXIL is included here.

On M3 Ultra, all 89 linked external requests matched the runtime recipe and produced 84 distinct shader/root pipelines. The project fixture added one more pipeline. Replaying the same executable with the converter and command-line tools unavailable created all 85 device pipelines from cached libraries and reproduced the checked bindings. The separate empty-cache control on the authored indexed shader failed with a cache miss.

### Dispatch admission

All 89 linked external requests still contain an unbounded raw-buffer selection. The runtime requires a finite proven range for every accessed binding, including those unrelated to the scene. Even a fully populated heap cannot prove the value of an index read from a buffer. None of these requests meets that requirement.

For one original shadow shader, an independent Metal 4 dispatch on M3 Ultra used the production native pipeline, recorded root and hand-checked synthetic inputs that cannot reach the material array reads. The reference path used a D3D command list. Each matched all 1,024 expected R8 pixels. Opaque and explicitly committed hits each blocked half a 16 by 16 image. Rejection and mask mismatch left all pixels lit. The strict native D3D command list rejected the same shader at dispatch recording. This comparison covers the controlled inputs only.
