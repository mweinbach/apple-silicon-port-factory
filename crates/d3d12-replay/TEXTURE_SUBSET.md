# Recording part of a large texture array

Use the [direct dispatch recorder](README.md) on the original MSC pipeline.
With the normal recipe, occurrence and fresh output file selected, set one
additional environment variable before device creation.

```sh
export PORT_D3D12_DISPATCH_TEXTURE_SUBSET='3:7=none'
# On a separate launch with a new file, retain specific registers instead.
export PORT_D3D12_DISPATCH_TEXTURE_SUBSET='3:7=11,12,13,262150'
```

The syntax is `SPACE:FIRST=none` or `SPACE:FIRST=REG,REG,...`. All numbers
are unsigned decimal. This example names the array starting at `t7, space3`.
The list contains absolute shader register numbers. Empty strings, duplicate
registers, out-of-range members and unmatched declarations fail capture.
Unset the variable for the ordinary complete capture policy.

The selection only controls copies. The guest still executes the whole
original dispatch with its original tables. Use `d3d12-replay --dispatch FILE
--inspect` to see the actual omissions and retained bindings. For discovery,
inspect the ordinary GPU preimages in `Snapshot::resources` and choose
candidates for a fresh capture. A list cannot establish what the GPU read.
Even two occurrences of the same recipe can use different registers.
Never combine images from two dispatches.

### Locate an omitted register after a guarded refusal

Use the exact rejected snapshot and the comparison JSON from that run.
The register, root table slot and captured heap index can have different bases.

```sh
d3d12-replay --dispatch "$file" --inspect --json > inventory.json
rc=0
python3 scripts/locate_dispatch.py --omitted-texture inventory.json refusal.json > gap.json || rc=$?
test "$rc" = 1 && test -s gap.json
```

An explained omission returns 1 and retains the original error. The diagnostic
requires a native DXIL guard failure for the same artifact, a matching capture
and checksum, and a complete array mapping with the rejected register inside an
explicitly omitted run. The output gives its binding ID, register, root parameter,
table slot, heap index and omitted range. An omission says nothing about the
descriptor the game wrote. Collect a fresh snapshot to investigate further.
A retained slot, a different diagnostic or inconsistent evidence returns 2.
Neither outcome supplies a readback or a passing comparison.

### Plan the next recording

To keep the previous selection and add the one rejected register, run

```sh
rc=0
python3 scripts/locate_dispatch.py --plan-texture-recapture \
    inventory.json refusal.json > retry.json || rc=$?
test "$rc" = 1 && test -s retry.json
```

The plan preserves the original error and checksum. Review
`recapture.texture_subset` and use that value for
`PORT_D3D12_DISPATCH_TEXTURE_SUBSET` on a **fresh** recording with a new
destination. The list includes retained null and unwritten slots. The
projected binding count assumes the old heap layout and accounts for
splitting or filling gaps. The recorder rechecks quotas, aliases and provenance
on each run. A proposal that already exceeds a format limit returns 2.

When shader indexing or inspected inputs show a bounded set of possible
registers, include that set in the next recording. For example, to request
`t11`, `t19`, `t27` and `t35` in the same array, add one range.

```sh
rc=0
python3 scripts/locate_dispatch.py --plan-texture-recapture \
    --retain-texture-range 11 4 8 inventory.json refusal.json > wider.json || rc=$?
test "$rc" = 1 && test -s wider.json
```

The arguments give the absolute starting shader register, number of
candidates and stride in registers. Count and stride must be positive.
Every member must fit the rejected declaration. The planner takes the
union with the retained registers and the one proven fault. It reports
how many extra candidates the range contributed in
`recapture.requested_range.additional_registers`. A table slot or heap
index can have a different origin. Do not pass them as register numbers.
A wider request can copy more resources and still miss a changing index.

The program only reads reports. It cannot restore missing descriptors
or predict which registers the next dispatch will read. Inspect and replay
the new snapshot independently. Keep both sets of evidence.

The recorder requires a guardable selection in the original DXIL. It derives
the full declaration from the shader and root signature and checks the entire
extent against the bound heap. It keeps independent declarations, all ordinary
users of the same array and physical aliases. It copies whole retained
allocations and checks the root bytes and retained descriptors before and
after the dispatch. It rechecks write provenance at submission. Ordinary
size, placement and staging checks still apply. The list accepts at most
65,536 candidates. The file has at most 131,072 relocations including runs
and ordinary bindings.

PFCDSP v1 retains its existing tags. A table descriptor with tag 7 stores a
nonzero little-endian u32 count of consecutive omitted logical and physical
entries. Its absolute index and corresponding `Snapshot::slots()` row identify
the start. The row's `count` still describes the whole declaration. Loading
rechecks the complete range and rejects an omission overlapping any retained
physical entry. An omission makes no claim about what was there. Tag 8 means
a retained slot proved untouched since managed heap creation. Tag 9 carries
the ten original normalized words of a retained explicit null Texture2D SRV.
It must use a supported typed single-plane color format, identity mapping,
plane zero, a [possible mip range](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_srv)
and a zero minimum LOD clamp. Native admission also checks numeric compatibility.
Older readers reject unknown tags. Ordinary recordings remain readable.

Tag 10 records a fully captured [singleton null](README.md) with an independent
source type check. It cannot stand in for a retained array entry. Tag 9 still
requires guarded replay even when every selected entry was present.

The [D3D binding rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/resource-binding-in-hlsl)
allow an open shader declaration to match a finite root range. The
[descriptor rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/creating-descriptors)
distinguish typed null writes from uninitialized storage.

## Replaying against the original GPU copies

Use a trusted local recording and trusted shader cache. For example, with
`file` set to the fresh recording and `replay` set to the built executable,
run the following in an offline process.

```sh
export PORT_SHADER_CACHE="$PWD/out/dispatch-native-cache"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
"$replay" --dispatch "$file" --inspect
PORT_SHADER_BACKEND=inprocess "$replay" --dispatch "$file" --native
PORT_SHADER_BACKEND=cache-only "$replay" --dispatch "$file" --native
```

The new tags and unwritten raw slots require guarded native replay.
The CLI skips the embedded reference library. Recorded, custom, linear
and paired measurement paths refuse these files, including after a native
heap was prepared. The Rust API exposes `Snapshot::requires_guarded_replay`.
Use `Runner::compile_native` and `Runner::run_native`, or
`TimedReplay::prepare_native` and `sample` for a checked single variant.
Always compare the returned images before using any interval. The native
lookup must resolve the exact artifact again at admission, including its
library, entry, reflection and binding rows. Cache-only lookup cannot
compile a missing artifact. A checksum protects against accidental file
damage. It cannot establish trust in code supplied by a third party.

The [indexed compute contract](../d3d12-metal/NATIVE_INDEXED_TEXTURE.md)
checks each original DXIL consumer and each compiled consumer. A row may
start above the first declared register. Both analyses must agree on the
protected intervals, and every ordinary selection must remain fully
available even if another selection guards the same registers. Optimization
can combine repeated index calculations. If this reduces the number of
readers of an interval, replay repeats the verified SSA passes locally and
checks every resulting binding, including each independent selector. This
check works with cache-only playback and emits no shader code. Replay
checks exact root locations. It allocates the whole addressed extent in
a fresh managed heap, restores real views, rebuilds the recorded sampler
from its 13 words and uses typed SRV writes for explicit nulls. Omitted
and proven unwritten entries stay inaccessible. A compatible explicit null
can return zero. Any executed access outside its checked interval or to
an unavailable entry faults before the operation. Queue completion and
synchronous sampling both check GPU reports before returning images.
Discard a failed execution even if earlier instructions wrote data.

Inspection prints counts for omissions, proven holes and explicit nulls.
A successful guard report applies only to that replay. The reference may
have followed a different path. A byte match covers every retained
allocation, including read-only data, untouched bytes and all recorded
subresources. It makes no claim about the contents
of omitted entries or a later dispatch. The CLI reports any byte mismatch
and exits nonzero, including when a source permits several output orders.
Analyze such differences separately against the original operations.

## Project-owned controls

Run this check on a Mac with Metal 4, the reference converter and Xcode
Metal tools. It records the full original dispatch with both an empty
and a populated candidate list. The first replay faults on an omitted read.
The second checks both selected values, including the final slot. The test
also exercises a fixed reader, a physical alias, a selected explicit null,
an unwritten slot, bounds, forged requirements and library bytes, timed
failures and cache-only hits and misses with the converter and build tools
unavailable. The mixed fixture has two texture selectors with different
lower bounds and a separate raw SRV selection. One control omits a member
used only by the second selector. Another selects a raw hole while keeping
all texture operands. Both must report the corresponding register.
Deleting just the second texture requirement leaves the same combined
range and must still fail admission.

```sh
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
CARGO_BUILD_JOBS=2 cargo test --locked -p d3d12-replay \
  --test gpu_dispatch --target aarch64-apple-darwin -- \
  subset:: --include-ignored --nocapture --test-threads=1
```
