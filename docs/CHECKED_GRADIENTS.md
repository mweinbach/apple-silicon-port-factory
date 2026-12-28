# Checked gradient filters on Apple Silicon

> **Archived (`legacy-rust`):** Pre-cutover shader investigation referencing the retired Rust `tools/shader-promotion/` harness and `crates/` archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag).

The ordinary and checked fragment functions come from the same linked
DXIL, with the same mesh stage, root layout, raster state, depth tests
and color attachments. The checked function is useful when a draw uses
a small subset of the texture formats and sampler modes supported by
the ordinary function. All of these options are experimental.

## How to try the checked path

Use the [resolved Cargo profiles](../tools/shader-promotion/COMPILER_BUILD.md)
and save both the Cargo JSON transcript and the tested executable. For
example, from the workspace root on an Apple Silicon Mac with the Metal
toolchain installed, use a new private directory for each build.

```sh
study=$(mktemp -d)
checker=tools/shader-promotion/fragment_profiles.py
profile=checked-views
flags=$(python3 "$checker" "$profile" --mesh)
cargo test -j1 --no-run --locked --target aarch64-apple-darwin \
  -p d3d12-metal --test gpu_native_bindings --features "$flags" \
  --message-format=json-render-diagnostics > "$study/build.jsonl"
```

Follow the [verification steps](../tools/shader-promotion/COMPILER_BUILD.md)
to select the executable from that transcript and check both feature sets.
The runtime feature enables routing. A translator alone cannot switch
the grid used by a render pass. Keep production and experimental caches
in separate roots. For rollback, run the original binary with its original
stage libraries and device archive. An incompatible archive must miss.

The [mesh grid probe](../tools/shader-promotion/mesh-grids/README.md),
[float bounds probe](../tools/shader-promotion/float-bounds/README.md)
and [gradient math probe](../tools/shader-promotion/gradient-math/README.md)
run without a game install. They exercise different assumptions. The
complete linked path needs the original DXIL, bindings and scene data.

## A decision for one draw

The compiler has to prove that a finite walk covers every candidate
selector. It follows constant and read-only buffer data, both sides of
lane-dependent control flow and recognized induction variables. An
unrecognized dependency or an unbounded selector prevents specialization.
Other exclusions include a computed depth or coverage output, conflicting
visibility instrumentation and unsupported sampler use.

The GPU checks the original draw arguments after earlier GPU writes.
One thread reads the tagged sparse directory, original root, selectors,
view metadata, mip counts, filters, LOD clamps and sampler bias. The
inert record at offset zero must be a null texture. A missing or
out-of-range selection, exhausted budget, incompatible view, unsupported
sampler or unresolved endpoint sends this draw to the ordinary shader.
This check never records a guest fault. An overestimate can include
an invalid descriptor that no fragment selects. The ordinary shader
still decides which guest accesses take place and which ones fault.

On success the pixel shader uses a shorter filter. It keeps explicit
sample locations, integer mip endpoints, the order of bias and ratio
limiting, and the checked single- or two-tap line. The filter retains
the original path for an unproved gradient. It preserves packed formats
by declining the draw before using the short path. The original
fragment and all its helpers remain in the library.

The runtime restricts the selector to eligible single indirect triangle
mesh draws. It requires native read-only inputs, a single sample, no
amplification stage, no respecialization and a fresh encoder boundary.
It keeps the draw arguments on the GPU. A private 32-byte record holds
two grids, a reason and a version. Only the chosen grid can have work.
The runtime resets the record before use, retains it through completion,
checks its version and shape, and records the selected or ordinary
decision after completion. Only the tests compare the six grid words
to a separate copy of the original input. The guest may overwrite the
source after the draw.

On the M3 Ultra, two consecutive indirect mesh dispatches with an
unchanged argument table could both use the first grid. The minimal
probe found 48 wrong results among 64 pairs for each affected policy,
including a mesh barrier on its own. The route therefore requires
Metal reflection to show a live mesh root in **both** pipelines and
reasserts that address before the second dispatch. A fragment binding
alone is insufficient. With Metal validation off and on, each run
checked 1,280 pairs, including 320 guarded pairs with no wrong pixels.
Keep the failing controls in the test.

### Ordering on Apple Silicon

In the host runtime, x86 total store order matters when a guest thread
publishes a command to another thread. The
[message-passing test](../crates/x86-runtime/src/emu/mem_litmus_tests.rs)
writes an eight-byte value at offset 13 across a 16-byte boundary, then
publishes an aligned flag. After observing the flag, the consumer must
see the complete payload. On the M3 Ultra the interpreter passed 1,000
such handoffs. Both the JIT and the AOT path passed 4,000 each. These
tests cover publication after the flag. They do not guarantee atomic
updates to a split field under concurrent access.

The opt-in [hardware TSO path](INTERPRETER_LOOPS.md#hardware-tso-on-macos)
only covers eligible interpreter transfer loops. Our handoff tests used the
software ordering path. Count a hardware run only after verifying successful
entry and restoration on the same thread. Keep the CPU path fixed within
each shader comparison.

The [Metal command encoder](../crates/d3d12-metal/src/metal/cmdlist/fragment_filters.rs)
has a separate obligation. Make prior device writes visible to the
check, then make its chosen arguments visible to the indirect draws.
Keep both barriers and resource-alias visibility. An x86 memory-ordering
choice on a CPU thread cannot establish either GPU dependency. See
[Metal resource synchronization](https://developer.apple.com/documentation/metal/resource-synchronization).

### Checking saved attachments

Use the [sample reader](../tools/shader-promotion/FRAGMENT_SAMPLES.md)
to verify the replay receipt and every saved attachment. The comparison
keeps all bits of each 32-bit word, including signed zeros. Repeated
renders can reference one saved image. Count those as repeated checks of
the same content and report the number of distinct images separately.

## How the compiler removes work

* **Sparse tables.** Check the directory type, its owner, the inert
  record and the address range once. For each lookup keep the original
  declaration interval and the distinction between an explicit null
  and a hole. Form a safe address before the original fault branch.
  No member function can run on a null texture.
* **Sparse ranks and fault order.** The checked page can count occupied
  records before its aligned group once. Rebase both membership masks
  by the same displacement. A gap in the selected suffixes can contain
  a real texture, so its occupancy still contributes to rank. A live
  consecutive run can share the first rank only if every member passed
  the walk. The checked word offset fits in 32 bits when three times the
  maximum slot fits. The base address stays 64-bit. Keep dense offsets
  on their original path.
* **Missing requests.** On group failure, the mask only contains bits
  for requested slots. A low or high bit scan finds the first failure
  in a final sequence of increasing or decreasing registers. Resolve
  earlier requests in reverse instruction order. If registers 3, 0 and
  4 were requested in that order and all are missing, report 3.
* **Quad loops.** For a bounded, read-only loop with no internal quad
  operations, a lane can stop at the first denied access. Record the
  iteration and site, then arbitrate once after the loop. The walk
  must bound the actual counter. An invalid descriptor remains a guest
  fault when its access executes.
* **Buffer reads.** For an admitted expression, the walk checks the
  actual buffer address, byte range and stride. A consumer outside
  that proof keeps its own guard. No pointer check on a root CBV can
  establish the length of a different table entry.
* **Loop copies.** At a single latch, compute the next values once as
  parallel copies. Reuse an exit copy only when the same operand is
  already in that snapshot and the old header value cannot escape.
  A denied lookup still bypasses the latch. The separate
  `loop-defaults` option recognizes a zero-trip edge with literal
  results. It cannot initialize arbitrary unobserved lanes.
* **Mip levels.** The compiler can use numeric extrema for an isolated
  expression whose only consumers are the proved level conversion
  and the fractional blend weight. The independent float test found
  16,252,928 raw bit differences. It found none in those two consumers.
  A bitcast or an additional user blocks the change. A checked nonempty
  view also allows the base width and height to be queried directly.
* **Last valid index.** On the checked fragment, the live square view
  proves positive width, height and level count. A derived dimension
  inherits the proof only if its level is capped by the same base view.
  In this scope the signed maximum of zero and the dimension minus one
  reduces to the subtraction. A 2D depth component, an uncapped level
  or an unrelated coordinate can still be zero. Keep their clamps and
  the original checks in the ordinary fragment.
* **Filtering.** The one-tap case enters the existing short sampler with
  the longer of the original two texel differences. For two taps the
  square-view option requires matching width and height, an exact
  power of two between 2 and 32,768, and the corresponding sampler.
  Scale the input before inspecting the exponent. Divide the major axis
  by the view size before rescaling. The alternative order disagreed
  on 4,468,449 gradient pairs. Preserve the overflow fallback and
  the exact one-texel tie.

* **Observed float values.** Follow all users of a candidate through
  the verified instruction graph. An operation that can expose the sign
  of a zero or the payload of a NaN blocks the corresponding rewrite.
  The [float probes](../tools/shader-promotion/README.md) compare raw words as
  well as the affected consumers. Preserve the output of every observable
  use, including stores and bitcasts.
* **Repeated gradient samples.** A checked square plan carries the axis,
  scale and last one-tap level. An isotropic call can enter the same
  helper through the one-tap case. Zero and nonfinite gradients also
  retain that path, including its original LOD calculation. A quarter
  span replaces two successive halvings only in the checked two-tap
  filter. The texture must pass the null check before the helper
  accesses any of its members. Use a shorter vector only when every
  reachable use of the interpolated result fits in that prefix.

The `checked-views` profile keeps rectangular views eligible.
`checked-square-blends` does more work during the check and uses a
shorter fragment for square views. A rejected check still executes
the ordinary shader with the original bindings. Select the profile
using representative complete frames and revalidate after changing
the Metal toolchain. The later `checked-rank-bounds` profile includes
the sparse rank and single-tap changes. `checked-rank-blends` omits
`normal-bounds`. Check the feature names as well as the count. For
example, `checked-ranks` and `checked-plane-bounds` each have 83
compiler features but produce different programs.

## Verification on the M3 Ultra

The runtime fixture exercises the selected and ordinary grids, empty
dispatches, explicit null records, holes, a skipped invalid selector,
a real failing selection and incompatible samplers. A separate test
builds six pipelines from three stage conversions. A fresh process with
conversion and pipeline compilation denied read the three cached stages
and hit all six device pipelines. An empty device archive failed on
the first missing mesh pipeline. A debug-layer archive that Metal could
not serialize was excluded from that test. Keep the validation runs
and the production archive check separate.

The `checked-rank-bounds` build with the last-index change in
`9217373ec` ran nine fixture groups twice, once with API and GPU
validation and once without. Each mode checked 101 draw reports.
The cold shader cache recorded 69 conversions and zero hits. A fresh
process recorded 69 hits and zero conversions. Removing a required
mesh entry produced the expected miss.

For each of two captured fragments the compiler proved 12 positive
extents and retained eight other clamps. The six checked configurations
per fragment each lost eight signed maxima in reachable AIR. In the
full configuration, the ordinary material went from 3,081 to 3,073
operations with 117 branches and 31 selects. The cutout material went
from 3,225 to 3,217 with 129 branches and 33 selects. Counts include
called helpers. The change has no measured frame-time claim.

The [fragment measurements](FRAGMENT_PERFORMANCE.md) distinguish
static instructions, checked GPU draws and complete frames. A successful
check on one set of descriptors says nothing about the next draw.
