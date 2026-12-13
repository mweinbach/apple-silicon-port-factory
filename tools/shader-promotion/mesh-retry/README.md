# Testing late depth predictions and hardware visibility on five color targets

This standalone Metal 4 experiment checks a proposed recovery path for
a fragment shader that predicts which quads will lose a **read-only**
depth equality test. It tests the consequences of a wrong prediction
with deliberately injected errors. It does not establish a safe depth
tolerance or enable any runtime option.

On a Mac with Xcode's Metal toolchain, macOS 26 or later, and an
Apple family 9 or later GPU with 32-wide compute pipelines, run

```sh
mkdir -p out
bash tools/shader-promotion/mesh-retry/run.sh out/mesh-retry-local
```

The output directory must be new. The script compiles the source offline,
then runs the same library with API and shader validation on and off.
It checks the pipeline validation state and both validation logs. It
retains the executable, AIR, library, sources, readback summaries and
SHA-256 manifests in the output directory. No game assets are required.

## Late depth prediction

The mesh stage draws three layers. The middle layer fails equality. The
last layer covers half the target and can replace the first writer.
The scissor leaves background pixels. The CPU predicts all five
RGBA8Unorm colors and the D32Float bits at every pixel for each of
three snapshots. The first is an ordinary draw. The second is a fresh
draw with the prediction enabled. The third is the result after the
GPU decides whether to repeat the ordinary draw.

A predicted rejection writes a marker to an existing scratch target.
The normal late depth test still runs. If the rejected fragment would have
written the final color, the marker survives. Another opaque writer can erase it. A legitimate color
or a background pixel can also equal the marker. Both must trigger a
conservative repeat.

The retry starts with the original three indirect dimensions. A
16-by-16 scan and a second reduction may suppress it only after
accounting for every pixel with no marker and no malformed tile.
The CPU checks the per-tile counts, the final totals, guard bytes,
indirect dimensions and the guest's immutable argument record. The
[Metal 4 indirect mesh API](https://developer.apple.com/documentation/metal/mtl4rendercommandencoder/drawmeshthreadgroups%28indirectbuffer:threadsperobjectthreadgroup:threadspermeshthreadgroup:%29)
takes an address. The three 32-bit counts are followed by a separate
diagnostic status word in the private retry buffer.

| Mode | What must happen |
|---:|---|
| 0 | Suppress the retry for a correct prediction. |
| 1 | Restore an incorrectly rejected last writer. |
| 2 | Suppress the retry after an opaque layer replaces the marker. |
| 3 | Repeat for a real foreground color equal to the marker. |
| 4 | Repeat when the last tile is missing. |
| 5 | Repeat for a background collision. |
| 6 | Repeat when the entire scan is missing. |
| 7 | Restore an incorrectly rejected first writer. |
| 8 | Suppress the retry with prediction disabled. |
| 9 | Detect the unrecovered marker when the original shader can discard. |

For each validation setting, the 12 extents give 108 supported cases
with exact final output. Of these, 36 must suppress the retry and 72
must repeat the original draw. There must be 24 actual repairs. The
12 discard controls are expected failures of recovery. The test
requires the error to remain observable in every one of them.

## Hardware visibility

The same script runs a second experiment with `--visibility`. An extra
draw uses the same mesh pipeline, scissor, sample count and read-only
D32 equality test as the full draw. Every surviving fragment writes
one. Repeated opaque writes accumulate the union without atomics. The
consumer reads the first scratch target. It can return the marker
only when an entire quad lacks a potentially visible non-helper lane.
All lanes of a retained quad continue through the derivative check
and the ordinary late depth test. The CPU checks the union as well as
the three color and depth snapshots.

Two layers overlap at 0.5. Two full layers differ from it by exactly
one representable float step in either direction. The test checks
scissored edges, primitive boundaries and odd heights. A half-period
stripe requires well-defined neighboring differences on both axes.
The test requires the following outcomes at all 12 extents.

| Mode | Visibility input | Required outcome |
|---:|---|---|
| 10 | Exact union | Suppress the repeat. |
| 11 | Missing strip | Restore all lost writers. |
| 12 | Empty mask | Restore all lost writers. |
| 13 | Last scan tile missing | Repeat. |
| 14 | Empty mask with a stale width | Shade normally and suppress the repeat. |
| 15 | Overestimate | Shade normally and suppress the repeat. |
| 16 | Real foreground color equal to the marker | Repeat. |
| 17 | Entire scan missing | Repeat. |

Each validation setting must finish with 96 exact cases, 36 suppressed
repeats, 60 repeats and 24 actual repairs. A separate 4× MSAA control
must decline the single-sample optimization and check every sample
of all six attachments before any resolve.

## Scope

This check assumes single sampling, complete opaque writes to every
color, no blending, no stencil, no depth writes, stable inputs and
identical rasterization. Repeating a draw cannot undo a previous
write to a buffer, a query, a blend accumulator or a pixel that the
original would discard. Never use the result to justify those cases.

The stripe check does not prove general derivative equivalence, descriptor
coverage, full-scene safety or a speedup. A compiler experiment with
real inputs still has to retain whole quads, validate all possible
resource accesses, compare every original attachment and account for
the copy, scan, barriers and retry in the measured work. Keep this
experiment separate from the [promotion checks](../README.md).
