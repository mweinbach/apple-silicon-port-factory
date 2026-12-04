# Missing inputs to native DXIL phis

The native translator accepts a missing phi input only when the choice on
that edge cannot affect an observation. Both `native_dxil::translate` and
`native_dxil::translate_unoptimized` check this. The Metal emitter repeats
the proof on the final graph, including linked stages. No public interface,
producer policy or serialized format changes. The existing source fingerprint
in `dxil-metal/build.rs` gives the changed compiler a fresh cache identity.
Regenerate native artifacts under that identity before cache-only deployment.

## What the compiler proves

* A [phi](https://llvm.org/docs/LangRef.html#phi-instruction) reads the
  predecessor's operands in parallel. Start with one missing incoming
  operand. Follow uses dominated by that join until the next execution of
  the join. Every feasible copy to another phi starts a fresh obligation
  on its own incoming edge. This includes back edges and self copies.
  Visiting each predecessor and result pair once covers cycles. Exceeding
  the work budget declines translation.
* Recover branch decisions along a chain of unique predecessors. Keep
  only facts about definitions that remain current. At inner joins include
  all possible back edges before deriving facts. Integer zero tests,
  equality, extensions, boolean operations and sibling phis can exclude
  edges. For example, `(x & 3) == 3` implies `(x & 1) != 0`. It says
  nothing about bit 2. Conversely, a nonzero masked result guarantees a
  nonzero result for a mask containing **all** those bits. The proof keeps
  at most one such nonzero mask per word. A switch loses its default edge
  only if every integer in the proven unsigned range has a case. A named
  case can still reach the default block.
* A [select](https://llvm.org/docs/LangRef.html#select-instruction) emits
  Metal's conditional operator. An unchosen arm can be ignored. A missing
  condition fails. A small list of total scalar operations may carry the
  missing value onward. All paths to an observation must still be excluded.
  Branches, potentially unsafe arithmetic, addresses, samples, derivatives,
  cross-lane reads and outputs fail this proof. The separate wave election
  proof still handles a broadcast with a defined leader.
* The emitter skips the missing copy. A parallel copy or eager scalar
  expression may still read a temporary whose bits provably cannot be
  observed. Only then does Metal get initialized backing storage for that
  source. The proof never uses an initializer as a fact.
* One compute pattern also permits a conditional group-shared store.
  Exactly one local invocation publishes a literal-valued flag phi and
  direct, separately allocated scalar fields. A group memory barrier with
  group sync precedes the common flag read. Each affected field must have
  one store, no aliases or atomics and no possible reader before sync or
  on the wrong flag arm, including after reconvergence. The emitter guards
  that store with the writer's flag. Barrier placement, convergence checks
  and the reader's control flow stay intact.

See [the verifier](../../crates/dxil-metal/src/native_dxil/guards.rs),
[edge analysis](../../crates/dxil-metal/src/native_dxil/guards/edge.rs) and
[shared memory checks](../../crates/dxil-metal/src/native_dxil/guards/shared.rs).
A decline names the missing edge and the possible observation. A reported
path is conservative. It need not occur in a particular draw.

## Portable inventories

Read-only `native-coverage --json` runs used the same manifests before
and after this change, starting from `f5d8e031`. Counts below are whole
recipes that translate and first compute declines for a possibly live
undefined value. Translation alone establishes no pipeline or draw result.

| Manifest digest | Recipes | Translated before | Translated after | Compute declines before | Compute declines after |
| --- | ---: | ---: | ---: | ---: | ---: |
| `f90dc5b742aad6eaf4912fe28716b01d` | 1,464 | 1,398 | 1,406 | 9 | 1 |
| `cf4585e44ddabd32bbe67ab329c0a954` | 6,286 | 4,399 | 4,400 | 5 | 4 |

All 12,619 previously translated stage occurrences retained their Metal
source hashes. No recipe lost translation. Across native input formats,
569 of 581 compute recipes now translate in the first manifest and 503
of 514 in the second. The DXIL-only corpus test reports 561 and 503
respectively, with zero unexpected errors. Eight first-manifest inputs
use legacy bytecode.

The first eight additions carry optional values through a loop. One
remaining compute shader switches on the low two bits of a texture value
with cases only for 0, 1 and 2. The missing input on 3 feeds a texture store.

In the second manifest compute shader `d5435abc5d8115716ec5735cc19bc606`
publishes four optional words and a completion flag. The compiler guards
those stores and retains the flag and barrier. This also needs the scoped
loop emission on the integrated base. Four other compute shaders switch on
dispatch thread Z with cases 0 through 7. Z can be 8 under the recorded
contract. The preceding XY test can pass and constant-buffer row 32 is
in bounds. A dispatch limit would need to be enforced wherever this
pipeline runs.

### Why the ordinary graphics recipes still decline

Disassemble the original stage blobs with DXC and follow the first
missing phi, its incoming branch and its uses. Grouping by the ordinary
graphics recipe's first blocker gives two cases. The earlier inventory
on `c581da69` reached this check on 1,594 recipes, split 1,183 and 411.
The integrated base reaches another 110 after earlier checks succeed.

| Recipes | Distinct pixel shaders | Missing path permitted by the recorded bindings |
| ---: | ---: | --- |
| 1,285 | 413 | Independent tests of bits `0x2000` and `0x4000` in one constant-buffer word can both succeed at `0x6000`. A value from the join feeds color output. |
| 419 | 202 | Three comparisons of a constant-buffer float against 0, 1 and 2 can all fail at finite 3. The value feeds a texture sample. |

A separate walk of the original listings found a path in each of the 615
shaders. It fixed the flag word to `0x6000` or the selector to 3 for
direct mask and equality tests, followed the matching predecessor operand
at each join and left unrelated branches open. It did not establish the
feasibility of all other branch conditions or whether any application
draw takes those paths.

For example, in DXC's listing of `d0ecc6694dd82937e542f94f2d26e9c8`
the two tests read `%99`. The skipped edge from block 583 leads through
`%4242`, `%5179`, `%5191`, `%7405`, `%7414`, `%7417` and `%7420` to the
output. Entering block 437 from 198 sets `%441` to one. The multiplier
`%452` can therefore preserve the missing contribution. In
`6e06623324b1671e559e55a1314e3a80` the three tests read `%161` from row
30. Follow the edge from block 788 through `%792` and `%803` to the
sample. Its coordinate scale `%129` comes from a separate row, 21.

The manifest provides no invariant about the buffer contents across
draws and updates. A snapshot or a customary enum range would be
insufficient. Six tessellation recipes with three other pixel shaders
have the same flag path to color output. That brings the stage count to
1,710 occurrences.

## Reproduction

The [compute](../../crates/dxil-metal/src/native_dxil/fixtures/guard_flow.hlsl)
and [pixel](../../crates/dxil-metal/tests/fixtures/guard_pixel.hlsl)
fixtures are authored HLSL. Each file gives DXC regeneration arguments.
The checked-in unsigned blobs reproduce with the repository DXC driver
and the DXC library distributed with UE 5.7. The open-domain variants
are translation rejection tests only. One library test varies two masks
in the imported pixel graph. It compares 462 combinations of predicates
against all eight possible three-bit words. A missing value is observable
in 315 combinations and excluded in 147. A separate local run generated
364 pixel variants with DXC. Both translation modes accepted the 78 safe
variants and declined the 286 observable ones. The generated batch stays
outside the repository.

Another regression inserts a two-iteration inner loop. On the back edge
the loop flag becomes false and a sibling phi can copy its previous true
value. This must still decline if that copy exposes a missing payload.
The test covers both direct use and a payload carried by a self copy.

The ignored tests below require a Metal 4 Mac, the Apple SDKs and, for
the reference comparison, Metal Shader Converter. The draw compares all
three attachments against independent expected pixels in both native
modes. The compute comparison checks both native modes and the reference
producer against expected words.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/out/guard-tests/shaders" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$PWD/out/guard-tests/pso" PORT_PSO_MANIFEST=0
host=aarch64-apple-darwin
cargo test --locked -p dxil-metal --lib --target "$host" -- --test-threads=1
cargo test --locked -p dxil-metal --lib --target "$host" -- \
  --ignored --test-threads=1 native_dxil::tests::gpu::defined compile_guarded_libraries
cargo test --locked -p dxil-metal --test native_dxil_graphics --target "$host" -- \
  --ignored --test-threads=1 draw_guarded_pixel
PORT_SHADER_COMPILER=native PORT_SHADER_TARGET=macos-27.0 PORT_REQUIRE_NATIVE_TESTS=1 \
  cargo test --locked -p d3d12-metal --test gpu_mesh --target "$host" -- \
  conditionally_defined_outputs --test-threads=1
cargo check --locked -p dxil-metal --lib --no-default-features --target "$host"
cargo check --locked -p dxil-metal --lib --no-default-features --target aarch64-apple-ios
cargo check --locked -p dxil-metal --lib --target aarch64-apple-ios
```

With a local portable manifest directory containing `records.p2m` and
`blobs/`, set `PORT_NATIVE_DXIL_MANIFEST` to that directory. Save the
coverage JSON separately at each revision. Match by `portable_recipe_key`
and compare stage hashes and blockers. For the two build checks set
`key` to a newly translated recipe key, for example
`f097c6546ecf63d6d4cc3adc7c52eaa7` in the second capture. Run those
checks with `PORT_SHADER_BACKEND` unset. For a dispatch also set
`PORT_NATIVE_DXIL_CASES` to the directory of trusted cases.

```sh
cargo build --locked -p d3d12-metal --example native-coverage --target "$host"
coverage="$CARGO_TARGET_DIR/$host/debug/examples/native-coverage"
PORT_SHADER_BACKEND=cache-only "$coverage" --json "$PORT_NATIVE_DXIL_MANIFEST" > coverage.json
PORT_SHADER_TARGET=macos-27.0 "$coverage" --pso --validate-recipe "$key" --json "$PORT_NATIVE_DXIL_MANIFEST"
PORT_SHADER_TARGET=ios-26.0 "$coverage" --metallib --validate-recipe "$key" --json "$PORT_NATIVE_DXIL_MANIFEST"
cargo test --locked -p dxil-metal --lib --target "$host" -- \
  translate_manifest --ignored --test-threads=1 --nocapture
cargo test --locked -p dxil-metal --lib --target "$host" -- \
  compare_memory_cases --ignored --test-threads=1 --nocapture
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess PORT_SHADER_TARGET=macos-27.0 \
  PORT_SHADER_CACHE=0 PORT_PSO_CACHE=0 PORT_SHADER_CACHE_FALLBACK=0 \
  PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0 \
  cargo test --locked -p dxil-metal --lib --target "$host" -- \
  dispatch_compiled_memory_cases --ignored --test-threads=1 --nocapture
```

The last test uses the production compiler and loads its library and
reflection through a cache-only lookup after warming memory. Compare
the printed `artifact_key` and `metallib_hash` with the selected compute
stage in the macOS `--pso` report from the same build and SDK. This test
is separate from the source-mode and converter comparison.

### Optional inputs for the local case reader

Start with the [singleton case format](../../crates/dxil-metal/NATIVE_DXIL_MEMORY.md#replaying-a-portable-compute-recipe).
Use only trusted, fully bound, in-bounds cases. The test reader adds the
following options.

* A read-only 2D array or 3D texture takes width, height and slice count
  or depth in its `.size` file. Supply one mip of tightly packed RGBA32
  float or unsigned integer words, little endian, in increasing plane order.
* For a finite dynamic table selection of read-only 2D texture SRVs
  without comparison sampling, `tN.S.repeat` contains two decimal integers.
  The first names the source register in space S. The second must equal
  the exact candidate count starting at N. For example, `0 4` binds the
  image from `t0.S` and `t0.S.size` to all four slots. Overlaps must
  bind the same image. This exercises a selection with identical contents.
  It cannot distinguish two indices within that range.
* A table-bound integer typed buffer takes one word per element in the
  ordinary binary file. The reader creates a signed or unsigned R32 view
  over the whole allocation. Separate UAV counters are unsupported here.
* Optional `unchanged/<name>/` directories under a positive case hold
  complete inputs, group counts and expected outputs for the same shader
  and root. Every word must stay unchanged. The parent must still change
  at least one output word.

### Hardware checks with private inputs

The tests used original blobs and roots with synthetic resources. For
the eight additions in the first capture, each dispatch used one group
of 8 by 16 lanes over 16 by 16 images. The addressing patterns cover the
first eight columns or alternating columns by row parity. Four slices select all
sixteen skip and define patterns using bit Z of `floor(x/2) + 3*y`. A
defined slice uses material `(y+z) % 2` and distance `3+z`. A skipped slice
uses ID 65535 and distance 12. Row 15 uses the early exit ID 65534 on
slice zero. With lights disabled the expected active color is black with
alpha one and all four distance channels equal 2 plus the mean distance.
Early exits clear the color and preserve the second image. Inactive pixels
retain the initial values `(-17,-17,-17,-17)` and `(2,3,4,5)`.

On an Apple M3 Ultra with Metal validation, both native modes and the
reference producer matched the expected words on all 24 dispatches,
including untouched regions and read-only resources.
Reducing one declared span by one failed before dispatch. Flipping one bit
of an expected image failed at the changed word. A separate local lighting
test on two of the originals exercised nonzero material-dependent color.
It used an absolute tolerance of `2e-6` on positive RGB and numerical
equality elsewhere. In each native mode, 236 words on one shader and
231 on the other differed from the reference producer. The largest
observed absolute RGB difference was approximately `2.98e-8`.

For the second capture, DXC lists missing operands on the empty and
exhausted paths into phis `%47` through `%50`. The completion flag
`%51` is defined on all three edges. The four output checks used a single
group of 64 lanes, one R32 unsigned source, one R32 signed accumulator
and a table of 16-byte work records. The CPU calculation reserved work
after an exhausted record, selected sparse lanes on both halves of the
group, multiplied each contribution by the signed weight and `2^23`,
truncated and added it to the corresponding accumulator word. One case
used two batches of float values. The other reserved three batches,
processed the one remaining batch of packed values and used a negative
weight. Two controls took the empty and exhausted edges and preserved
all words. Both native modes and the reference producer matched every
word on all four inputs, including reservation counts and padding.
The reader also rejected an unchanged case presented on its own.

### Offline libraries and pipeline checks

Both native modes built libraries for the nine originals targeting
macOS 27 and iOS 26. All 36 libraries passed the deployment target check.
The production `native-coverage` path also built all nine iOS libraries
and linked all nine macOS compute pipelines. On macOS 27.3 with Xcode
27.3 the cache-only lookup returned libraries matching the artifact keys
and byte hashes of the linked stages. Loading those libraries and running
the same eight plus four cases matched all expected words. Only the Mac
ran the shaders.

No application assets or case images are included here. These checks use
synthetic bindings and do not measure application frames.
