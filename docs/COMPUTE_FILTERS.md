# Lighting compute shaders on Apple Silicon

> **Archived (`legacy-rust`):** Pre-cutover shader investigation referencing the retired Rust `tools/shader-promotion/` harness and `crates/` archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag).

The two lighting captures test different kernels from the
[fragment comparison](FRAGMENT_PERFORMANCE.md). A is
`fillLightBufferDirectLightCS` and reads the environment through `t15`.
B is `shadeCS` and reads a cube at `t7`. Neither original dispatch
traverses an acceleration structure. The second consumes ray records
and earlier hit distances. Measure traversal upstream.

## Rebuild a native comparison

The [offline example](../tools/shader-promotion/examples/compute_air.rs)
takes a portable PSO manifest directory, the full compute recipe key,
one profile and an unused output directory. Work in private storage.
The outputs contain shader code derived from your inputs. Use a checkout
with the locked dependencies and Metal tools for macOS 27 and Metal 4.1.
From the repository root, set `PSO_MANIFEST` and `STUDY` and make an
inventory in the new study directory.

```sh
set -eu
umask 077
mkdir "$STUDY"
cargo run --quiet --locked --offline -j1 \
    --manifest-path tools/shader-promotion/Cargo.toml \
    --bin shader-study-identity -- inventory "$PSO_MANIFEST" >"$STUDY/recipes.txt"
awk '$1 == "recipe" && $4 == "compute" {print $2, $6}' "$STUDY/recipes.txt"
```

Choose the compute recipe whose `cs=` hash matches your original DXIL.
Set `RECIPE` to the 32-digit key in the first column of the filtered list.
In the same shell run

```sh
for profile in control40 control41 base40 base41 runs41 terms41 both41 fold41
do
    d="$STUDY/$profile"
    cargo run --quiet --locked --offline -j1 \
        --manifest-path tools/shader-promotion/Cargo.toml \
        --example compute_air -- "$PSO_MANIFEST" "$RECIPE" "$profile" "$d"
    xcrun metal-objdump --metallib --disassemble "$d/kernel.metallib" >"$d/kernel.ll"
    python3 tools/shader-promotion/air_branches.py "$d/kernel.ll" \
        --module-list >"$d/branches.json"
    python3 tools/shader-promotion/air_liveness.py "$d/kernel.ll" \
        --module-list --details >"$d/live.json"
done
```

Look under `modules.port_compute` in each result.
The [inventory](../tools/shader-promotion/README.md)
identifies the original recipe. The reader requires a clean record stream
and checks the hashes for the selected DXIL and root signature.
The compiler compares reflection, entry,
resource accesses, ordering and refinements against the control.
`report.txt` records the toolchain, compile key, hashes and actual
pass counts. No variant enters a runtime cache. Archive hits and shader
correctness require separate execution checks.

The suffix selects Metal 4.0 or 4.1 with the same deployment target.
`control` pins the ordinary compiler passes. `base` selects an experimental
set covering branch regions, checked wave width, buffer reads and exact
texture filters. The source lists every flag. `runs41` groups adjacent
checked SRV fields. `terms41` reuses the weights after inactive cube
taps have been masked. `both41` combines those changes and `fold41` adds
single normalization with discarded bits retained for rounding.

A checked width can eliminate a wave-size query. Before any dispatch,
derive `ComputeWaveRequirement` from the original DXIL and check the final
Metal pipeline's execution width, including after specialization or archive
lookup. Do this even if the optimizer removed the last wave instruction.
The [native compiler guide](../crates/dxil-metal/src/native_dxil/README.md)
describes the per-pass proof obligations.

This path requests `-fno-fast-math` and `-ffp-contract=off` from the
targeted offline Metal compiler. Precision in an explicit `fma` is part
of the calculation. Implicitly combining another subtraction and product
can change the last bits. See [Metal Shading Language §§1.6.3 and 8](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
for allowed arithmetic and conversion behavior. For in-process probes,
set both [math mode and floating-point functions](https://developer.apple.com/documentation/metal/mtlcompileoptions/mathmode)
explicitly to safe and precise.

[Hardware TSO](INTERPRETER_LOOPS.md#hardware-tso-on-macos) concerns
guest CPU loads and stores. It cannot replace a shader barrier or a
Metal resource dependency. Hold the CPU execution mode constant when
comparing frame time.

## Where the branches went

| Kernel | Library | AIR ops | Entry | Total | Conditional | Switches | Selects | Peak words |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A | Recorded | 4,325 | 272 | 272 | 124 | 9 | 18 | 157 |
| A | `control40` | 34,244 | 2,680 | 2,700 | 1,333 | 8 | 2,897 | 428 |
| A | `control41` | 34,244 | 2,680 | 2,700 | 1,333 | 8 | 2,897 | 428 |
| A | `base40` | 7,269 | 271 | 407 | 190 | 8 | 258 | 168 |
| A | `base41` | 7,177 | 271 | 402 | 187 | 8 | 247 | 168 |
| A | `runs41` | 7,153 | 259 | 390 | 183 | 8 | 247 | 168 |
| A | `terms41` | 7,159 | 271 | 396 | 184 | 8 | 247 | 168 |
| A | `both41` | 7,135 | 259 | 384 | 180 | 8 | 247 | 168 |
| A | `fold41` | 7,119 | 259 | 384 | 180 | 8 | 245 | 168 |
| B | Recorded | 1,876 | 66 | 66 | 35 | 0 | 9 | 111 |
| B | `control40` | 9,506 | 957 | 977 | 481 | 5 | 677 | 218 |
| B | `control41` | 9,506 | 957 | 977 | 481 | 5 | 677 | 218 |
| B | `base40` | 5,317 | 157 | 354 | 177 | 4 | 252 | 180 |
| B | `base41` | 5,217 | 157 | 349 | 174 | 4 | 241 | 180 |
| B | `runs41` | 5,193 | 145 | 337 | 170 | 4 | 241 | 180 |
| B | `terms41` | 5,199 | 157 | 343 | 171 | 4 | 241 | 180 |
| B | `both41` | 5,175 | 145 | 331 | 167 | 4 | 241 | 180 |
| B | `fold41` | 5,154 | 145 | 331 | 167 | 4 | 238 | 180 |

Count each statically reachable function once. The entry column includes
only `br` in the entry. Total includes helpers, and conditional is a
subset of total. Switches and selects are separate operations. The
[peak estimate](../tools/shader-promotion/AIR_LIVENESS.md) counts live
32-bit words in the entry. AIR cannot establish a dynamic execution count,
physical register allocation or GPU time.

For each shader, grouping static fields removed 12 reachable branch
sites. Reusing the masked cube terms removed another six in a helper.
That explains how A can have fewer entry branches than the converter
while still carrying more control flow overall. B retains separate paths
for checked volumes, level selection and cube filtering. Adding these
static paths together overstates the work of any invocation that takes
only one path.

## Hardware reads and spatial precision

The native filter can use a hardware point sample at an authenticated
texel center or read an adjacent pair from a real mip. A hardware
linear sample also chooses how to round the weighted color. Those
decisions affect the result even when all addresses are correct.

In a replay of the original RG11B10Float views, every hardware linear RGB
triple round-tripped through binary16. The independent model decodes the
packed texels, forms the spatial sum on the 1/256 grid and blends the
selected mips in float. The table counts directions once, including
fractional levels. A nonuniform footprint has at least two distinct
packed words with positive weight.

| Input | Directions | Nonuniform | Hardware exact on nonuniform | Nonuniform crossing a corner | Exact on those corners |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 1,053,889 | 972,345 | 134 | 524,930 | 0 |
| B | 76,888 | 65,824 | 3 | 19,953 | 0 |

The precision problem also occurs away from seams. On one axis take
two legal red values 1 and 2⁻²⁰. Their midpoint is 1/2 + 2⁻²¹,
representable in binary32 and lost if rounded to binary16. The format,
sampler and mip range alone do not prove that linear filtering preserves
the required bits. Equal active texels in one capture cannot establish
that property after a write, a view change or descriptor reuse.

[D3D11.3 §7.18.12](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
describes both the ideal cube-corner distribution and a permitted
two-neighbor split. This study uses the ideal thirds model throughout.
At a captured 1 × 1 mip, the exact red value was 691/512. The hardware
returned 1.40625, consistent with assigning the missing tap to the
primary face. That single observation cannot define a rule for the GPU.
Keep the reference, the recorded converter and direct hardware results
separate. Exercise the [cube reads](../tools/shader-promotion/cube-reads/README.md)
and [packed accumulator](../tools/shader-promotion/packed-accumulator/README.md)
with their negative controls before timing any new route.

### Point transport and volume filtering

The [paired volume test](../tools/shader-promotion/filter-grid/README.md)
uses the same finite RG11B10Float values in a packed texture and an
exact expansion to RGBA32Float. Coordinates are representable on a
1/256 texel grid. The reference accumulates integer products and
rounds once to binary32. Each cell below counts different RGB
components out of 786,432 in one M3 Ultra run.

| Operation | RG11B10Float | RGBA32Float |
| --- | ---: | ---: |
| Read, nearest at center, linear at center, or adjacent read | 0 each | 0 each |
| Linear on X | 681,576 | 17,939 |
| Linear on X and Y | 779,158 | 16,134 |
| Linear on X, Y and Z | 781,206 | 567,704 |

The raw results repeated byte for byte with Metal validation enabled.
A second CPU implementation using successive exact integer differences
reproduced every count. On the midpoint above, red was `0x3f000000`
for the packed sample and `0x3f000008` for the expanded sample. Even
the expanded texture differed by one binary32 step at some other
one-axis positions. Changing storage alone cannot guarantee exact
interpolation. Use the point reads with explicit weights where the
proof requires that precision. These counts measure a synthetic grid
and do not estimate the fraction of affected game pixels.

## A reflection error sensitive to one rounding step

A focused replay of B followed one ray through two volume lookups. A
separate diagnostic buffer captured 32 words from the normal decode,
reflection basis, position, volume projection, color and final distance.
In ordinary and validated runs all 32 matched an independent CPU
calculation. The instrumented and original native runs agreed on all
586,316,824 retained bytes. This establishes the arithmetic of one
invocation. The disagreement with the recorded output remains.

An affine normal decode multiplies a 12-bit code by the binary32
approximation to 2/4095 and subtracts one. For example, use 1868 and
the scale `0x3a000801`. The exact expression with this rounded scale is
−376530477/4294967296. Rounding the product first gives `0xbdb38b30`.
Rounding once gives `0xbdb38b31`. Both choices can affect a later
address calculation. [The regression](../tools/shader-promotion/test_sum_orders.py)
uses a separate binary64 calculation to check the
[integer model](../tools/shader-promotion/SUM_ORDERS.md) on all inputs.
Fusing changes 2,558 of 4,096 codes for the 12-bit scale and 1,147 of
2,048 for the 11-bit scale.

Changing just the Y decode or fusing just one product in a subsequent
matrix sum restored this pixel's recorded color. Either change moved
the distance from 1071 to 969.5. Its recorded value was 972. Fusing the
other product in the sum left both values at the native result. The
following counts cover the entire dispatch, including pixels where the
original result already agreed.

| Contracted expression | Mismatched bytes | Color pixels fixed | Color matches lost | Distance pixels fixed | Distance matches lost |
| --- | ---: | ---: | ---: | ---: | ---: |
| None added | 83,639 | 0 | 0 | 0 | 0 |
| First product in the sum | 83,634 | 3 | 0 | 1 | 2 |
| Second product in the sum | 83,642 | 0 | 0 | 0 | 3 |
| Y decode | 83,630 | 6 | 4 | 6 | 4 |
| Both decodes | 83,627 | 12 | 5 | 10 | 6 |

Count a fix only when every byte of that pixel in the given resource
becomes correct. Count a loss on the reverse transition. A change from
one wrong value to another contributes to neither count. The same
transitions occurred with shader validation enabled. All 14 modified
variants failed the comparison against the native control. None
reproduced the saved postimage. Keep the contraction policy unchanged.

## Execution gate

Each mode replayed the original dispatch and compared the same resource
byte ranges. The runs included the native control, `base41`, `terms41`,
`runs41` and `both41`. Shader validation ran in a separate process.
The table gives byte differences from the saved postimage.

| Kernel | Bytes compared per replay | Native control | Each of the four trials | Recorded library, ordinary | Recorded library, validated |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 208,679,032 | 2,823,399 | 2,823,399 | 0 | 186 |
| B | 586,316,824 | 83,639 | 83,639 | 0 | 2 |

All four trials matched the native control byte for byte in both modes.
The original recorded libraries also varied under validation, by far fewer
bytes. A separate comparison included the `fold41` sources from the AIR
study. The folded result also matched the native control on every byte
of A and B in both modes. Neither kernel passes strict parity. These
untimed checks cannot rank the implementations.

Keep these changes opt-in. Require independent agreement on the disputed
bytes, new negative tests and the [paired promotion checks](../tools/shader-promotion/README.md)
on matching work in both training and held-out scenes. The
[readiness matrix](SHADER_READINESS.md) tracks broader API coverage.
