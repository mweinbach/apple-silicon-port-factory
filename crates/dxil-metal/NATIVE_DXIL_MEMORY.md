# Native DXIL memory

## Replaying a portable compute recipe

The optional Metal 4 tests in `src/native_dxil/tests/gpu/memory_cases.rs`
use the original shader and root signature from a read-only portable manifest.
They take independent input and expected output images. This lets a local
capture exercise production translation without checking application data
or application-specific logic into the compiler.

Use trusted cases with valid dispatch dimensions, complete resources and
in-bounds root addresses. There is no inference of a safe dispatch from a
shader hash. The manifest must have one root for each selected shader.

Set `PORT_NATIVE_DXIL_MANIFEST` to the directory with `records.p2m` and
`blobs/`. Set `PORT_NATIVE_DXIL_CASES` to a directory with one subdirectory
per shader, named for its hexadecimal blob hash. In each subdirectory supply

* `groups` with three positive space-separated group counts.
* One file per used binding named by class, register and space, such as
  `b0.0`, `t1.0`, `u2.0` or `s6.1`. Buffers contain the initial little-endian
  words. Supply full inline constants. Extra padding words must be zero.
* For a single-mip RGBA32Float texture or an atomic R32Uint or R32Sint
  texture, tightly packed row-major words and an
  additional `.size` file (for example `t1.0.size`) with width and height.
  The supported sampler file contains the text `linear-clamp`.
* A full `.expected` image for every writable binding, including padding and
  guards. At least one output must change. Read-only images must stay intact.
  Use deterministic kernels and data. For scheduling-dependent results see
  the separate contention tests in `src/native_dxil/tests/gpu/atomics.rs`.

The case reader accepts singleton bindings only. It creates separate
allocations and checks each slot before dispatch. It explicitly opts into
the live R32 view checks when a case needs texture atomics.

Run the following command on a physical Mac. Use `compare_memory_cases`
in place of `dispatch_memory_cases` to also require Apple's reference
converter. Both tests dispatch optimized and unoptimized native code with
fresh images for each path. Neither test warms a gameplay cache.

```sh
MTL_DEBUG_LAYER=1 CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" \
  cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- \
  dispatch_memory_cases --ignored --test-threads=1 --nocapture
```
