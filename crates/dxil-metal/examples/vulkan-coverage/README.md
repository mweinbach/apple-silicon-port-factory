# Vulkan shader coverage

Run `vulkan-coverage` on loose SPIR-V modules on a Mac. It inventories the
originals, checks them with Khronos `spirv-val`, tries the project's SPIR-V
optimizer and independently translates the originals to MSL. Optional checks
build real libraries and resolve and link their functions on the local device.

**A Metal link here establishes only the pipeline described in that probe.**
The command never opens a Vulkan device or submits work. It cannot establish
a game's descriptor layout, render pass, specialization choices, dispatch
results or compatibility with a MoltenVK build. The ordinary runtime still uses
MoltenVK. See [live Vulkan processing](../../../../docs/VULKAN_SHADERS.md) and
[the Vulkan store](../../../../docs/VULKAN_STORE.md) for driver evidence. In
particular, `dxil-metal`'s `vulkan-store verify STORE --links RUNNER_LOG` consumes actual bridge
records. Keep those counts separate.

## Run on local inputs

From the repository root, use the workspace Rust toolchain. Put `spirv-val`
on `PATH` or use `--spirv-val /path/to/spirv-val`. Only `--metallib` and `--pso`
need the Xcode Metal tools. The latter also needs a physical Metal 4 device.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2
export PORT_SHADER_TARGET=macos-26.0
target_triple=aarch64-apple-darwin
cargo build --locked -p dxil-metal --example vulkan-coverage --target "$target_triple"
audit="$CARGO_TARGET_DIR/$target_triple/debug/examples/vulkan-coverage"
example=crates/dxil-metal/examples/vulkan-coverage
mkdir -p out/vulkan-audit

"$audit" --help
"$audit" --json --strict --target-env vulkan1.3 \
  /path/to/shaders /path/to/another/tree /path/to/single-module \
  >out/vulkan-audit/local.json 2>out/vulkan-audit/local.log
```

Add `--metallib` for offline Apple compilation. Use `--pso` for compilation
plus device checks. The audit keeps identities and diagnostics. Its temporary
build products are disposable. `PORT_SHADER_TARGET=ios-26.0` selects a device library
build with `--metallib`. A macOS probe rejects iOS targets. Keep reports private
when auditing private inputs. They contain paths, diagnostics, names, reflection
and host interfaces. The command never extracts modules from opaque packages.

* A directory includes all regular files ending in `.spv` or `.spirv` (case
  insensitive), even malformed ones. It also detects either SPIR-V byte order
  by magic under any other name. Explicit files always count. For a directory
  of arbitrarily named binary inputs, use `--all-files` to include even files
  with damaged magic. Put reports and program lists outside those roots.
* Roots may overlap. Each occurrence retains its root index and relative
  path. The SHA-256 of the raw bytes identifies a module, so byte order matters.
  The command follows regular file symlinks. It reports nested directory links,
  unreadable paths, non-UTF-8 relative names and roots without candidates as
  inventory errors. Supply linked directory targets explicitly.
* Each complete root records a manifest SHA-256 over sorted UTF-8 relative
  paths. Each line has the lowercase file digest, two spaces, the relative
  name and LF. As with `shasum`, names containing backslash or LF use a leading
  backslash before the digest and escape those characters as `\\` and `\n`.
  Moving a whole tree preserves the digest. Renames and duplicate files matter.
* The default validation environment is `vulkan1.3`. Set `--target-env` and
  the exposed layout flags to match the environment being studied. The report
  records the executable path, SHA-256, version, target and flags. A known good
  module must pass and malformed input must fail with a validation diagnostic
  before any original can get credit. The validator receives the same bytes
  that are hashed. Changing feature assumptions requires a separate run.

## Reproduce the public inventory

The pin is [Khronos Vulkan-Samples at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
Use the checked-in binaries. Recompiling neighboring GLSL, HLSL or Slang changes
the experiment. If the pinned tree and tools are already available, set
`samples` and `validator` to those paths and skip the downloads. Otherwise,
start in the same shell with an empty `out/vulkan-audit/pinned`. The following
uses curl, tar, CMake, Ninja, Python 3, jq and a C++ toolchain. The headers revision
comes from [SPIRV-Tools DEPS](https://github.com/KhronosGroup/SPIRV-Tools/blob/340b4c41f92610d914abbf3754ba2354856a580f/DEPS).

```sh
set -o pipefail
pins="$PWD/out/vulkan-audit/pinned"
samples_rev=65d2ec562c5d34ab025e208b4588be102b9f86b7
tools_rev=340b4c41f92610d914abbf3754ba2354856a580f
headers_rev=fb1379425b16e58dcbdda7be0f8604a7f5cdce78
archive() {
  mkdir -p "$pins/$1" &&
  curl -fLsS "https://codeload.github.com/KhronosGroup/$1/tar.gz/$2" |
    tar -xz --strip-components=1 -C "$pins/$1"
}
archive Vulkan-Samples "$samples_rev"
archive SPIRV-Headers "$headers_rev"
archive SPIRV-Tools "$tools_rev"
cmake -S "$pins/SPIRV-Tools" -B "$pins/build" -G Ninja \
  -DCMAKE_BUILD_TYPE=Release -DSPIRV_SKIP_TESTS=ON \
  -DSPIRV-Headers_SOURCE_DIR="$pins/SPIRV-Headers"
# A source archive has no Git revision. Avoid picking up the enclosing checkout.
FORCED_BUILD_VERSION_DESCRIPTION="source-archive-$tools_rev" \
  cmake --build "$pins/build" --target spirv-val -j2
samples="$pins/Vulkan-Samples/shaders"
validator="$pins/build/tools/spirv-val"
"$validator" --version
```

Run both profiles. The original corpus contains invalid inputs. Expect a
nonzero exit even when all available compiler work succeeds. Preserve the
exit status, report, stderr, build revision and command together. Inspect the
diagnostics on stderr as well as JSON, including any Metal validation output.

```sh
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
dest=out/vulkan-audit
git rev-parse HEAD >"$dest/revision"
shasum -a 256 "$audit" "$validator" "$example/samples-programs.json" >"$dest/tools.sha256"
survey() {
  name=$1
  shift
  rc=0
  "$audit" --json --strict --pso --spirv-val "$validator" --target-env vulkan1.3 \
    --programs "$example/samples-programs.json" "$@" "$samples" \
    >"$dest/$name.json" 2>"$dest/$name.log" || rc=$?
  echo "$rc" >"$dest/$name.exit"
  cat "$dest/$name.log"
  jq -e --argjson rc "$rc" '
    .summary.exit_code == $rc and .summary.inventory_complete and
    .roots[0].manifest_sha256 == "b12c66087eb9cf2c19171d3e8f2381d6435fb00d5739c22419725ae042fcae20" and
    .summary.files.modules == 592 and .summary.unique.modules == 516
  ' "$dest/$name.json"
}
survey plain
survey scalar --scalar-block-layout
jq -e '.summary.files.original | .passed == 584 and .invalid == 8' "$dest/plain.json"
jq -e '.summary.files.original | .passed == 587 and .invalid == 5' "$dest/scalar.json"
jq -e '.summary.requested_programs.inputs | .passed == 33 and .invalid == 1' "$dest/plain.json"
jq -e '.summary.requested_programs.inputs | .passed == 34 and .invalid == 0' "$dest/scalar.json"
jq '.summary | {files: .files.all, unique: .unique.all, ordinary_probes,
    requested_programs, automatic_programs, coverage_complete}' "$dest/plain.json"
jq -r '.summary.files.by_model | to_entries[] |
    [.key, .value.entries, .value.original.passed, .value.changed,
     .value.default_direct.msl, .value.default_direct.metallib,
     .value.default_direct.device_function, .value.default_direct.metal_link] | @tsv' \
    "$dest/plain.json"
```

The manifest check above proves input identity only. With the pinned
[SPIRV-Tools](https://github.com/KhronosGroup/SPIRV-Tools/tree/340b4c41f92610d914abbf3754ba2354856a580f)
the following **original validation** counts are reproducible. They include
duplicate paths. All 592 inputs have one discoverable declaration each, even
among the damaged files.

| Input | Files | Vulkan 1.3 accepted | Also enabling scalar block layout, total accepted |
| --- | ---: | ---: | ---: |
| Vertex | 226 | 223 | 223 |
| Fragment | 255 | 251 | 253 |
| Compute | 39 | 39 | 39 |
| Tessellation control and evaluation | 16 | 16 | 16 |
| Geometry | 5 | 5 | 5 |
| Task and mesh | 7 | 7 | 7 |
| Ray generation, miss and closest hit | 41 | 40 | 41 |
| ARM graph entries | 3 | 3 | 3 |
| **All** | **592** | **584** | **587** |

The plain profile rejects two mobile NeRF ray-query fragments and the reflection
closest-hit module on layout. The other five rejections persist in the scalar
profile. Two Slang grid stages carry disallowed interface offsets and three
HLSL barycentric binaries have damaged instructions or lengths. Never overwrite
the first verdict with the second. Feature support and enabled features belong
to a particular Vulkan device and application. See the
[Vulkan SPIR-V environment](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html).

## Ordered programs

`--programs FILE` accepts a JSON array of the exporter's
[`program::Group`](../../src/vulkan_shader/program/group.rs) values and can be
repeated. Each stage names an exact scanned digest, numeric execution model
(or explicit `null` for an ARM graph), entry name and optional specialization
pairs `[SpecId, raw_u32_bits]`. The default is an empty array. Stage order
matters, including within ray miss and hit tables. Labels are descriptive.
No filenames select backends. Generate a compute singleton from a prior report,
for example, then pass the result to a second run over the same inputs.

```sh
jq '[first(.modules[] | select(.original.status=="passed") | . as $m |
    .entries[] | select(.execution_model==5) |
    {label:"selected compute", stages:[{sha256:$m.sha256, model:.execution_model,
                                       entry:.name, specialization:[]}]})]' \
    "$dest/plain.json" >"$dest/one.json"
"$audit" --json --spirv-val "$validator" --programs "$dest/one.json" "$samples" \
    >"$dest/example.json"
```

The [pinned list](samples-programs.json) has 34 ordered requests with 88 stage
occurrences, covering the 72 files outside ordinary vertex, fragment and
compute. These are explicit link experiments. No application layout or shader
binding table was captured.

* Eight tessellation pairs select matching control and evaluation sources.
* Five geometry triples combine vertex, geometry and fragment entries. The
  [shader object](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/samples/extensions/shader_object/shader_object.cpp)
  probes select the scene vertex and normals fragment for each geometry variant.
* Six mesh groups include a supplied fragment and, for culling, the task stage.
* Twelve ray groups keep the original miss and closest-hit order, including
  [reflection's second miss](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/samples/extensions/ray_tracing_reflection/ray_tracing_reflection.cpp)
  and [invocation reorder's three hit records](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/samples/extensions/ray_tracing_invocation_reorder/ray_tracing_invocation_reorder.cpp).
* Three graph programs select their own named graph.

### Check export and fresh device replay in one run

With the pinned inputs above, the [kit](../../../../docs/SHADER_KIT.md) and
`jq`, run this regression on a Mac with Xcode and Metal 4.

```sh
python3 scripts/check_vulkan_samples.py out/shader-kit "$samples" \
  out/vulkan-check --spirv-val "$validator"
```

By default the script keeps three directories. `plain` and `scalar` use exactly the
34 named groups. `plain-zero` adds one independently composed request.
Use `--profile` with any one of these names to run just that check. Each
directory contains a strict source report, a program package, a path map,
a byte-for-byte reproduction result and a strict device replay report.
The replay runs with a new home, empty tool path and sandbox rules denying
the original tree, compiler tools and package writes.

Success requires matching the rejected inputs as well as the successful
links. The underlying strict source command exits 3 in all three cases.
Strict replay exits 5 because the culling task and mesh stages need one
another. Their complete group links. These reports count entry points that
participate in a Metal link. They grant no application execution credit.

The [zero hit record](samples-zero-hit.json) keeps the reflection generator
and primary miss. It leaves the hit payload unchanged. This lets the generator
participate in a link under plain validation. It cannot stand in for the
original reflection program, which needs the scalar layout closest-hit
shader. The [ray example](../../../../docs/VULKAN_PROGRAMS.md#select-ray-records-explicitly)
checks both a hit and a miss from the exported bytes.

#### Build a separate package that covers every path

Follow the [recovery instructions](../../tools/spirv-reference/RECOVERY.md)
to produce the directory containing `predecessor/` and `recompiled/`.
Pass that directory as `$alternates`. Use a fresh output path.

```sh
python3 scripts/check_vulkan_samples.py out/shader-kit "$samples" \
  out/vulkan-check-all --spirv-val "$validator" --recovery "$alternates"
```

This runs the original checks first, then two additional scalar-layout
checks. Both require strict success in the source and replay commands.

* `prepared/provenance.json` maps all 592 original paths and hashes to
  the inputs actually built. The script checks all original bytes and
  pins each alternate. It keeps 587 unchanged, takes three earlier HLSL
  binaries and uses two new Slang compilations. It keeps 33 compatible
  original groups, tests the mismatched Slang miss independently and
  adds the separately labelled cross-language composition below.
* `optimized/` runs [`vulkan-program optimize`](../../../../docs/VULKAN_PROGRAMS.md#export-optimized-spir-v)
  on the prepared modules. It checks output digests and rewrite counts
  against the first survey of those bytes and updates the requested
  stage digests. It then repeats validation, translation, export,
  reproduction and isolated device linkage on the actual output files.

These two runs pass `--no-auto-programs` with the explicit groups.
The flag skips speculative single-stage probes for advanced entries,
including the culling pair that needs to link together. Every entry
still needs its own evidence at the requested level. The original runs
retain the probes, the five invalid inputs under scalar layout and the
rejected same-directory ray group. Report these populations separately.

### Other groupings

There is also a [separate cross-language experiment](samples-cross-language.json).
It uses the reorder Slang ray generator and closest hits with the original
GLSL miss. This is an independently composed program. Leave it out of the
two primary reports. To check it alongside all the originals, run a third
survey in the same shell. The original mismatched request remains in the
report. Compare the individual program results.

```sh
survey composed --scalar-block-layout --programs "$example/samples-cross-language.json"
jq '.programs[] | select(.source != null and
    (.group.label | test("invocation.reorder"))) |
    {source, label:.group.label, msl:.msl.status, link:.link.status}' "$dest/composed.json"
```

The audit also probes each validated extension entry alone unless an explicit
default singleton already covers that request. This exposes partial exports
and missing companions. It never guesses a missing stage for a program.
A geometry expansion kernel can link on its own. A full render path needs
its own group. Inspect the returned interface to see which pipelines a given
backend built.

### Validation and defined behavior

A module can pass validation and still be unusable in a particular group.
In the pinned Slang invocation-reorder binaries, the ray generator sends a
struct of three `float4` values. The miss shader declares one `float3`. The
list deliberately keeps that original pair as a negative control. Its payload
types fail the [Vulkan ray interface rules](https://docs.vulkan.org/spec/latest/chapters/interfaces.html).
The two reorder ray generators have identical bytes. A link for that digest
in the GLSL group also counts for both occurrences in the file totals. It
cannot repair the Slang group. A separate invocation kernel can cover a miss
or hit body on its own. For triangle attributes, inspect each
[ray stage's](../../src/vulkan_shader/program/ray/README.md) `triangle_adapter`.
An explicit native adapter gives no evidence of a conforming Vulkan pipeline.

Both pinned culling stages branch on local invocation index zero in workgroups
of four. The task stage executes `OpEmitMeshTasksEXT` and the mesh stage executes
`OpSetMeshOutputsEXT` inside those branches. The
[SPIR-V mesh extension](https://github.com/KhronosGroup/SPIRV-Registry/blob/main/extensions/EXT/SPV_EXT_mesh_shader.asciidoc)
leaves this nonuniform behavior undefined. Even a successful build or link
cannot establish portable output values. Inspect each program's complete
interface, including warnings, and each stage's reflection, including import
notes and extra host requirements. Absence of a warning supplies no behavioral
proof. A readback can only test the executed inputs and their defined results.

The quantized ARM convolution graph has two 32-bit rescales with shift two.
The [TOSA 1.0.1 scaling rule](https://www.mlplatform.org/tosa/tosa_spec_1_0_1.html)
then permits integer values from −2 through 1 at those operations. The
[graph host and replay checks](../../ARM_TENSORS.md) flag out-of-range
dispatches. Their output bytes cannot serve as a numeric oracle. Keep the
program interface with the libraries, including the flag buffer and external
tensor and constant requirements.

Some [tessellation checks](../../src/vulkan_shader/program/tessellation/README.md#interpreting-the-checks)
also distinguish defined results from observations. For instance, peer reads
in the GLSL patch-control stage's adaptive branch can see an undefined value.
A link tests no such value.

## Read the report

`--json` sends one versioned object to stdout. The short summary and diagnostics
go to stderr. Save both streams. A status is `passed`, `invalid`,
`unsupported`, `error` or `not_run`. A missing prerequisite leaves later
steps at `not_run`. Only the external validator can mark an original invalid.
A compiler that disagrees with it reports its own decline or error.

1. `modules[]` contains one record per digest with all occurrences in `paths`.
   The scanner records the instruction, numeric model, ID and literal name of
   each [SPIR-V entry](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#OpEntryPoint).
   [ARM graphs](https://github.com/KhronosGroup/SPIRV-Registry/blob/main/extensions/ARM/SPV_ARM_graph.asciidoc)
   use `model: "GraphARM"` and a null execution model. On validated input the
   shared program reader must agree. A damaged tail can leave useful earlier
   declarations in the inventory. Check `declarations`, `without_entries`
   and `entry_inventory_complete` before using entry totals as a denominator.
2. Each entry's `optimized_spirv` measures `vulkan_shader::optimize_entry`,
   which checks the requested declaration and rewrites the whole module.
   A pass requires revalidation with the same target and flags, identical
   declarations, and agreement between byte changes and the rewrite count.
   Unchanged outputs count separately. An unsupported optimizer remains
   visible even when a direct translation succeeds.
3. Entry-level `msl`, `metallib`, `device_function` and `synthetic_link`
   describe **ordinary** vertex, fragment and compute attempts. The command
   feeds the original to `program::prepare_ordinary` and `emit_vulkan` with module
   defaults and project-assigned slots. It retains a declared vertex point
   size for point probes. Reflection records the option. Vulkan emission
   leaves ordinary uninitialized workgroup storage uninitialized.
4. `programs[]` covers explicit requests and automatic extension singletons
   through [the shared program API](../../src/vulkan_shader/program.rs).
   `source` is the zero-based pair of list and group indices, or null for an
   automatic request. `program_lists` records each list digest. Entries refer
   to program indices. A program uses the exact validated words in the stated
   order. MSL evidence includes the full host interface and every expected
   export. One input can need several functions. Several inputs can become
   one kernel. The library, **all** exports and backend link are separate
   checks. A translation with open companions can stop after the export check.
5. `--metallib` uses the resolved offline toolchain for fresh MSL to AIR to
   library builds and checks the deployment header. Compare `compiler.build`,
   `compiler.metal_toolchain`, source digests, request identities where
   available, and library digests across runs. There is no project artifact
   cache hit or driver fallback on this path.
6. `--pso` loads those bytes and checks function names and kinds. Link steps
   run inside the project's cache-only scope. Ordinary compute and vertex
   pipelines require a fresh
   [Metal 4 compiler](https://developer.apple.com/documentation/metal/mtl4compiler)
   pipeline result with no project archive or memory hit. The OS may use its
   own caches. Programs use their backend's `program::link` implementation
   and its declared host interface. One successful program can cover several
   PSOs. The audit counts that as one successful program.

Ordinary compute probes link a kernel. For graphics, the command uses two real
translated stages from the current inventory. The selected vertex must export
position and cover the fragment's numeric varying locations, widths and shapes.
Point coordinates require an explicit point-size output. The probe chooses the
same module, directory, root, then any supplied root in that order, breaking ties
by fewer extra outputs, digest and entry index. It visits fragments first and
then remaining vertices. This is a deterministic sample of pairs. A compatible
candidate can still fail at the real linker. Every attempted result remains in
`ordinary_probes`. An entry points to its first successful probe, or its first
failure if none linked.

When a fragment has no ordinary partner, the audit can also link it with
the post-tessellation vertex of an explicitly selected, already linked
control/evaluation pair. Both stages must use default specialization. The
same numeric checks and locality preference apply, using the evaluation
module's paths and the program index as the final tie breaker. Without a
match the fragment receives no link credit.

This extra probe uses the two original libraries, the
[patch host's descriptor configuration](../../src/vulkan_shader/program/tessellation/metal.rs)
and a separate [Metal render pipeline build](https://developer.apple.com/documentation/metal/mtldevice/makerenderpipelinestate%28descriptor%3A%29).
The `post_tessellation_fragment` record points to the pair by `vertex_program`
and identifies the ordinary fragment. It uses no vertex descriptor. The
one-patch, one-input-point arguments only obtain tessellator state. The
probe supplies no patch data or application draw dimensions. The pair's own
kernel and depth-only link evidence stays separate.

The descriptors are synthetic. They use one sample and color formats and
write masks selected from output kinds and widths. Ordinary vertices use
points or triangles and a per-vertex stream with 16 bytes per reflected
attribute in a free buffer slot.
Inspect the recorded descriptor, input and output reflection, extra host
requirements and both entry identities. Unhandled graphics contracts decline
the probe. Successful linkage does not test resources, precision of a color
store, primitive assembly, memory residency, synchronization, a source draw
or any live driver path.

For graphics, inspect the reflected `requirements` along with the numeric
interface. A binding contract can still need argument tables, immutable
stored subpass inputs, resident device addresses, particular texture views
or acceleration structures. [Sparse images and fragment regions](../../SPIRV_IMAGES.md)
need their own residency or scaled draw and expansion steps. Those obligations
remain with the host. For a
fragment using [triangle data](../../src/spirv_metal/triangles.rs), the
compiler removes per-vertex arrays and any temporary affine-weight location
from the stage varyings. The probe lists these under
`fragment_interface.inputs.ir_only_locations`, requires triangle topology
and matches the remaining varyings. It never produces the required table.
A draw needs the actual lane order, attributes and clip W as specified in
`triangle_table.v1`. The recorded built-ins describe the validated IR before
the compiler adapts it for Metal.

### Totals and exit status

* `summary.files` weights each module by path occurrences. `summary.unique`
  counts it once. `original` at that level counts files or modules. Their
  `all` and `by_model` children count **entries**, so a multi-entry file can
  contribute more than one. Rewrites are per optimizer invocation, with the
  same weighting.
* `default_direct` counts entries covered at each direct step through either
  the ordinary path or participation in at least one program with **no
  specialization overrides on any stage**. Each entry counts at most once
  per step before path weighting. This includes partial stage exports at
  their actual level. Read the separate requested and automatic program
  totals for group outcomes. Never add them to entry totals. A grouped link
  gives no independent standalone link to its participants.
  Each entry's own `default_direct` object points to the evidence behind
  those counts. The string `"entry"` refers to its own result for the step.
  An object such as `{"program": 2}` refers to `programs[2]`. A null value
  means no credit. Different steps can have different witnesses. Follow
  each reference before attributing multiple checks to one artifact.
* `ordinary_probes` in the summary counts actual probe outcomes without file
  weighting. The `summary.post_tessellation_probes` subset uses a separate device
  API. `device.ordinary_pipeline_builds` counts only the ordinary Metal 4
  compiler builds. All three exclude backend program links.
* `optimizer_complete` and `default_direct_complete` require a complete
  inventory, accepted originals, at least one entry per module and every
  corresponding step requested for every entry. `requested_programs_complete`
  also tracks the explicitly selected groups at their requested level.
  `coverage_complete` requires all three and no errors. An unsupported
  automatic singleton is allowed if a default program covers the entry.
  A failed explicit request stays visible even if another group succeeds.
* `device` records the local Metal device and its Apple10 family query.
  Even a linker that accepts an export cannot establish correct execution
  of every feature on that hardware. `vulkan` records the untested driver, passthrough, ABI and application
  paths. Dispatch and draw receive no credit. The report makes no signed
  packaging or runtime policy changes.

For example, list validated entries that lack a default Metal link after
`--pso`. The original paths and program indices remain available for diagnosis.

```sh
jq '.modules[] | select(.original.status=="passed") | . as $m | .entries[] |
    select(.default_direct.metal_link==null) |
    {paths:$m.paths, model, name, programs, synthetic_link}' "$dest/plain.json"
```

| Exit | Meaning, in precedence order |
| ---: | --- |
| 2 | Usage, unsupported host build or output failure. A complete report may be unavailable. |
| 4 | Setup, inventory, manifest, compiler, validation tool or device error, including a rejected optimizer output. |
| 3 | An original failed external validation or the translator rejected a program as invalid. Check the two verdicts separately. |
| 5 | `--strict` (also `--require-all`) found remaining missing coverage, including unsupported work. |
| 0 | No higher-priority condition applied. Without strict mode, inspect the coverage fields for gaps. |

## Map originals to offline programs

For an explicit or automatic group, `modules[].entries[].programs` indexes
`programs[]`. Its `group` is the exact ordered request for
[vulkan-program](../../../../docs/VULKAN_PROGRAMS.md). For an ordinary
entry the equivalent request is a singleton at the recorded model and name.
The [package selection filter](package-programs.jq) emits all requests with
a successful offline library, including partial exports. It keeps group
labels and names each ordinary singleton `ordinary/<digest>/<entry index>`.
Use unique labels. Failed inputs and groups stay in the audit. Inspect them
before using this **subset**. An application still needs the recorded host
interfaces, resources and actual pipeline state.

This example uses the scalar report, the same original `.spv` tree, validator,
compiler, toolchain and target. Omit `--scalar-block-layout` for the plain
report. The exporter currently supports the default and scalar layout flags.
It scans lower-case `.spv` files in a single directory tree, or accepts one
explicit file. For private inputs from several roots, assemble the selected
bytes under one private directory with names such as `<sha256>.spv`.

```sh
cargo build --locked -p dxil-metal --bin vulkan-program --target "$target_triple"
program="$CARGO_TARGET_DIR/$target_triple/debug/vulkan-program"
work=$(mktemp -d "$dest/export.XXXXXX")
report="$dest/scalar.json"
filter="$example/package-programs.jq"
jq -e -f "$filter" "$report" >"$work/requests.json"
"$program" build "$samples" --programs "$work/requests.json" --out "$work/package" \
  --spirv-val "$validator" --target-env vulkan1.3 --scalar-block-layout \
  --target macos-26.0 >"$work/build.json"
id=$(jq -er '.inventory_sha256' "$work/build.json")
"$program" reproduce "$work/package" "$samples" --spirv-val "$validator"
mkdir "$work/empty"
PATH="$work/empty" PORT_SHADER_BACKEND=cache-only PORT_SHADER_CACHE_FALLBACK=0 \
  "$program" verify "$work/package" --target macos-26.0 --id "$id" --load
jq -e --slurpfile package "$work/package/programs.json" -f "$filter" "$report" \
  >"$work/by-module.json"
jq '.[] | select(any(.entries[]; (.programs|length) == 0)) | .paths' "$work/by-module.json"
```

With `--slurpfile package`, the filter compares the complete expected inventory
against the exported metadata, including target, validation profile, ordered
requests, functions, interfaces and both hashes. A difference fails the
comparison. Keep the independent `verify` and `reproduce` checks for the files
themselves. Use a trusted ID for distribution. A local build ID establishes
which artifact this comparison used.

The mapping retains every digest, path and discovered entry. Its `programs`
list gives each package label, zero-based stage index, specialization and
library digest. Repeated stage slots remain separate. Uncovered entries have
an empty list. An ordinary vertex and fragment can each load while still
requiring a partner. Their synthetic audit pairing is absent from the package.
For a device link check, build a separate set of complete programs and use
`verify --link`. Keep those outcomes separate from export, load and execution.

## Repeat the audit's links from a package

Use `vulkan-coverage replay` when you also need the ordinary graphics pairs,
including any post-tessellation probe. Give it the complete package selected
above and the matching `--pso --json` report. The only other input is the
inventory ID. Pin the report digest as well when transferring the evidence.
Use trusted values for both. The example below computes the digest on the
producer and copies only the command, report and package for the second run.

```sh
report_id=$(shasum -a 256 "$report" | cut -d' ' -f1)
cold=$(mktemp -d "$dest/replay.XXXXXX")
cp "$audit" "$cold/audit"
cp "$report" "$cold/report.json"
cp -R "$work/package" "$cold/package"
(
  cd "$cold" || exit 1
  mkdir home empty tmp cache pso
  env -i HOME="$PWD/home" PATH="$PWD/empty" TMPDIR="$PWD/tmp/" \
    PORT_SHADER_BACKEND=cache-only PORT_SHADER_CACHE_FALLBACK=0 \
    PORT_SHADER_CACHE="$PWD/cache" PORT_PSO_CACHE="$PWD/pso" \
    MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
    ./audit replay package --id "$id" --report report.json --report-sha256 "$report_id" \
      --json >replay.json 2>replay.log
  rc=$?
  cat replay.log
  exit "$rc"
)
jq -e '.summary.matched and .summary.exit_code == 0' "$cold/replay.json"
jq '{summary, links:(.default_direct | del(.entries))}' "$cold/replay.json"
```

Replay opens the verified bytes in memory and runs under the project's
cache-only scope. It uses the recorded file paths only to reproduce partner
selection. It never opens those paths, invokes the validator or discovers a
source compiler. Both audit modes derive the probe descriptors from emitted
reflection, including resource slots and the effective point-size mode.
Replay checks the request set, compiler, deployment, toolchain, validation
profile, hashes, functions and host interfaces before opening device
functions. It rebuilds each selected program link and ordinary probe. It
compares the exact recorded device evidence, including descriptors, partner
choices, compute thread limits and the entry that received each result.
Differences on another device can therefore fail the comparison.

* `requests[]` reports each actual load and link alongside its expected result.
  Its `origin` identifies the source report's module and entry indices or its
  program index. The link for an ordinary request means participation in a
  successful probe. The `ordinary_probes` array records each actual build.
* `default_direct.linked_distinct_entries` and `linked_report_occurrences`
  recompute participation at default specialization from these fresh links.
  `default_direct.entries[]` traces the outcomes back to the same original
  indices. Path multiplicities come from the report. The second run makes
  no new claim about source validity, compilation, dispatch or application ABI.
* Replay has its own exit status. It returns 0 for matching results, 2 for
  usage or output errors and 4 for mismatches or other failures. An expected
  unsupported link stays unsupported. Add `--strict` to return 5 when results
  match but some packaged request lacks a link. For example, the isolated
  culling task and mesh exports need each other. Their joined program can
  link while the individual requests still count as unsupported. Matching a
  package subset never clears failures in the original audit.

## Focused checks

Use jq and the validator built above on `PATH`. The default test subset covers
inventory, schema and failure accounting. The following also runs the external
validator, offline compiler and device tests. Without the public pin, append
`--skip external_vulkan_` to skip only tests that read those samples.

```sh
PORT_TEST_VULKAN_SAMPLES="$samples" PATH="$(dirname "$validator"):$PATH" \
  MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
  MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
  cargo test --locked -p dxil-metal --example vulkan-coverage --target "$target_triple" \
  -- --include-ignored --test-threads=1 --nocapture
```

The tests exercise duplicates, renamed and malformed modules, multiple
entries, byte order, incompatible interfaces, missing tools, cache-only
refusal, point topology and sparse attachment indices. A separate authored
compute fixture matches a rebuilt library to its reported SHA-256, blocks
tool discovery, rejects wrong exports and checks four exact GPU results plus
two untouched guard words using the reflected slot. This readback is evidence
for that fixture alone. It contributes nothing to corpus execution counts.

To associate a separate [ARM graph replay](../../ARM_TENSORS.md#reproduce-the-checks)
with specific probe artifacts, run its producer and isolated playback, then
compare each stored record with the report from the same toolchain. This checks
the digest, exported functions and complete host interface. Keep the actual
readback log and the defined input domain with this comparison.

```sh
for graph in pool conv quant; do
  jq -e --slurpfile stored "$PORT_TEST_TENSOR_DIR/$graph.json" '
    $stored[0] as $s | .compiler.metal_toolchain == $s.toolchain and
    any(.programs[];
      .group.stages[0].sha256 == $s.source and .link.status == "passed" and
      .metallib.evidence.sha256 == $s.library and
      .msl.evidence.functions == $s.functions and
      .msl.evidence.interface == $s.interface)
  ' "$dest/plain.json" || exit 1
done
```
