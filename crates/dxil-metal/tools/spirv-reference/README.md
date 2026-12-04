# Offline DXIL to Metal comparison

Use this tool on a build Mac to compare two MSL writers on the same validated
SPIR-V. It also records where each Metal binding comes from in a D3D root
signature. [Measured results, replay inputs and integration guidance](../../../../docs/design/DXIL_SPIRV_REFERENCE.md)
cover the portable manifests.

Nothing in the Cargo workspace invokes these scripts. They add no runtime
backend, cache format, native dependency, fallback or packaging step. Treat the
output as private compiler evidence. Generated source, binaries, reflection,
logs and readbacks can contain material from the input. Keep runs under ignored
`out/spirv-reference`. Each `--out` must be a fresh directory.

## Build and test

Use Apple Silicon macOS 27, Xcode with the Metal tools, Python 3.9 or newer,
CMake 3.22.1 or newer, Ninja, curl, tar and the repo Rust toolchain. Start at the
repo root. The initial build verifies source archives by SHA-256 before extraction.
It also builds the locked `dxil-metal` library with default features disabled into
this checkout's `target`. Cargo may fetch missing locked crates. The small Rust
helper links that library directly to use the same manifest, root, container and
Naga implementations as the repo.

```sh
tool=crates/dxil-metal/tools/spirv-reference
out=out/spirv-reference
CARGO_BUILD_JOBS=4 python3 "$tool/build.py"
python3 "$tool/build.py" --offline
python3 "$tool/test_reference.py" -v
python3 "$tool/compare.py" --shader crates/dxil-metal/tests/fixtures/entry_v2.vs.dxil \
    --simplify --metal --out "$out/vertex"
```

The offline build requires cached sources and Cargo dependencies. Extracted
sources are reused by pin file digest. Keep that directory immutable. For a
clean rebuild, move the private build and extracted directories aside and rerun
the build. Rebuild after changing repository Rust sources, the wrapper or the
pins. The output records tool binary hashes. There is no automatic rebuild.

DXC and Apple's Metal Shader Converter (MSC) are optional, user-installed
controls. Set `DXC` to the DXC executable for the three extra SM 6.6 regression
tests. The serial GPU suite needs both controls, a Metal 4 device with tier 2
argument buffers and the Metal API validation layer. The repo's normal MSC
library search applies, including `METAL_IRCONVERTER_DYLIB`.

```sh
DXC="$DXC" python3 "$tool/test_reference.py" -v
python3 "$tool/verify.py" --fixtures --dxc "$DXC" --out "$out/fixtures"
python3 "$tool/verify.py" --fixtures --simplify --dxc "$DXC" --out "$out/fixtures-opt"
```

## Interfaces

The Python commands and the version 1 reports below are the offline interface.
The helper binaries, their stdin protocols and scratch files are private to the
driver. Use trusted, legally owned inputs. Separate compiler processes isolate
ordinary crashes and timeouts. They run with the caller's permissions.

### Convert

```text
compare.py (--shader CONTAINER [--root RTS0] | --manifest DIRECTORY)
           --out NEW [--jobs 1..4] [--simplify] [--tier1] [--metal]
           [--naga] [--msc] [--dxc EXE]
```

* Supply one DXBC container with a DXIL program, or the directory containing
  `records.p2m` and `blobs`. An optional single-shader root may be bare RTS0 or
  a root container. Manifest mode verifies the framed tail and every referenced
  blob, including roots. It converts each distinct non-root stage hash once,
  retains full recipe keys and resolves every associated root separately.
  SHDR/SHEX and multi-entry linkage are outside this comparison.
* The default calls [dxil-spirv](https://github.com/HansKristian-Work/dxil-spirv)
  with separate register classes, scalar-aligned raw/structured buffers, typed
  UAV reads without a guessed format and helper demotion enabled. It validates
  for Vulkan 1.3 with uniform buffer standard layout enabled. This allows the
  shorter array strides used by some constant buffers. It then emits MSL 4.0
  with [SPIRV-Cross](https://github.com/KhronosGroup/SPIRV-Cross). `--tier1`
  disables tier 2 array handling as a control. This switch refers to Metal
  argument buffer support and is independent of Port Factory cache tiers.
* `--simplify` runs exactly one `spirv-opt --simplify-instructions` pass and keeps
  `original.spv`. The optimizer CLI lacks the uniform buffer standard layout
  flag, so its own redundant check uses `--skip-block-layout`. External
  `spirv-val` checks the full layout on both sides. A failure stops both MSL
  writers. No precision demotion or generated source search-and-replace is used.
* `--naga` calls the repo's [SPIR-V path](../../src/spirv_metal.rs) on the same
  validated bytes, with its MSL 4.0 writer settings. `--metal` compiles requested
  MSL files for macOS 27 with fast math and FP contraction disabled.
* `--msc` separately compiles original compute inputs through
  `compile_uncached` in automatic linear layout. With `--shader --root` it also
  builds the explicit-root control. It records signing of a zero-checksum copy
  and declines a control that would require rewriting the DXIL bitcode or
  specializing function constants. `--dxc` disassembles original compute inputs
  to reproduce the [static shortlist](../../../../docs/design/SHADER_PIPELINE_EVIDENCE.md).
  Neither option is needed to produce SPIR-V or Cross MSL.

`run.json` records pins, hashes, optional tool identities and compiler flags.
`shader/result.json` for a single stage, or `<hash>/result.json` for a survey,
keeps successful phases even when another phase rejects the input.

| Record | Meaning |
|---|---|
| `source`, `input_sha256` | Original profile, entry, feature bits, available PSV0 facts, portable hash and input identity |
| `lower` | DXIL entry, remapper declarations, user varyings, available analysis warnings and compute dimensions/wave constraints |
| `validated`, `artifacts` | Validator success and SHA-256 of files left by the phases. Check errors before consuming a file |
| `cross` | SPIR-V model, capabilities, actual cleansed MSL entry, descriptor IDs, image types, active flags, slot queries and auxiliary needs |
| `plan.resources` | Join by `binding` to `lower.bindings` and by `ids` to `cross.slots`. Retains class, space, register, kind, extent, counter, heap, alignment, Metal namespace, first slot, slot count, array representation and size lookup |
| `routes[root_hash]` | Per-binding origin in the original root. `offset` is the top-level byte offset. `first` is a descriptor index, including resolved APPEND. `available` preserves any finite bound. For static samplers `first` indexes declaration order. Fetch actual state and version-dependent flags from the original root |
| `naga`, `msc`, `rooted` | Separate optional outputs and entry names. Each has its own ABI. Only Cross uses `plan` |
| `errors`, `diagnostics`, `issues` | Per-phase failures, nonfatal compiler output and structural objections in plans or routes |

The final validated input is `shader.spv`. Source outputs are `cross.metal` and
optionally `naga.metal`. Library outputs use the corresponding backend name and
`.metallib`. A failed compile can leave intermediate files. The plan always sets
`runtime_approved` to false.

Single mode exits nonzero on a requested phase failure or structural objection.
A survey also writes `recipes.json` and `summary.json`. Ordinary exclusions and
backend rejections are counted. Infrastructure failures, unreadable inputs,
child crashes and timeouts give a nonzero exit. Check for a completed summary
and inspect failure counts even on exit zero. The groups overlap. Library counts
mean a compiler produced an MTLB file. Named entries require a device check.
`matched_plan` and `matched_all_roots` are structural counts independent of
library compilation. Slot and array totals count each matched stage once.

### Probe pipelines

```sh
python3 "$tool/compare.py" --manifest "$MANIFEST" --jobs 4 --metal --simplify --out "$out/survey"
python3 "$tool/probe.py" --survey "$out/survey" --out "$out/pipelines"
```

`probe.py` verifies library hashes, opens libraries on one device, checks entry
names and requests Metal 4 reflection serially under API validation. Read
`entries.json`, `skipped.json`, `pipeline-*.json`, `*.metal.log` and `summary.json`.
A rejected pipeline is a recorded result. Driver failures or an empty set of
created pipelines fail the probe.

Compute probes compare threadgroup limits and wave requirements. Cross probes
also compare the reflected top-level slots. Graphics probes group ordinary
single-sample VS/PS recipes by the actual stage pair, topology, color formats
and selected vertex attributes. They require matching user semantics, indices,
locations and components. Each supported input stream gets a free high buffer
slot and dynamic stride. The adapter accepts explicit offsets, per-vertex or
step-one instance data and the typed formats mapped in [gpu.mm](gpu.mm).
Unsupported cases are recorded. The probe omits blend, depth/stencil state,
ICB options, resource population and all draws. Multiple full recipe keys may
share one probe. No portable cache is produced.

### Retry masked color targets

```sh
python3 "$tool/masked.py" --manifest "$MANIFEST" --survey "$out/survey" \
    --probe "$out/pipelines" --out "$out/masked"
```

This optional follow-up requires the original manifest, a tier 2 survey, a
completed probe and the same device and compiler. It revisits rejected VS/PS
links per recipe. It reads the original color state through the repository
manifest reader and retries single-target links with their actual write mask.
This control still omits blend and depth state.

The second attempt requires one single-sample R11G11B10Float attachment and
a **zero write mask**. Blending, logic operations and alpha-to-coverage must
all be disabled. For a scalar float at color 0 the tool asks Cross to widen
that output to float3. It rejects packed or indexed outputs and requires
any other color outputs to be float4. It revalidates the exact SPIR-V,
compares the entry and resource metadata, preserves the zero write mask,
and checks the new pipeline's reflection and root routes. No draw is issued.
The authored GPU suite checks the untouched RGB attachment and fragment
UAV writes under this state.

`summary.json` and `recipes.json` keep this count separate from the baseline.
Per-key directories hold the state, original retry, diagnostics and, where
applicable, `fragment/result.json` and `widened.json`. A variant records
`masked_target` and the parent result hash. Its library is specific to that
recipe. The ordinary library loader refuses it without the exact color state.

### Check readbacks

```text
verify.py --fixtures [--dxc EXE] [--simplify] --out NEW
verify.py --texture CONTAINER [--root RTS0] [--simplify] --out NEW
verify.py --draw CASE.json --survey DIRECTORY --out NEW
```

Only run reviewed cases. A root and a pipeline recipe cannot prove buffer
sizes, texture formats, safe indices or dispatch dimensions. The texture test
expects `t0/u0` in space zero, 8×8×1 threads, two groups on each 2D axis and
in-bounds operations on two 16×16 RGBA32Float textures. Its explicit-root
control supports small bounded tables of scalar texture views. Unreferenced
entries are zero. Each comparison starts with fresh resources.

The draw case selects one reviewed triangle strip by full recipe key. It
provides synthetic vertex and fragment constants, point samplers, RGBA32Float
inputs, dimensions, vertex count and independent expected target bytes. It
supports a single R8Unorm or RGBA32Float target and no vertex streams. See the
[worked case](../../../../docs/design/DXIL_SPIRV_REFERENCE.md#captured-draw).
The authored suite separately exercises streamed attributes. Check the saved
readbacks, JSON, validation logs and exit status. No survey automatically
dispatches a captured shader.

## Sources and notices

[sources.json](sources.json) pins archive revisions, digests and destinations.
The three support trees for dxil-spirv use its recorded revisions. SPIRV-Cross
is pinned independently. No third-party checkout or prebuilt tool is distributed
here. The build retains the upstream notices in the private extracted tree.
If redistributing any resulting tool, review all linked code and include the
corresponding notices and license texts.

* [dxil-spirv MIT](https://github.com/HansKristian-Work/dxil-spirv/blob/7ce4a2d2aae92fd4a078c10a59178bafa0668af0/LICENSE.MIT)
  includes separately noticed code under
  [third_party](https://github.com/HansKristian-Work/dxil-spirv/tree/7ce4a2d2aae92fd4a078c10a59178bafa0668af0/third_party),
  including the MIT bitcode reader and BSD-licensed glslang SPIR-V builder.
  Upstream links [dxbc-spirv MIT](https://github.com/doitsujin/dxbc-spirv/blob/ffb2ce3d07acbeebcc0599a6de97c6972a5cea4e/LICENSE)
  even for this DXIL-only path.
* [SPIRV-Headers notices](https://github.com/KhronosGroup/SPIRV-Headers/blob/f6f78c717057ac7f5f3ea021f3f962aaf9d4da7e/LICENSE)
  cover the Khronos headers and file-specific terms.
  [SPIRV-Tools](https://github.com/KhronosGroup/SPIRV-Tools/blob/ce1291d6b94ff29a7421c8bb9a67c3c2bc224f79/LICENSE)
  uses Apache 2.0.
  [SPIRV-Cross](https://github.com/KhronosGroup/SPIRV-Cross/tree/41c2648c7d1d45b9c97922af2f6ad75e26802c29/LICENSES)
  marks its compiler sources Apache 2.0 or MIT and has additional file-specific notices.
* Cargo dependencies use the repository lockfile. Obtain DXC, Xcode and MSC
  separately under their respective terms. None is copied into a package.
