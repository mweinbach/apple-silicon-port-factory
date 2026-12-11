# Checked gradient filters on Apple Silicon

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

## How the compiler removes work

* **Sparse tables.** Check the directory type, its owner, the inert
  record and the address range once. For each lookup keep the original
  declaration interval and the distinction between an explicit null
  and a hole. Form a safe address before the original fault branch.
  No member function can run on a null texture.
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
* **Filtering.** The one-tap case enters the existing short sampler with
  the longer of the original two texel differences. For two taps the
  square-view option requires matching width and height, an exact
  power of two between 2 and 32,768, and the corresponding sampler.
  Scale the input before inspecting the exponent. Divide the major axis
  by the view size before rescaling. The alternative order disagreed
  on 4,468,449 gradient pairs. Preserve the overflow fallback and
  the exact one-texel tie.

The `checked-views` profile keeps rectangular views eligible.
`checked-square-blends` does more work during the check and uses a
shorter fragment for square views. A rejected check still executes
the ordinary shader with the original bindings. Select the profile
using representative complete frames and revalidate after changing
the Metal toolchain.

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

The [fragment measurements](FRAGMENT_PERFORMANCE.md) distinguish
static instructions, checked GPU draws and complete frames. A successful
check on one set of descriptors says nothing about the next draw.
