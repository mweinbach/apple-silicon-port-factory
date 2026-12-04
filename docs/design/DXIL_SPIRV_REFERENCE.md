# DXIL to Metal through validated SPIR-V

**Use dxil-spirv and SPIRV-Cross for offline experiments with difficult DXIL
and paired graphics stages. Keep MSC as the runtime control.** On the two
portable captures, the M3 Ultra found the expected Metal function for 4,325
of 4,327 DXIL stages with Cross and 478 with the repository's Naga path.
Selected Cross readbacks exercised waves, shared memory, nonuniform descriptor
indexing and vertex streams. A separate [color write mask experiment](#when-no-color-can-be-written)
recovered 80 more graphics recipes. The largest remaining job is preserving
D3D descriptor and pipeline behavior when binding the generated functions.

This is the [step 3 comparison](NATIVE_SHADER_PIPELINE.md). The
[tool and interface reference](../../crates/dxil-metal/tools/spirv-reference/README.md)
describe the opt-in build, reports and limitations. There is no runtime
selection, cache insertion, package change or performance claim. Every plan
records `runtime_approved = false`.

## Inputs and controls

I used the same two inventories and static compute filter as the
[earlier study](SHADER_PIPELINE_EVIDENCE.md). Both framed manifests ended
cleanly. All 4,375 referenced blobs including roots verified, counting each
bundle separately. Stage counts deduplicate original shader hashes within each
manifest. Recipes can share stages. These counts say nothing about frequency.

| Input | Alan Wake 2 | Marvel’s Spider-Man 2 |
|---|---:|---:|
| Portable recipe digest | `f90dc5b742aad6eaf4912fe28716b01d` | `cf4585e44ddabd32bbe67ab329c0a954` |
| Unique recipes / roots | 1,464 / 8 | 6,286 / 7 |
| Distinct stage blobs | 1,380 | 2,980 |
| Legacy SHDR/SHEX excluded | 8 compute | 5 vertex, 19 pixel, 1 geometry |
| DXIL compute | 573 | 514 |
| DXIL vertex / pixel | 155 / 603 | 345 / 2,058 |
| DXIL mesh / hull / domain | 41 / 0 / 0 | 0 / 4 / 34 |
| DXIL total | 1,372 | 2,955 |

Measured on 4 December 2026 with an Apple M3 Ultra, macOS 27.3 (26C5047e),
Xcode 27.3 (27C5035i), Metal 32023.925 and MSC 4.0.1. The build used
Python 3.13.5, CMake 4.4.3 and Rust 1.97.1. The 16 adapter tests also passed
with the system Python 3.9.6. The optional DXC was
[1.11 at aa001f3f](https://github.com/microsoft/DirectXShaderCompiler/tree/aa001f3f5445ac062e59f209b6f1f8652b8474f3).
The [source pins](../../crates/dxil-metal/tools/spirv-reference/sources.json)
and repository lockfile fix the two MSL writers and importer. Both MSL outputs
used the same macOS 27 Metal 4.0 flags. Each hardware probe ran serially with
Metal API validation.

After adding the separate masked variant I repeated the manifest reads and
all 4,327 DXIL lowerings. Original SPIR-V hashes matched. I also repeated
ordinary Cross emission for all three configurations below. Every successful
MSL file matched byte for byte and every rejection reproduced.

## Conversion results

The first two rows use ordinary dxil-spirv output. Tier here means Metal
argument buffer support. The third row adds one SPIRV-Tools instruction
simplification pass. All subsequent rows refer to this run. Naga receives
exactly the same validated optimized SPIR-V as Cross. Each row counts stages
independently.

| Result | Alan Wake 2 | Spider-Man 2 |
|---|---:|---:|
| Tier 1 control, Cross library files | 1,137 | 1,021 |
| Tier 2, Cross library files | 1,371 | 2,951 |
| Tier 2 plus simplification, Cross library files | 1,372 | 2,953 |
| SPIR-V validated before and after simplification | 1,372 | 2,955 |
| Cross generated MSL after simplification | 1,372 | 2,954 |
| Cross libraries containing the named function | 1,372 | 2,953 |
| Cross plans matching PSV0, emitted slots and all recorded roots before linking | 1,372 | 2,949 |
| Naga generated MSL | 543 | 98 |
| Naga library files | 461 | 98 |
| Naga libraries containing the named function | 380 | 98 |

**Tier 2 recovered 2,164 libraries.** In the first capture, 231 stages can
use unbounded tables. In the second, 1,929 stages actually reference a
direct heap. All of these produced Cross
libraries. Only four compute stages in the second capture use direct indexing,
even though the roots of all 514 allow it. Those four kernels also require
between 17 and 25 binding projections, including complex texture or buffer
views. Their real indices and view contents are missing from the capture.
I tested direct indexing on authored inputs and limited the captured
dispatches to reviewed cases with known bounds.

Four more kernels exceeded Metal's direct limit of eight read/write textures.
Three used arrays of 12 and one used 13. The adapter moves each wide array to
its own argument buffer during MSL emission. It preserves the access mode,
length and dynamic index. A 12-image fixture reads and modifies every element.
The direct control fails to compile that fixture. See Apple's
[feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
and the [actual remap](../../crates/dxil-metal/tools/spirv-reference/translate.mm).

**One simplification pass recovered three more compute kernels.** A group
pointer cast becomes an access chain followed by `OpCopyObject`. Cross emits
a dereference of an already indexed integer for the subsequent store. The
[pinned simplifier](https://github.com/KhronosGroup/SPIRV-Tools/blob/ce1291d6b94ff29a7421c8bb9a67c3c2bc224f79/source/opt/simplification_pass.cpp)
folds the redundant copy. The same error and recovery reproduce on
[exchange.hlsl](../../crates/dxil-metal/tools/spirv-reference/fixtures/exchange.hlsl).
The pass retained every previously successful library build.
Across the captures the pass changed 3,631 modules. It shrank 2,666, enlarged
867 and changed 98 without affecting length. Total SPIR-V bytes fell from
219,226,068 to 213,358,096. This measures intermediate size only.
Keep simplification separately selectable until replay
covers its arithmetic and memory effects.

**Remaining Cross limitations** are visible in the individual reports.

* Hull shader `6141a650259256b58465939916a91c65` uses a packed
  `Component` decoration which the
  [Cross tessellation writer](https://github.com/KhronosGroup/SPIRV-Cross/blob/41c2648c7d1d45b9c97922af2f6ad75e26802c29/spirv_msl.cpp)
  rejects. Changing a location in isolation could break its partner. Three other
  hull shaders emit libraries but require extra stage plumbing. Mesh and domain
  libraries also need complete linked pipeline tests.
* Compute shader `24ccc11e8ac0e7b43b5fcf57e83513d9` retains `Float64`
  operations. Metal rejects the `lf` suffix on its double literals. The tool
  declines that plan and preserves the precision requirement.
  Any emulation or narrower arithmetic needs a separate correctness decision.
* Compute kernel `eeb794e4032c07fdd2ab4b7e87f6d37b` uses a UAV counter
  while the associated data descriptor has no emitted slot. The plan reports
  the missing source. Proving an inactive
  data view safe to omit still requires keeping the counter live.
* The Metal compiler emitted diagnostics on 163 and 1,613 successful Cross
  builds respectively. Most concern unused generated variables. Four and three
  shaders respectively have possible uninitialized values. Review those paths,
  including shared writes and barriers, before considering them for dispatch.

**The Naga numbers apply to the repository path at 30.0.1 and these modules.**
Among first reported failures, 2,118 stages hit unsupported helper demotion,
770 hit formatless storage image access and 241 hit the
[buffer image dimension](https://github.com/KhronosGroup/SPIRV-Headers/blob/f6f78c717057ac7f5f3ea021f3f962aaf9d4da7e/include/spirv/unified1/spirv.hpp#L272).
The second survey also recorded two isolated Naga aborts. Its
[SPIR-V image reader](https://docs.rs/crate/naga/30.0.1/source/src/front/spv/image.rs)
expected a coordinate type that had not been set up. The two pixel shader
hashes are `2b310547b3ee11d675f721d78999d8dd` and
`eb3afe62e5a539de4b8c281a22483990`. The survey returned nonzero and still
produced the independent Cross results.
In the first capture 82 emitted Naga sources failed Metal compilation. The
first errors involved 75 fragment input types, six vertex return types and
one resource location conflict. A further 81 library files lacked the
requested entry.
The [current wrapper](../../crates/dxil-metal/src/spirv_metal.rs) can return the
original name when per-entry emission fails. Check the library's exported
names before counting any executable candidate. Removing demotion or inventing
storage formats just to improve parse rates could change the shader.

## Pipeline creation on the device

The probe loaded the optimized libraries on the M3 Ultra and checked the
requested entry names. For Cross it compared top-level binding indices with
Metal reflection, checked compute thread and wave limits, and resolved each
original root. An inactive reflected argument still counts as a slot. A match
does not establish access rights, view contents or dynamic behavior.

| Metal 4 probe | Alan Wake 2 | Spider-Man 2 |
|---|---:|---:|
| Cross compute pipelines created / attempted | 573 / 573 | 513 / 513 |
| Cross compute recipes with matching slots, limits and routes | 573 | 512 |
| Cross VS/PS pipelines created / attempted | 751 / 754 | 2,429 / 2,471 |
| Cross VS/PS recipes with matching slots and routes / probed | 777 / 780 | 5,497 / 5,577 |
| Full recipe keys with a structural match / all keys | 1,350 / 1,464 | 6,009 / 6,286 |
| Naga named compute pipelines created / attempted | 5 / 5 | 15 / 15 |

An ordinary graphics probe links a particular vertex and pixel pair with
the recorded topology class, color formats and selected input attributes.
Several full recipe keys can share that probe because it omits blend, depth,
stencil and other state. Naga only gets name checks and compute pipeline
creation here. Its binding layout requires separate analysis.

* In the first capture, I excluded eight legacy compute recipes and 103 mesh
  recipes. Two rejected probes returned float3 for RGBA16Float. Their recorded
  recipes enable blending and allow RGB writes. One more returned float4 for
  R32Uint. I preserved the original target formats. All 156 graphics probes
  using unbounded tables succeeded.
* In the second capture, I excluded 97 tessellation recipes, two geometry
  recipes, 26 without a pixel partner, 70 graphics recipes with legacy stages
  and the FP64 compute failure. Of 2,168 graphics probes using direct heaps,
  2,135 linked. All 42 failed graphics probes across this capture involve a
  scalar fragment output bound to an RGB target. They cover 80 recipe keys.
* Cross created compute pipelines with matching slots, limits and routes for
  all 442 shaders on the earlier shortlist and another 643 outside it. Those
  643 include all four direct-heap compute kernels. The one created compute
  pipeline that missed the structural check is the UAV
  counter case above.

The probes submit no draws or dispatches. The [readbacks](#authored-readbacks)
below exercise a much smaller set of known inputs.

### When no color can be written

The separate [masked probe](../../crates/dxil-metal/tools/spirv-reference/masked.py)
retried the rejected links by full recipe key. Applying the recorded
[write mask](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_render_target_blend_desc)
alone still failed for all 83 keys. In the second capture all 80 have a sole
single-sample R11G11B10Float target, a zero write mask and no blending,
logic operation or alpha-to-coverage. The Metal linker still checks width.

For this exact state the tool revalidates the original SPIR-V and uses
[Cross fragment output padding](https://github.com/KhronosGroup/SPIRV-Cross/blob/41c2648c7d1d45b9c97922af2f6ad75e26802c29/spirv_msl.hpp#L796-L798)
to widen scalar float color 0 to float3. It keeps the mask at zero, the
original format, all other outputs and fragment execution. Entry and resource
metadata must match. The authored test below checks both the unchanged
attachment and a visible UAV side effect. **All 80 variants linked and
matched reflection and roots.** They include 62 direct-heap cases. The three
first-capture failures remain excluded. Their color writes are observable.

This brings structural matches from 7,359 to **7,439 of 7,750** full recipe
keys. The extra 80 links have no captured readback. The 42 baseline failures
involve 36 distinct pixel shaders. Of those, 33 also occur in 191 other
recipes with different targets. Keep this specialization keyed by full
pipeline state. Replacing a shader globally would lose that distinction.

## Binding and semantic differences

For the 4,321 stages with matching plans I counted top-level Metal slots once
per stage, including the optional length buffer and excluding vertex streams.
Each argument buffer array occupies one slot regardless of its backing size.
Direct fixed arrays consume consecutive slots. The two
captures need 14,915 and 48,369 slots in aggregate. A typical stage uses 8 and
13 respectively (median), rising to 35 and 39 at the 95th percentile. On the
442-stage shortlist the medians are 11 and 3. These are static costs. The
number of writes depends on reuse between actual draws and dispatches.

* Start with the original class, register space, range, visibility, kind and
  counter. The adapter gives declarations unique SPIR-V bindings, then queries
  the actual Metal slots **after** Cross emits MSL. D3D entry names can become
  `main0`. Several active IDs can share a pointer argument. The first capture
  has 47 stages with such aliases. Preserve all IDs and the underlying views.
* The [current explicit root layout](../../crates/dxil-metal/src/root_signature.rs)
  uses a top-level argument buffer at buffer 2. Table addresses lead to
  24-byte descriptor entries. Direct resource and sampler heaps use separate
  bases. MSC automatic linear layout instead puts reflected entries together
  at buffer 2. Cross assigns independent buffer, texture and sampler slots
  per stage. Reusing an MSC argument table would bind the wrong resources.
* For example the reduction fixture uses `t0` in two spaces, `u0` and `b0`.
  Cross uses buffer slots 0 through 3 in that order and a byte-length side
  table at 25 for `GetDimensions`. MSC linear uses byte offsets 0, 72, 24 and
  48 respectively. Populate the side table by emitted buffer index using the
  visible view size. Raw and structured views use scalar-aligned SSBOs.
  Native typed buffers use texture views. Respect alignment and partial ranges.
* An unbounded table becomes an array starting at the resolved first register.
  A direct heap needs a typed projection preserving **absolute** indices,
  including holes. The tested tier 2 encoding stores one eight-byte GPU address
  or resource ID per element. Preserve the finite backing length when an
  [unbounded declaration matches a bounded range](https://learn.microsoft.com/en-us/windows/win32/direct3d12/resource-binding-in-hlsl).
  One shader may need multiple projections over the same underlying heap.
  I counted 232 unbounded table arrays in the first capture and 4,260 direct
  heap projections in the second, up to four per stage. Copying the entire heap
  per draw could outweigh a shader gain. Track descriptor generations, aliasing,
  lifetime and residency. No allocation count here measures live traffic.
* Resolve APPEND offsets, root constants, root addresses and static sampler
  declaration order from each original root. Honor its version and volatility.
  Use the actual view formats, component mappings, buffer lengths, counter
  addresses, sampler state and LOD bias. A route only locates data. It cannot
  validate dynamic indices, nulls, out-of-bounds access or updates in flight.
* Join user semantics across the pair before compiling a pipeline. Preserve
  interpolation, component packing, system values and render target types.
  Metal vertex fetch takes dynamic strides and applies draw bases. The tested
  lowering already subtracts bases for the guest IDs. Repeating that subtraction
  would change results. No extra clip depth or Y conversion was needed in the
  two test draws. The generated MSL takes the reciprocal of Metal fragment
  position `w` for the guest. The authored case expects 2 for constant clip
  `w = 2`. See the
  [D3D rasterizer specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
  and [Metal shading language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
* Carry wave ranges, uniformity, precision, helper-lane behavior, barriers and
  atomics into review. The M3 Ultra used width 32 on the fixed-wave fixture.
  A valid Vulkan module and matching Metal slots cannot prove D3D memory
  ordering, robust access, denorms, signed zero, NaNs or subgroup behavior.

## Reproduce the comparison

Run from the repo root after the [build instructions](../../crates/dxil-metal/tools/spirv-reference/README.md).
Set `DXC` to your executable and `A` and `B` to your own matching
`ShaderCache/pso/pso_manifest` directories in table order. Keep the generated
files private. Use a fresh `out` for each repetition. None of the tests starts a game.

```sh
tool=crates/dxil-metal/tools/spirv-reference
out=out/spirv-reference/reproduction
mkdir -p "$out"
DXC="$DXC" python3 "$tool/test_reference.py" -v

survey() {
    python3 "$tool/compare.py" --manifest "$1" --out "$out/tier1-$2" --metal --tier1 --jobs 4 || return 1
    python3 "$tool/compare.py" --manifest "$1" --out "$out/raw-$2" --metal --jobs 4 || return 1
    python3 "$tool/compare.py" --manifest "$1" --out "$out/opt-$2" --metal --jobs 4 \
        --simplify --naga --dxc "$DXC"
}
survey "$A" a
survey "$B" b
```

On this pin `survey "$B" b` returns 1 from the two Naga aborts. Inspect
`opt-b/summary.json` and the failing `result.json` records before continuing.
Require a complete summary, all 2,955 validated inputs and the two recorded
`crashed_naga` failures for this reproduction. Omit `--naga` to run just the
Cross path. Then run the serial hardware checks.

```sh
python3 "$tool/probe.py" --survey "$out/opt-a" --out "$out/probe-a"
python3 "$tool/probe.py" --survey "$out/opt-b" --out "$out/probe-b"
python3 "$tool/masked.py" --manifest "$A" --survey "$out/opt-a" --probe "$out/probe-a" --out "$out/masked-a"
python3 "$tool/masked.py" --manifest "$B" --survey "$out/opt-b" --probe "$out/probe-b" --out "$out/masked-b"
python3 "$tool/verify.py" --fixtures --dxc "$DXC" --out "$out/fixtures"
python3 "$tool/verify.py" --fixtures --dxc "$DXC" --simplify --out "$out/fixtures-opt"
```

### Compare the same 442 compute layouts

For each shortlisted stage and original root I separately compiled MSC
automatic linear and explicit-root variants. Both variants compiled all
442 original shaders for Apple9 and macOS 27 with no checksum repairs or
bitcode rewrites. Both returned the same threadgroup dimensions as
dxil-spirv. The unique class, space and register triples in linear reflection
matched the Cross plan. This comparison checks compilation and layout.
Only the selected readbacks below execute the controls in this study.

| Static binding work | Alan Wake 2 | Spider-Man 2 |
|---|---:|---:|
| Stage and root pairs | 289 | 153 |
| Original top-level bytes per root, excluding pointed-to tables | 88 | 136 |
| Inputs sourced from tables / root descriptors, summed over pairs | 2,607 / 583 | 629 / 0 |
| MSC linear bytes across pairs, 24 per descriptor | 76,560 | 15,096 |
| Cross slots across pairs | 3,190 | 629 |
| Cross buffers / textures / samplers | 2,123 / 875 / 192 | 209 / 373 / 47 |

The flat MSC layout needs one contiguous table per binding state. Cross needs
the corresponding stage argument table entries. Both have to recover the
same original views. Of 3,236 table lookups, 2,963 start at a nonzero index.
Measure reuse and changed entries on a real trace before choosing a layout.
Run this loop with MSC installed to repeat the comparison.

```sh
for id in a b; do
    if [ "$id" = a ]; then manifest="$A"; else manifest="$B"; fi
    python3 - "$tool" "$out/opt-$id" "$manifest" "$out/msc-$id" <<'PY'
import json,subprocess,sys
from collections import Counter
from pathlib import Path
tool,survey,manifest,dest=map(Path,sys.argv[1:])
def blob(h):
    return manifest/"blobs"/h[:2]/(h+".bin")
def key(b):
    return b["class"],b["space"],b["register"]
counts=Counter()
for file in sorted(survey.glob("*/result.json")):
    stage=json.loads(file.read_text())
    if not stage.get("study",{}).get("shortlist"):
        continue
    h=stage["source"]["hash"]
    for root in stage["routes"]:
        case=dest/h/root
        subprocess.run([sys.executable,tool/"compare.py","--shader",blob(h),"--root",blob(root),
                        "--msc","--simplify","--out",case],stdout=subprocess.DEVNULL,check=True)
        r=json.loads((case/"shader/result.json").read_text())
        assert r["artifacts"]["shader.spv"]==stage["artifacts"]["shader.spv"]
        assert r["lower"]["threads"]==r["msc"]["threads"]==r["rooted"]["threads"]
        m,c=r["msc"]["resources"],r["plan"]["resources"]
        assert sorted(map(key,m))==sorted(map(key,c)) and len(set(map(key,m)))==len(m)
        assert sorted(b["offset"] for b in m)==list(range(0,len(m)*24,24))
        assert all(b["bytes"]==24 for b in m)
        assert not r["msc"]["signed"] and not r["rooted"]["signed"]
        assert all(b["slots"]==1 for b in c) and r["plan"]["sizes_buffer"] is None
        counts["root_bytes_"+str(r["root"]["bytes"])]+=1
        counts["linear_bytes"]+=sum(b["bytes"] for b in m)
        counts.update(b["namespace"] for b in c)
        for route in r["routes"][root]["routes"]:
            counts[route["kind"]]+=1
            counts["nonzero"]+=route["kind"]=="table" and route["first"]>0
print(counts)
PY
done
```

### Authored readbacks

Each run uses fresh inputs, real Metal 4 command submission, residency and
completion feedback. I ran the GPU checks with both SPIR-V variants on the
M3 Ultra. The shared pointer case runs only after simplification. The separate
compiler tests check both expected failures.

| Case | Observed result |
|---|---|
| Existing static-sampler DXIL | All 32 float4 samples matched the CPU and MSC linear control bitwise. Reversing clamp and mirror changed 16 |
| Wave reduction | All 33 u32 values matched CPU and MSC, including a 32-lane sum, shared reversal, byte length, repeated register in different spaces and an atomic sum |
| Direct heaps plus an unbounded table starting at t5 in space 2 | All 16 float4 values matched the CPU. Swapping two absolute heap entries changed the output |
| Fixed UAV array | All 12 read/write images matched the CPU after reverse nonuniform indexing. The tier 1 control fails Metal compilation |
| Shared pointer copy | Unsimplified MSL fails to compile. Simplified output matched 32 CPU and MSC float values bitwise |
| Linked VS/PS | All 64 RGBA32Float pixels passed. Four positive UV components differed from the analytical image by one float32 ULP. Cleared pixels and both channels combining position, derivatives, flat tags and heap loads were exact |
| Masked RGB | All 64 packed R11G11B10Float pixels retained the white clear value. The fragment UAV contained the expected 56 writes and eight untouched elements after discard |

The draw uses different per-vertex and per-instance buffers, padding, a
nonzero attribute offset, start vertex 5 and base instance 9. An initial
bitwise comparison exposed interpolation rounding. The regression now allows
one ULP only for the two positive interpolated coordinates on covered pixels.
The sampler fixture supplies sampler states directly. The separate generated
manifest test checks reverse static declaration order and table offsets.

### Captured compute

I reviewed the original DXC disassembly before dispatching these three
`8×8×1` kernels. The roots come from the exact recipes. Cases 1 and 3 read
`t0` and write `u0` through entries 10 and 61 of the same table. Case 2 uses
the first entry of two different tables. The Cross output binds texture slots
0 and 1 directly. Each run uses a 2×2 grid of groups on fresh 16×16 synthetic
RGBA32Float textures. The formats and data here are test inputs. The portable
manifests contain no live resource contents.

```sh
check_texture() {
    python3 "$tool/verify.py" --texture "$1" --root "$2" --out "$out/final-raw-case$3" || return 1
    python3 "$tool/verify.py" --texture "$1" --root "$2" --simplify --out "$out/final-opt-case$3"
}
root_a="$A/blobs/b9/b9499fefdbfe843a109b6865b6de5970.bin"
root_b="$B/blobs/5b/5b6880f077ffbb06aab347278680c098.bin"
check_texture "$A/blobs/03/03436994064792ddccd51df954f3dbf4.bin" "$root_a" 1
check_texture "$B/blobs/07/070911aa469f3956b403bfdea7043f0f.bin" "$root_b" 2
check_texture "$A/blobs/f6/f6921c18503121d8ef1cd008d1cdfd21.bin" "$root_a" 3
```

Both seeds matched byte for byte across Cross, automatic linear MSC and MSC
with the original serialized root, with and without simplification. I also
checked all 4,096 destination bytes per case and seed against the following
independent arithmetic from the input DXIL. Case 1 adds the old target RGB
and repeats red in the last component. Case 2 copies all four components.
Case 3 uses shared memory and a barrier to reduce the red maximum of each
tile and changes only the top-left 2×2 output pixels. The check includes
all untouched bytes.

```sh
python3 - "$out" <<'PY'
import sys,struct,hashlib
from pathlib import Path
out=Path(sys.argv[1])
for seed in (1,7):
    src=[(i*13+seed)%251/256 for i in range(1024)]
    dst=[(i*5+3*seed)%239/256 for i in range(1024)]
    add=[src[j]+dst[j] for i in range(0,1024,4) for j in (i,i+1,i+2,i)]
    reduced=dst[:]
    for y in range(2):
        for x in range(2):
            j=4*(16*y+x)
            peak=max(src[4*(16*(8*y+dy)+8*x+dx)] for dy in range(8) for dx in range(8))
            reduced[j:j+4]=[peak]*4
    for i,pixels in enumerate((add,src,reduced),1):
        expected=struct.pack("<1024f",*pixels)
        for mode in ("raw","opt"):
            for backend in ("cross","msc","rooted"):
                f=out/f"final-{mode}-case{i}"/f"texture-{seed}-{backend}.readback"
                assert f.read_bytes()==expected,f
        print(i,seed,hashlib.sha256(expected).hexdigest())
PY
```

### Captured draw

The second capture contains a VS/PS pair with two constant buffers, a
texture and a sampler. The following synthetic constants place a four-vertex
strip over an 8×8 target and map its UVs to pixel centers. The original pixel
DXIL samples red and zeroes values below one half. I used point clamp and
computed the expected R8 bytes directly. The test binds the two stages
separately and checks the recorded color format, root routes and reflection.
All 64 bytes matched, with SHA-256
`c4c3f858b1b8f2af9478d435434c9866a045d4236aff348fc9156e472048d89e`.
Changing the first expected byte from 0 to 1 failed the comparison at byte 0.
This is one captured pair under synthetic state. The comparison uses a CPU
answer only. The harness omits original blend and depth state.

```sh
python3 - "$out/strip.json" <<'PY'
import json,sys
from pathlib import Path
values=[(37*i+11)%256 for i in range(64)]
case=dict(
    recipe="7ff06b119ee7f92b5ad920c313db8375",vertices=4,width=8,height=8,
    vertex={
        "b0.0":[1,0,0,0, 0,0,1,0, 0,-1,0,0, 0,0,0,1],
        "b1.0":[0,0,1,0, 0,0,1,1, 0,0,0,0, 1,1,0,0],
    },
    fragment={
        "t0.0":dict(width=8,height=8,pixels=[f for v in values for f in (v/255,0,0,1)]),
        "s0.0":"clamp",
    },
    expected_hex=bytes(v if v>=128 else 0 for v in values).hex(),
)
Path(sys.argv[1]).write_text(json.dumps(case))
PY
python3 "$tool/verify.py" --survey "$out/opt-b" --draw "$out/strip.json" --out "$out/draw"
```

## Integration decision

1. Keep the importer and optimizer on the build Mac. Preserve DXIL, original
   root and full recipe identity alongside a versioned projection plan. Start
   with reviewed, bounded compute. Cross covers the entire 442-stage shortlist
   at pipeline creation and reaches harder cases with waves and group memory.
   The small native reader remains useful for inspecting D3D-specific facts
   before a Vulkan representation loses them.
2. Require a backend-specific binding adapter in `d3d12-metal`. Join the
   original handles and root visibility to the emitted IDs and slots. Keep
   direct heaps as a separate eligibility class. Verify descriptor lifetimes,
   view bounds, static samplers, counters, size tables, indirect use, barriers
   and per-stage argument tables against recorded resources. Require the whole
   linked graphics group and original PSO state. Recheck the exact color state
   before accepting a masked variant. Report an unsupported reason for each
   unproven case.
3. Key generated artifacts by original input and recipe, importer and writer
   pins, lowering and optimizer flags, stage linkage, binding ABI, target and
   compiler options. A new portable format needs its own reader and producer
   identity. These files cannot be renamed into existing MSC cache entries.
   Keep destination-specific pipeline archives local. Preserve the normal
   MSC path and the cache-only miss contract.
4. Require paired replay, Windows answers for ambiguous behavior and measured
   CPU rebinding plus GPU time before any promotion. No Windows oracle, live
   game frame, timing comparison, other GPU family, iOS execution, DXR library
   linkage or live Vulkan path was tested here. Leave the current SPIR-V/WGSL
   and live Vulkan choices independent of these DXIL results.
