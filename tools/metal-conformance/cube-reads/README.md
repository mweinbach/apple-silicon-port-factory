# Metal 4.1 cube reads at a face boundary

This standalone hardware test compares the sampler overloads of `read`
and `block_read` against an integer clamp on the CPU. See section 6.13
and table 6.22 of the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=243).
All face and mip arguments are valid. The probe exercises integer reads
on one face at a time. Seamless filtering across faces is a separate operation.

With the Metal 4.1 compiler installed and a device running macOS 27 or later,
choose a fresh directory outside the source tree.

```sh
tools/metal-conformance/cube-reads/run.sh out/cube-read-check
```

The command records the OS, Xcode build, device, validation state,
checksums, expected words and raw output. API validation stays on. Shader
validation runs both off and on, with three differently poisoned dispatches
per mode. Each dispatch tests 384 positions on a six-face 4×4 RGBA32Float
cube. Each of the 14 results per position has four exact, nonzero expected
components. Counts in `report.txt` are **differing components**. A mismatch
returns 3. A build, launch, validation or guard failure also fails the run.
Always inspect both logs.

On M3 Ultra, macOS 27.3 (26C5047e), Xcode 27.3 (27C5035i), the run
returned 3. The scalar read and each element of the horizontal and vertical
pairs using a `constexpr` clamp sampler gave zero for all 1,152 out-of-bounds
components per result in every dispatch. All in-bounds values matched.
A bound clamp sampler matched at every position, as did explicit integer
clamping and the block path restricted to interior pairs. This observation
does not identify the responsible compiler or driver stage. Avoid relying on
the failing behavior for code generation. Keep the deployment target checks
separate from this optional test.
