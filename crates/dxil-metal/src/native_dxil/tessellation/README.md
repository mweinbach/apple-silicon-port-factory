# Direct3D tessellation on Metal 4

## Linked execution

A native group starts with the original VS, HS and DS containers, and optionally
a GS and PS. The compiler reads the hull entry and patch function by LLVM
definition ID. Each gets its own value table, CFG checks, resource plan,
optimization and MSL body. Both use the same declarations and hull visibility.
A failure in either rejects the group. Diagnostics from the second body identify
the patch function. Its reads survive in hull reflection and submission checks,
including ranges selected by a dynamic index.

The importer cross-checks DXIL metadata, the packed input, output and patch
signatures, and PSV state. It tracks which output components are defined at
each return. A row index and a control point index are distinct. Dynamic reads
can select either, including an HS output read by the patch function. Constants
keep their original register, column and 32-bit representation across stages.
Only the fixed-function step receives clamped, rounded factors. DS can read
the original factors and arbitrary supported patch data alongside them.

* An object group handles one patch and instance. It calls a statically linked
  VS using the shared geometry vertex fetcher, including indexed draws, signed
  base vertex and instanced step rates. After synchronizing the input points,
  the lanes run one HS invocation per output point. A second barrier makes the
  results available to the single patch invocation. It writes the constants
  and the tessellation pattern into the payload and schedules the mesh grid.
* Without geometry, the default group handles up to eight primitives. The
  hull topology chooses the domain library's point, line or triangle entry.
  A pixel input of `SV_PrimitiveID` gets the original patch ID through the mesh
  primitive's `[[primitive_id]]`. Ordinary varyings use the shared semantic
  names and PS interpolation. The leading vertex supplies array and viewport
  indices. The Direct3D specification (§11.7.9) allows a repeatable choice of
  leading vertex. This implementation follows the CPU reference order. The
  reference converter picked a different legal corner in one flat-ID control.
* With geometry, the DS visible function supplies ordered packed rows to
  `pf_run_geometry`. The GS gets the original patch ID and its instance ID.
  If PS consumes a primitive ID, the GS must explicitly write it. There is one
  mesh group per GS invocation. Object groups partition these invocations
  into contiguous ranges of at most 1024. This also handles 8192 triangles
  per quad and multiple GS instances without dropping a tail.
* An adjacent primitive can reevaluate a DS point. A later GS batch can repeat
  VS, HS and patch work. The supported pre-raster operations must be independent
  of these repetitions. This costs extra work at high factors. No performance
  benefit for any application has been measured here.

### Entry points and bindings

Use `dxil_metal::native_dxil::tessellation::check_link` for original signature
and topology checks and `Link::validate` for the linked pre-raster artifacts.
The checks used for replay only need container tables and compiled reflection.
`stage_options` selects the explicit native pre-raster names.
`reference_options` retains the historical requests. `mesh_entry` selects
the non-GS raster entry by hull output topology. The visible domain function
can be linked from a separate geometry library.

In `d3d12_metal::metal::pipeline`, use `preflight_native_tessellation` to include
the actual layout and render state. Its result checks the complete artifact
group via `NativeTessellation::validate`. Use `TessellationRequests::new` with
the resolved blend state for each producer. `reference.variants(&native)`
provides the requests for mixed selection and `.mixed_key(recipe, fingerprint)`
on the normalized recipe. Original pixel options follow the shared fragment
path. There is no patch-specific PS entry. Live construction, PSO prewarm
and exact archive lookup use the same preparation code. A mixed group keeps
one producer family for every stage, including stage-in synthesis on the
reference path. A failed native link is an error. Cache-only replay checks the
original interfaces and artifacts without compiling missing stages.

| Metal buffer | Native linked contents |
| --- | --- |
| 0, 1 | Resource and sampler heaps |
| 2 | Shared root image with stage visibility applied during translation |
| 4 | Draw parameters, including index or vertex start and instance base |
| 5 | 24-byte runtime draw info, 32-bit index buffer length in bytes, 16-bit layer count and 16-bit viewport count |
| 6 | 31 runtime vertex buffer records and the shared `VertexFetch` layout |

If PS consumes an array or viewport index, both paths use the shared geometry
fragment entry and pass the original value as a flat varying. Raster selection
uses slice zero outside the active array and viewport zero outside the 16 D3D
slots. An in-range viewport slot without a bound viewport disables that
primitive. The domain mesh sets Metal's primitive cull flag. The linked GS
omits the primitive. See sections 15.8.1 and 15.15 of the specification below.
These bounds travel with each draw, including indirect draws. The native entry
names in `stage_options` distinguish this ABI from earlier artifacts.

For native GS draws the grid axes are batch, patch and instance. For indirect
draws the fixed batch count precedes the GPU-generated patch and instance
counts in the grid record. This preserves predication and zero-count draws
without a different indirect utility library. Both direct and indirect paths
record resource contracts for VS, both hull functions, DS, optional GS and PS.
The queue checks reachable descriptor ranges before submission. Successfully
linking a group does not prove that its descriptors or draw arguments are valid.

### Limits

* The native pre-raster inputs must be DXIL. The vertex fetch, geometry output,
  fragment and binding checks of the shared compiler also apply. A missing IA
  source, incompatible packed producer, mismatched patch size or incompatible
  GS primitive is an error. Native draws decline per-command indirect VB or IB
  changes when the renderer cannot validate those views.
* Control point counts can differ and range from 1 to 32. The default object payload
  reserves 960 rows for HS output points and 32 rows for patch constants.
  The output register span times the output point count must fit. The original
  packed signatures must link without silently shifting registers or lanes.
* The stage interface supports float32, sint32 and uint32, stream zero, checked
  factor shapes and the system semantics exercised here. Minimum precision
  signatures, dynamic output rows, additional functions and outputs that the
  verifier cannot prove complete on every return are declined. This includes
  some legal source programs.
* HS, patch and DS use the shared scalar, control flow and supported read
  operations. Explicit level-zero depth comparisons use the shared D32 and
  comparison sampler checks, including reads found only in the patch function.
  Group storage, execution barriers, writes, wave-dependent
  evaluation and unrecognized stage operations are declined. Direct heaps
  work across the linked group. The visible vertex and domain imports pass
  both heaps because the importing library can be reused with a different
  callee. Each body receives the heaps its plan reads. Standalone geometry
  helpers keep their existing signatures. A verified index from an immutable
  root word narrows the candidates for that command. Indirect patches to that
  word still require validation of the whole reachable interval.

### Compact native patches

The `d3d12-metal` feature `experimental-compact-tessellation` lets a mesh
group process up to 32 triangles. It applies only to direct triangle output
with at most four domain output fields and no geometry shader. The entire
hull output must fit in eight 16-byte rows. Count gaps and unused registers
in the producer stride, even when the domain shader reads fewer rows.

`Link::native_pair_options` selects both stage names together. They give
the 816-byte payload its own shader and pipeline cache keys. Before dispatch,
the linker checks both names, the reflected payload size and the group width.
Larger patches and other topologies use the full layout. To test both paths,
repeat the two `gpu_tessellation` commands below with fresh cache directories
and `--features experimental-compact-tessellation` before `--`.

## Fixed-function patterns

`pattern.metal` evaluates one ordered primitive at a time. The hull factors
determine edge counts, interpolation weights, the interior rings and a count
for the whole patch. The mesh stage can then request independent ranges of
primitives without building a device index buffer. Integer coordinates stay in
16.16 through edge reflection and triangle inset calculations. The third
triangle coordinate receives the remainder. Winding changes preserve the
leading vertex. The two isoline factors control density and detail separately.

For triangles and quads, the first strip uses each outside edge's own
subdivision count. With equal counts the two cut masks agree, so the steps
alternate except at the midpoint. For an edge with `n` segments, mask
`n / 2` contains the first `max(0, n / 2 - 1)` cuts in ruler order:
16, then 8 and 24, then 4, 12, 20 and 28, down to the odd positions.
The outside edge adds bit zero separately.

Each later strip loses two segments per side. Summing the triangle counts
through strip `m` gives `4m(a + b - 2m - 4)` for a quad with interior counts
`a` and `b`, or `6m(a - m - 2)` for a triangle with interior count `a`.
Five comparisons locate the last complete strip among at most 31. A
remaining ordinal beyond the strips uses the original centre rule.

The [Direct3D 11.3 functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
describes factor processing in sections 10.13 and 11.7. In particular power
of two preprocessing belongs in the source shader. The fixed-function step
uses integer partitioning for that mode. A nonpositive or NaN outer factor
culls the patch. The factors presented to the domain shader stay unchanged.

## Checking primitive order and coordinates

Run on a physical Metal 4 device from the workspace root.

```sh
MTL_DEBUG_LAYER=1 cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- \
  tessellation_pattern_against_d3d --ignored --test-threads=1 --nocapture
```

This dispatches the same MSL over 2,864 deterministic cases covering the three
domains, all four partition modes, points, isolines, both triangle windings,
mismatched edges, fixed-point ties, culling and maximum factors. It checks the
ordered stream of 2,769,529 primitives against a digest established with
Microsoft's CPU reference. To additionally compare every coordinate directly
and report the first discrepancy, download the separate reference into an
untracked directory and set `PORT_TESS_REFERENCE` for the same test.

```sh
mkdir -p out/reference
base=https://microsoft.github.io/DirectX-Specs/d3d/archive/images/d3d11
for f in tessellator.cpp tessellator.hpp; do
    curl -fsSL "$base/$f" -o "out/reference/$f"
done
xcrun clang++ -std=c++17 -fno-strict-aliasing -Iout/reference \
  crates/dxil-metal/tools/tessellation_reference.cpp -o out/reference/oracle
export PORT_TESS_REFERENCE="$PWD/out/reference/oracle"
```

The files used to establish the digest had these SHA-256 hashes.

```text
5b5db3d1f41e92b6ba3238811f81b1dd48306b2f8fae25f7910e6430d664b26b  tessellator.cpp
5043eaaab95b90d8f1bbf094c9c91a0a313b308c779ec1d23c208d80d94035a9  tessellator.hpp
```

The oracle is a standalone test executable. The compiler, cache and player
have no dependency on the reference sources or executable. This check covers
the tessellator independently of shader translation and rasterization.

## Linked tests

The original fixtures in `tests/fixtures/tessellation` have HLSL sources and a
rebuild script using `DXC_COMPILE` and `DXCOMPILER`. Tests read the original
containers and sign the renderer inputs. They cover separate hull and patch
definitions, packed constants, cross-stage mismatches, descriptor admission,
layer and viewport routing, interpolation, indices, base offsets, indirect
draws and the complete 8192-triangle quad. Invalid views in an indirect draw's
selectable interval must fail at submission even if an immutable direct
selector can exclude the same slot. A GS control transforms the
original patch ID, emits two instances and crosses a mesh batch boundary.
The power-of-two control runs all 32 control points and sums their depth
comparisons in the patch function. A second, incomplete patch would overwrite
the result if it ran. Changing a valid patch-only depth descriptor after
recording culls the whole patch. A color view in any depth slot or a regular
sampler in the comparison slot must fail before native submission.

From the workspace root, use private directories on a machine with Metal 4.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
export PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$(mktemp -d)" PORT_PSO_CACHE="$(mktemp -d)"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
cargo test -p dxil-metal --test native_dxil_tessellation --target aarch64-apple-darwin -- \
  --include-ignored --skip captured_tessellation --test-threads=1
cargo test -p d3d12-metal --test gpu_tessellation --target aarch64-apple-darwin -- \
  --include-ignored --test-threads=1
PORT_SHADER_BACKEND=cache-only cargo test -p d3d12-metal --test gpu_tessellation \
  --target aarch64-apple-darwin -- --include-ignored --test-threads=1
```

In ordinary mode, the archive test reopens all five pipelines from disk
without compiling. With Metal shader validation, it checks five in-memory
hits in the same cache and five misses after reopening. Instrumented pipelines
must never reach the disk archive.

Repeat with fresh directories and `PORT_SHADER_COMPILER=prefer-native` on a
machine with the reference compiler. The packed input test deliberately needs
MSC and verifies the entire selected group, rendered pixels and exact archive
reopen alongside native groups. A third layout with the same shaders has no
recorded decision and must miss during mixed replay. With multiple compiler
namespaces, pin the exact `PORT_SHADER_FINGERPRINT` for replay. The default
MSC controls run without `--include-ignored`. Set `PORT_TEST_TESS_IOS=1`
for offline iOS stage libraries in `original_stage_libraries`. This does
not exercise an iOS GPU.

### Optional private inputs

Set `PORT_TEST_TESS_MANIFEST` to an existing portable PSO manifest directory.
The following checks only read that input. Use strict native mode and private
output caches as above.

```sh
PORT_TEST_TESS_LIBRARIES=1 cargo test -p dxil-metal --test native_dxil_tessellation \
  --target aarch64-apple-darwin -- captured_tessellation --ignored --test-threads=1 --nocapture
cargo test -p d3d12-metal --test gpu_tessellation_capture --target aarch64-apple-darwin -- \
  --ignored --test-threads=1 --nocapture
```

The first counts signature matches and compiled stage/root pairs. The second
prewarms unchanged recipes, reopens the device archive and checks exact hits.
It also runs a separate diagnostic with only original pre-raster stages and
D32 output. Neither link count establishes draw correctness.

In strict native mode the archive test first runs translation to classify
the corpus, even when the subsequent prewarm runs cache-only. It lists
unsupported inputs and requires every selected group to link. To exercise
whole-group selection across the entire corpus, run the same archive test
with fresh directories and `PORT_SHADER_COMPILER=prefer-native` or `msc`.
Then repeat with the same directories and `PORT_SHADER_BACKEND=cache-only`.
These modes pass every recipe to prewarm. All modes read back the selected
stages through cache-only lookup, check the native contract or MSC provenance
for the whole group and report the split. A fresh local device archive can
compile PSOs from cached stage libraries. Its exact reopen must compile none.

For physical readback supply a **trusted external fixture** with legal synthetic
inputs for the selected shaders. Choose a mode by setting one directory variable.

* `PORT_TEST_TESS_DEPTH` uses the original VS, HS including its patch function,
  DS, optional GS and root. This diagnostic omits the original PS and uses D32.
* `PORT_TEST_TESS_ORIGINAL` retains every stage, blend state, sample mask, format
  and archive option in each original recipe. The probe accepts one sample,
  contiguous color targets and D32, D32S8 or D16. It compares **every byte** of
  every color target, including channels that must retain their clear values.
  Some captures mask out all color writes. For those recipes only the depth
  image demonstrates shader output.

Both modes use a synthetic 32×32 draw with no culling, depth clear 1, less
test with writes, stencil disabled, one indexed instance and no IA attributes.
The directory contains the following files.

| File | Contents |
| --- | --- |
| `recipes` | Whitespace-separated hexadecimal original recipe keys sharing this input and expected images |
| `indices.u16` | Little-endian control point indices for whole patches |
| `tables/P.constants` | Little-endian 32-bit root words starting at word zero of root parameter P |
| `tables/P.N.cbv` | Constant buffer bytes, a multiple of 256, at descriptor N of root table P |
| `tables/P.N.buffer` | 40-byte D3D12 buffer SRV description followed by buffer bytes |
| `tables/P.N.rgba`, `.line`, `.image` | Four little-endian float32 values for a 1×1 texture, a one-texel 1D texture or a constant 32×32 image |
| `tables/P.N.array`, `.cube`, `.volume` | One RGBA32F texel repeated across a 32×32 two-layer array, six single-texel cube faces or a 1×1×2 volume |
| `tables/P.N.cubes` | One RGBA32F texel repeated across both cubes of a two-cube array with single-texel faces |
| `tables/P.N.uint`, `.uarray` | Four little-endian uint32 values repeated across a 32×32 image or two-layer array |
| `tables/P.N.depth` | One float32 clear value in [0,1] for a 32×32 D32 attachment read through an R32_FLOAT SRV |
| `tables/P.N.sampler` | Empty file for a nearest clamp sampler |
| `tables/P.N.compare` | Empty file for a nearest clamp LESS_EQUAL comparison sampler |
| `depth.f32` | Independent expected depth, row-major little-endian float32 |
| `tolerance` | Nonnegative finite absolute depth tolerance in decimal |
| `colorN.raw` | Default original mode. Tightly packed expected bytes for color attachment N after a clear to four ones and the draw |

Use `heap` in place of P for directly indexed descriptors. These occupy the
prefix of each heap, followed by tables in parameter order. All referenced
resources and sampler objects must use valid slots and views. For `.array` and
`.uarray`, optionally prefix the texel with a little-endian 16-bit layer count
between 2 and 2048. The test uses normal submission checks.

When several original recipes share inputs but produce different colors, set
`PORT_TEST_TESS_COLOR_EXPECT` to the parent of per-recipe directories. Each
directory is the 32-digit lowercase hexadecimal recipe key and contains its
own `colorN.raw` files. Use independent expected images or record from MSC.
To record, supply `PORT_TEST_TESS_COLOR_RECORD` alone with an existing output
directory. Recording requires MSC provenance on every stage, at least one
color target and a fresh subdirectory name per recipe. It checks depth, writes
the packed color images and explicitly reports that color was left unchecked.
Then unset the recording variable and use the same parent as the expectation
directory to compare a separate run. Keep an independent check on the inputs
and coverage. Agreement between two renderers alone cannot establish that a
shader had defined inputs or that the original application used this state.

Depth comparison requires exact coverage, nonempty output and finite depths
in range, independently of tolerance. Set `PORT_TEST_TESS_DEPTH_DUMP` to a
**new** file for float32 depth readbacks in recipe order. Run once per mode
and producer with separate output files to compare directly.

```sh
# Set PORT_TEST_TESS_DEPTH or PORT_TEST_TESS_ORIGINAL first.
cargo test -p d3d12-metal --test gpu_tessellation --target aarch64-apple-darwin -- \
  tessellation_depth_only --test-threads=1 --nocapture
```

With neither directory set the test only exercises the repository's own
depth control. Private inputs, capture data and readbacks stay outside Git.

### Observed coverage

On an M3 Ultra with Metal validation, one of two private portable manifests
had no tessellation recipes. The other contained 97, including four vertex,
four hull and 34 domain programs. None used a GS. The repository controls
exercise the GS path separately.

Strict native linked 89 complete recipes. Six other recipes had a potentially
live undefined incoming pixel value. Two enabled blending that consumed
missing source alpha. Removing the original fragment and attachments for
the separate depth diagnostic gave 69 distinct pre-raster links across all
97 records. Both sets reopened from the device archive with zero compiles.
Mixed prewarm selected 89 complete native and eight complete MSC groups.
Mixed and MSC each reopened all 97 from their respective device archives.
The same splits and exact archive hits held in separate cache-only processes.

Synthetic draws exercised all 89 complete native recipes (161 draws across
two sets of quad inputs and one set of triangle inputs). Of these recipes, 81
wrote visible color, five masked all color and three had only depth. Another
59 diagnostic depth draws exercised all 34 domain programs. These tests
kept the original stage bytes and supplied synthetic resources, draw state
and analytic depth planes. The depth tolerances included a subpixel bound
from the slope and, for D16, quantization. The complete triangle cases used
independent packed color predictions. For the 72 complete quad recipes the
expected colors were per-recipe MSC images. The two inputs produced one
and 25 distinct sets of attachment images respectively.

Both producers matched the expected packed bytes and exact coverage. Of 220
depth images, 210 agreed bit for bit between producers. The largest absolute
difference was 0.00001529. Both stayed within 0.00001902 of the analytic
planes. Cache-only replay reproduced each producer's own images exactly.
These results apply to those inputs and device. No gameplay capture supplies
the draw state for this test.

For the six recipes with a potentially undefined value in one of three
pixel programs, synthetic constant buffers selected a defined branch.
The original programs still require MSC. Mixed mode and MSC both matched
the analytic depth and packed blended color checks. The two recipes with
missing source alpha have archive coverage only. There is no defined source
alpha to use for a blended color comparison.

With the helper, converter and SDK paths disabled, one mixed stage cache
served the 161 complete native draws and the six reference draws. This
covered 95 distinct original recipes. Each selected group reproduced the
corresponding producer's color checks and depth bytes. The 59 separate
pre-raster probes do not enter that count.
