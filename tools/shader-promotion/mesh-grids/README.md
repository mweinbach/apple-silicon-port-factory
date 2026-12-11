# Checking two consecutive indirect mesh grids

Run this on an Apple family 9 or later Mac with Metal 4 and the Xcode Metal toolchain. Choose a new output directory.

```sh
mkdir -p out
bash tools/shader-promotion/mesh-grids/run.sh out/mesh-grids
```

The standalone test uses original test shaders and a 4 by 2 pixel RGBA16Float target.
Each mesh group adds one triangle covering the target. The CPU predicts the
exact half bits for red, green and total group counts. It verifies every pixel,
row padding, both argument records, the immutable source and all guard words.
Changing both the color and the grid catches a repeated draw even if an
opaque second writer would have hidden it.

For each validation setting the program checks four kinds of pipeline.

| Kind | Mesh root | Fragment root |
|---|---|---|
| 0 | Live | Absent |
| 1 | Declared and unused | Absent |
| 2 | Absent | Live |
| 3 | Absent | Absent |

Metal binding reflection must agree with the expected mesh usage. A draw can
read a root in the fragment stage while the mesh stage has no live binding.
Each pair of shaders runs with the same and different pipeline states,
CPU and GPU argument producers, one allocation and two allocations, and
eight pairs of three-dimensional grids. The inputs include all-zero grids,
one zero dimension, nonempty grids of different sizes and equal grids.

The program records 64 cases per row. Five rows have required output.

* `split` ends the first encoder, stores its color, then loads it in the
  next encoder. All four pipeline kinds must pass.
* `refresh-root` sets the same GPU address at index 2 in the currently
  bound argument table before the second indirect command. This is a
  required pass only for kind 0, where the mesh actually consumes the root.

The remaining 15 rows expose counterexamples. They test leaving the table
unchanged, rebinding it without refreshing the address, inserting a
mesh-to-mesh barrier, and refreshing an address without a live mesh
binding. They do not assume a particular driver will exhibit a bug.
Their wrong cases and pixel counts are always printed. The two validation
runs must agree, including on those diagnostics.

On the tested M3 Ultra, all 320 required cases passed in each run.
Each of the 15 diagnostic rows had 48 wrong cases out of 64. With an
unchanged table the second draw followed the first grid, even with
different argument buffers. A mesh barrier alone did not correct it.
Repeating the root setter worked when the mesh binding was live.
This observation is specific to the tested device and OS.

[Indirect arguments](https://developer.apple.com/documentation/metal/specifying-drawing-and-dispatch-arguments-indirectly)
can come from preceding GPU commands. Keep the producer dependency and
[Metal resource synchronization](https://developer.apple.com/documentation/metal/resource-synchronization)
in place for every case. Refreshing a binding cannot replace those dependencies.
The accompanying runtime regression uses native DXIL, an admission-checked
shadow root, real null and missing descriptors, and archive-only replay.
