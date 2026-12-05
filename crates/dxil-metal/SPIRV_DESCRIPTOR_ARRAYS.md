# Native Metal descriptor arrays

The Rust SPIR-V importer can emit Metal pointer tables for one-dimensional
Vulkan descriptor arrays. This requires a cooperating encoder. It confers no
MoltenVK compatibility or application execution credit. Upstream MoltenVK
remains the Vulkan runtime. The compiler changes no runtime selection policy.

## Stage contract

Read every entry in the stage's requirements, including
`descriptor_arrays.v1`. Its value is JSON. The typed reader is
`spirv_metal::extensions::arrays::DescriptorArrays::from_reflection`. It
works on the reflection reopened from an offline cache entry. Stages with
active tables use `binding_abi = direct-metal-arrays-v1`. Ordinary direct
slots, push constants, vertex locations and attachment state retain their
usual meaning. The array lowering needs no hidden vertex slots.

* Each table describes its original set and binding, element class, count
  (fixed after specialization or runtime), combined status and stage-local
  Metal **buffer** index. Explicit slot assignments use `MetalSlot::Buffer`.
  For combined descriptors, `combined_samplers` assigns the sampler half's
  buffer index. Reserve all returned slots when laying out vertex streams.
* Bind a dense table starting at byte zero, with one native 64-bit word per
  element and eight-byte stride. Use Metal tier 2 and the direct argument
  buffer layout on supported devices. Buffer words are GPU addresses plus
  the effective descriptor offsets. Image and sampler words are their Metal
  resource IDs. Create samplers with argument buffer support. Both halves of
  a combined descriptor use the same logical table of pairs. Distinct image
  and sampler operands retain their own indices. The array extension pairs
  separately declared image and sampler arrays at the same set and binding
  before the scalar pass. Both halves must agree on their visible count.
  Only private binding number allocation is shared with scalar pairs.
* A `storage_texture` table requires the reflected view dimension, array
  shape, exact typed pixel format and read/write usage. Bind a compatible
  view for every element. Tables sharing a Metal image type can require
  the union of their access flags. Formatless storage arrays, storage image
  atomics and arbitrary storage image function parameters are outside this
  contract. The encoder checks a defined subset of Metal pixel formats.
* Provide every active source binding once. Fixed tables require at least the
  specialized count. Runtime tables use the actual allocation, bounded by
  the declared layout count. Every accessible entry must be valid, including
  device, class, alignment, range, view and sampler compatibility. The host
  helper declines holes, null descriptors and unknown view formats. It
  cannot implement Vulkan null-descriptor behavior or partially bound holes.
* Establish valid indices for **all** dynamically accessed descriptors.
  `Snapshot::check_index` checks a known index against the visible count.
  The submitting renderer must establish bounds for GPU-computed selectors.
  There is no shader-side descriptor fault recovery. The selected payload's
  data indices still use the requested compiler bounds policy.
* For a storage block with a runtime array tail, `lengths` gives the
  member offset, element stride and aligned word index in the stage size
  buffer. Allocate `sizes_word_count` words. Ordinary size entries hold a
  byte count. Each indirect entry occupies **two** words and holds a GPU
  address of a dense array of u32 byte lengths in descriptor order. Use
  `Snapshot::write_sizes` for these fields. Supply at least one whole
  element per descriptor and a range representable in u32. Round trailing
  partial elements down to the last complete stride. Keep the length
  arrays resident too. A refresh preserves their recorded addresses.
* Preserve Vulkan feature, layout, addressing, sampler, synchronization,
  image state and aliasing rules. Respect device limits across all stages
  and live allocations. Review implicit derivatives separately for
  quad-divergent selection. The original NonUniform result IDs in the
  requirement describe decorations. They cannot establish that the source
  decorated every required operand, or that derivatives were defined.
  Metal uses each invocation's own selector, with no uniformity promise.

With the `metal` feature, `DescriptorArrays::snapshot` builds these tables
from the final writes. Bind with `Snapshot::bind` on the stage's Metal 4
argument table. For legal updates after encoding, call `refresh` before
submission while no GPU work or concurrent CPU access uses the tables.
It checks all replacements and keeps the recorded addresses stable. Add
the latest allocations with `add_residency`, commit and use the residency
set, and keep all resources, heaps and the snapshot alive through GPU
completion. Allocate separate snapshots for overlapping submissions.
For texture views the encoder follows the parent chain to the backing
allocation. The table still contains the resource ID of the selected view.
Use trusted artifacts. The reader cross-checks stage identity, slots,
resource shapes and length fields with binding reflection. The requirement
itself supplies the counts and the source decoration IDs.
These helpers operate on already resolved Metal resources. They do not
intercept Vulkan descriptor writes, resolve dynamic offsets, implement
updates racing execution, or certify compatibility with other requirements.

The compiler retains SPIR-V member offsets. For scalar-layout storage tails
made of 32-bit scalar and vector fields it can represent packed vectors as
scalar members and reconstruct direct vector loads at their original use.
This needs no host repacking. A device using the original SPIR-V still needs
the source layout feature. Unsupported packed access paths, non-native data
array strides and unfamiliar Metal writer forms are grounds for declining a
stage. In particular, Naga 30.0.1's default bound check on a runtime member
inside a descriptor array uses the member subscript as a descriptor index.
The lowering checks the generated size layout, selected entry's actual
buffer slot, pointee, guard and access chain before using the descriptor's
own byte length for this check. Ordinary buffer bounds policy is unchanged.

If an access chain selects a whole sized block, an offset-zero member
contains its original type. This preserves the block layout while making
the Metal writer dereference the table pointer for whole-value loads and
stores. Unsized blocks keep the runtime tail directly visible to arrayLength.

For indexed fetches, reads and stores the SPIR-V reader needs the selected
image type. The lowering passes operands through typed helpers, including
the original image operand mask. After import it checks the caller's
selection against the source binding and reconnects the helper to that
global array in the validated IR. This preserves the address of stores
and lets the Metal writer recover the storage access qualifier.

## Specifications

* [Vulkan shader resource interface](https://docs.vulkan.org/spec/latest/chapters/interfaces.html#interfaces-resources)
  and [descriptor indexing](https://docs.vulkan.org/refpages/latest/refpages/source/VK_EXT_descriptor_indexing.html)
  cover source binding identity, counts, validity and late writes.
* [SPIR-V](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html)
  defines the access chains, block decorations and NonUniform operands.
  [Descriptor indexing properties](https://docs.vulkan.org/refpages/latest/refpages/source/VkPhysicalDeviceDescriptorIndexingProperties.html)
  distinguish quad-divergent implicit LOD support.
* [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
  sections 2.13 and 2.14 describe argument buffers and uniformity.
  [Apple's argument buffer encoding example](https://developer.apple.com/videos/play/wwdc2022/10101/)
  uses GPU addresses and resource IDs. See also
  [sampler argument buffer support](https://developer.apple.com/documentation/metal/mtlsamplerdescriptor/supportargumentbuffers).

## Focused checks

On a Metal 4 Mac with offline Metal tools, DXC and SPIRV-Tools on PATH,
run the authored cases from the repository root.

```sh
CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  extensions::arrays::tests independent_indices_and_cached_tables \
  scalar_records_and_per_descriptor_lengths copy_selected_block_values \
  indexed_fetch_storage_read_and_write co_bound_arrays_and_scalar_pair_keep_independent_slots \
  --include-ignored --nocapture --test-threads=1
```

The compute test validates its authored SPIR-V, builds an offline library,
reopens the library and requirement in a fresh cache-only process with an
empty tool search path, and runs those bytes. It checks a miss, zero replay
compiles, independent per-lane texture, sampler and uniform-buffer selection,
a late replacement after dispatch encoding, invalid counts and views, and
the output guard. It covers both compiler optimization settings. It does
not certify a signed package or a Vulkan pipeline.

The separate storage test exercises 20-byte scalar-layout records, two
different lengths, trailing bytes, arrayLength, stores and late range
updates. Valid data accesses run under all three compiler bounds policies.
Additional out-of-range **data** probes check the explicit Metal policies
ReadZeroSkipWrite and Restrict. They establish no Vulkan result for an
undefined source access. The tests never dispatch an invalid descriptor
index.

The whole-block test copies two complete records from a fixed table into
a runtime table in reverse order. It checks the source and destination
allocations, including guard words around each visible descriptor range.

The image test selects a constant and a lane-dependent sampled image,
reads a different storage image, queries dimensions and writes a result
row. Both optimization settings check every texel in both images on the
M3 Ultra, including untouched rows. A texture view exercises residency.
Wrong usage and format are rejected before encoding.

The co-bound array test crosses two image indices with two sampler indices
in four lanes. A scalar pair in the same set uses the same numeric Metal
indices in the texture and sampler namespaces. The test also rejects a
sampler table that would overwrite the output buffer slot.

## Original stage readbacks

Point `PORT_TEST_VULKAN_SAMPLES` at the
[pinned Khronos Vulkan-Samples shaders directory](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
Only the ignored hardware test needs these external inputs.

```sh
CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  original_array_stages --ignored --nocapture --test-threads=1
```

The inventory checked all 592 files against Vulkan 1.3 and 1.4. Of the
520 vertex, fragment and compute inputs, 513 passed default validation.
The 24 of those declaring descriptor arrays comprise 3 vertex and 21
fragment stages. Two of the seven default failures are additional array
fragments that pass with `--scalar-block-layout` and require inline queries.
Keep them separate. Of the 72 other inputs, 71 passed default validation.
Seven use descriptor arrays in ray pipeline stages outside this test.

[The input digests](src/spirv_metal/extensions/arrays/samples.sha256)
cover the 22 stages that need no attachment or query lowering. Each input
passes a SHA-256 check and Vulkan validation before offline compilation.
The child process starts in cache-only mode with no source root or compiler
search path. It reopens stage metadata by key and links and draws with the
Metal 4 encoder. A cache miss must fail. The control vertex functions for
isolated fragments are also built offline.

On an M3 Ultra with Metal API and GPU validation, both optimization settings
passed all 22 stage readbacks with zero source compiles in replay. Each run
checks every pixel inside the scissor and the surrounding clear color.

* Three descriptor-heap pairs link both original stages. Four draws per
  pair vary frame, instance, independently selected sampler and the matrices
  needed to position the triangle.
* Six descriptor-indexing fragments check an unsized image table, including
  updates after encoding. Three profile fragments use combined descriptors.
* Three mipmap fragments select among samplers. The remaining four
  fragments cover a 225-element combined table, alpha composition across
  layers and two lighting variants.

The tests vary indices within one draw only for the HLSL nonuniform quads
and GLSL and HLSL profiles. Those stages declare the nonuniform sampled
image capability and decorate the sampled operand. Adjacent rectangles
select different entries with a constant index in each derivative quad.
Other draws use dynamically uniform indices. This avoids assigning meaning
to under-decorated divergence or unspecified implicit derivatives. See the
[Vulkan SPIR-V environment](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html).

The two remaining default-valid array fragments need the input-attachment
contract as well. The two scalar-layout exceptions need the inline-query
encoder. With both extensions registered, run the following checks using
the same pinned directory.

```sh
CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  mobile_network_with_descriptor_array original_scalar_layout_pairs \
  --ignored --nocapture --test-threads=1
```

These are stage proofs for specific pass state and draw inputs. They do
not demonstrate execution of a complete sample, signed delivery or direct
MoltenVK binding.
