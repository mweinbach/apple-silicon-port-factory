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
Never combine images from two dispatches.

The recorder derives the full declaration from the DXIL and root signature,
checks its entire extent against the bound heap, keeps independent declarations,
fixed users of the same array and physical aliases, and copies whole retained
allocations on both sides. It checks the root bytes and retained descriptors on
both sides and rechecks write provenance at submission. Ordinary size, placement
and staging checks still apply. The list accepts at most 65,536 candidates.
The file has at most 131,072 relocations including runs and ordinary bindings.

PFCDSP v1 retains its existing tags. A table descriptor with tag 7 stores a
nonzero little-endian u32 count of consecutive omitted logical and physical
entries. Its absolute index and corresponding `Snapshot::slots()` row identify
the start. The row's `count` still describes the whole declaration. Loading
rechecks the complete range and rejects an omission overlapping any retained
physical entry. An omission makes no claim about what was there. Tag 8 means
a retained slot proved untouched since managed heap creation. Tag 9 carries
the ten original normalized words of a retained explicit null Texture2D SRV.
Older readers reject unknown tags. Ordinary recordings remain readable.

Files with these new tags currently support inspection only. All execution
and paired timing paths reject them. Comparing the retained resources alone
without checking every executed texture operation would miss live dependencies.

The [D3D binding rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/resource-binding-in-hlsl)
allow an open shader declaration to match a finite root range. The
[descriptor rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/creating-descriptors)
distinguish typed null writes from uninitialized storage.

Run the project-owned capture check on a Mac with Metal 4 and the converter.

```sh
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p d3d12-replay \
  --test gpu_dispatch --target aarch64-apple-darwin -- \
  subset::texture_subset_round_trip --ignored --nocapture --test-threads=1
```
