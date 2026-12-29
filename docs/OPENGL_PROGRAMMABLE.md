# Programmable OpenGL through WGL

> **Blood `0.0.26` note:** Active programmable OpenGL support lives in `blood/packages/opengl-metal/` and `blood/packages/win32-opengl32/`, and the guest fixture was relocated to `tests/guest-corpus/opengl/guest.c` (run via `tools/blood_guest_corpus.py`). Historical `crates/` links and `cargo` commands below refer to the archived `legacy-rust` branch.

Set `PORT_GL_PROGRAMMABLE=1` **before creating a context** to try a checked
subset of vertex, fragment and compute GLSL on Metal 4. With the variable
unset, WGL keeps the existing software OpenGL 1.1 path. The version and
extension strings stay unchanged. Applications that require a complete
modern profile cannot use this path. An opted-in request for such a context
fails.

Make a context current and resolve each required procedure by name through
`wglGetProcAddress`. The same lookup is available through
`wglGetDefaultProcAddress`. The [procedure table](../crates/win32-rt/src/misc/opengl32/programmable/mod.rs)
lists the supported names. They are context-dependent and add no static DLL
exports. The [Windows test program](../tests/guest-corpus/opengl/guest.c)
shows source submission, queries, linking, buffer and texture setup, drawing,
dispatch and readback.

## Guest contract

* Submit UTF-8 text with `glShaderSource` (up to 4 MiB after joining the
  supplied slices). Check `GL_COMPILE_STATUS` and `GL_LINK_STATUS` and read
  the corresponding info log. A failed link leaves an already installed
  executable usable until replacement or unbind. A successful link assigns
  locations and resets uniforms. Attached shaders and bound programs survive
  deletion until their references disappear. `glUseProgram(0)` returns
  drawing to the existing fixed-function path.
* Link exactly one vertex and one fragment stage, or one compute stage. Use
  desktop `#version 330` for basic graphics or 430, 440, 450 or 460, with
  optional `core`. These select the supported syntax subset. Other directives,
  compatibility builtins, descriptor sets, Vulkan vertex indices, additional
  shader stages and unsupported declarations fail translation. This frontend
  does not implement all version-specific GLSL grammar or diagnostics.
* The [OpenGL adapter](../crates/dxil-metal/src/spirv_metal/opengl/source.rs)
  lowers declarations and builtins before Naga validation, optimization and
  MSL emission. Guest functions execute, including early returns. The vertex
  wrapper maps clip Z from `[-w,w]` to `[0,w]` and reverses clip Y. Metal row
  zero is therefore GL row zero. Winding is reversed at encoding. This keeps
  `gl_FragCoord`, Y derivatives, front facing, scissor, texture rows and
  `glReadPixels` consistent with the shim's bottom-up framebuffer.
* Use float or float-vector attributes and varyings, smooth or noperspective
  interpolation and one `vec4` color at location zero. Use matching explicit
  varying locations for independently compiled stages. Implicit locations
  take the first free slot in declaration order. If either side is implicit,
  the names and assigned locations must also match. The linker retains the
  declared attribute interface, so supply all declared attributes even if
  an expression does not consume them. Query attributes and ordinary
  uniforms after a successful link. Active enumeration of uniform block
  members reports an error.
* Ordinary uniforms support float, `vec2` through `vec4`, int, uint,
  `mat4` and `sampler2D`. A combined sampler maps to a texture and sampler
  pair, with unit selection through the uniform. Supply a named, borderless
  RGBA8 level-zero texture. Select nearest or linear minification explicitly
  because the GL default requests mipmaps. Magnification can be nearest or
  linear. Wrap can repeat, mirror repeat or clamp to edge. Use `texture` or
  `textureLod` with the sampler name directly. There are eight units.
* Use explicit bindings 0–15 for `std140` uniform blocks or `std430` storage
  blocks. Their binding spaces are independent. Members can be float, int,
  uint, two- or four-lane vectors of those types, or `mat4`. Fixed arrays in
  uniform blocks require four-lane vectors or matrices. Storage blocks may
  end in a runtime array. Bind whole buffers or ranges with 256-byte aligned
  offsets. The size table uses the visible range. Overlapping views involving
  a write fail. Only compute may write a storage block.
* For graphics, use `glDrawArrays` or `glDrawElements` with triangles or
  triangle strips. Supply enabled VBO attributes in slots 0–15 using float
  or unsigned bytes. Indexed draws require an element buffer with unsigned
  byte, short or int indices. Offsets are bytes, including zero. VAOs keep
  their element binding and attribute descriptions. Vertex packing preserves
  `gl_VertexID` and a single instance has `gl_InstanceID == 0`. Buffer and
  packed stream sizes are capped at 256 MiB each.
* Use the RGBA8 back buffer, an in-bounds viewport, increasing depth range,
  optional scissor and face culling. Blending, depth or stencil tests, color
  masks other than all-enabled, framebuffer objects, instancing and immediate
  mode with a bound program are outside the subset. Texture transfers and
  reads in opted-in contexts also check pixel formats, row lengths, skips
  and alignment. Read RGBA, BGRA, RGB or BGR bytes, or RGBA floats.
* For compute declare a fixed local size. Dispatch at most 65,535 groups per
  dimension within device limits. Use `glGetBufferSubData` for the result.
  The [renderer](../crates/opengl-metal/src/lib.rs) snapshots
  resources, submits Metal work, waits for commit feedback and copies back
  results before returning. This also satisfies the supported memory
  barriers. The synchronous path favors correctness and interoperability
  with software draws, readback and existing presentation. No frame-rate or
  whole-application compatibility claim follows from the tests.

Check `glGetError` after API and resource operations. Missing procedures return
null. Unsupported programmable draws or dispatches report errors and do not
fall back to fixed-function shading. The rest of the legacy shim retains its
existing limitations.

## Capture, prepare and play

Use separate input, library and device archive directories. For example,
set `RUNNER` to the built universal runner, `PE` to a Windows program and
`WORK` to a fresh directory. The following example targets macOS 27.

```sh
export PORT_GL_PROGRAMMABLE=1 PORT_SHADER_COMPILER=native
export PORT_SHADER_TARGET=macos-27.0 PORT_SHADER_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST="$WORK/stages" PORT_PSO_MANIFEST="$WORK/links"
export PORT_SHADER_CACHE="$WORK/capture-libraries" PORT_PSO_CACHE="$WORK/capture-device"
export PORT_SHADER_BACKEND=inprocess
"$RUNNER" --pe "$PE"

# Recreate libraries from captured sources and verify the local archives.
export PORT_SHADER_CACHE="$WORK/libraries" PORT_PSO_CACHE="$WORK/build-device"
"$RUNNER" --pe "$PE" --prewarm-shaders --verify-pso-cache --prewarm-jobs 1 --json

# On each destination, prepare device archives explicitly from the libraries.
export PORT_SHADER_BACKEND=cache-only PORT_PSO_CACHE="$WORK/destination-device"
"$RUNNER" --pe "$PE" --prewarm-shaders --verify-pso-cache --prewarm-jobs 1 --json

# Play with no source compilation and no cold program links.
export PORT_PREWARM_SHADERS=off PORT_SHADER_MANIFEST=off PORT_PSO_MANIFEST=off
"$RUNNER" --pe "$PE"
```

Keep the exact library namespace and target when moving the portable data.
Use a single matching namespace or explicitly select it with
`PORT_SHADER_FINGERPRINT`. When set, `PORT_SHADER_TARGET` must match the
recorded platform and deployment version even with a single namespace.
Transfer the typed libraries and original link
records with their blobs. Include standalone records for every compiled
stage, even those never linked successfully. Metal archives are specific
to a device and OS build. Explicit destination preparation may create these
pipelines from compiled libraries. The runner can also do this preparation
before the Windows entry point when it discovers manifests on a cold device.
The example turns off that startup step to exercise strict playback. Once
the guest runs, a sealed link requires a hit
for both the exact stage request and its linked archive. Missing or invalid
data produces a compile or link diagnostic. A change as small as trailing
whitespace needs a new stage. A scoped cache-only or archive-only check and
precompiled playback also disable the optional Metal source probe for
floating-point overflow. An unmeasured result remains unknown.

## Kit interfaces

* `dxil_metal::spirv_metal::opengl::translate(source, stage, optimize, msl)`
  returns the actual translation and `StageMetadata`. Use the explicit
  OpenGL path for WGL input. The general GLSL path has a different binding
  and coordinate contract. `link_metadata` checks interfaces without a GPU.
* `compile_offline(source, stage, optimize, tools)` uses an explicit target
  and native namespace. `ShaderPipeline::compile_opengl` handles policy,
  lookup, capture and the helper (opcode 5). WGL requests optimization.
  The key includes the namespace, original source hash, stage, optimization
  choice and GL ABI. Typed `NativeBindings::OpenGl` uses tag 14. The metadata
  carries the resource layout, compiler and library identity for replay.
* `ManifestKind::OpenGl { optimize }` uses the standalone v2 records in
  `records.aw2m`. A successful link records `PsoRecipe::OpenGl` (kind 10) in
  `records.p2m`. It names vertex then fragment, or compute, with source hashes
  and optimization choices. The fixed draw ABI determines the static state.
  No root signature is required. Standard portable export keeps original
  text blobs. A recipe alone supplies all inputs for that linked group.
* `OpenGlRecipe::preflight` accepts ordered `(ShaderStage, &StageMetadata)`
  pairs and checks the recorded requests and interfaces. `compile` takes
  a pipeline and blob reader. `validate_prepared` checks exact libraries.
  `opengl_metal::Program::link_prepared` accepts a destination
  pipeline cache, the recipe and those libraries. Use `opengl_metal::pipeline_key`
  from that renderer when checking archive coverage. It includes each
  exact library hash and entry name alongside the request key. A successful source
  preflight by itself gives no evidence of a device link or execution.

## Reproduce

Run on Apple Silicon with Xcode Metal tools. The guest test also requires
`zig cc`. It builds temporary x86-64 PE programs, runs them in fresh
processes, exports the captured inputs, rebuilds the libraries and verifies
device preparation and sealed playback. Negative controls include invalid
GLSL, a varying mismatch, missing resources, a changed source and a cold
archive. The SDK artifact test needs no GPU. It also builds iOS and simulator
libraries, which does not establish execution on those platforms.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_PSO_CACHE="$CARGO_TARGET_DIR/gl-test-pso" PORT_SHADER_CACHE_FALLBACK=0
target=aarch64-apple-darwin
cargo test -p dxil-metal --lib --target "$target" -- opengl --test-threads=1
cargo test -p dxil-metal --test opengl_artifacts --target "$target" -- --ignored --test-threads=1
cargo test -p d3d12-metal --test opengl --target "$target" -- --ignored --test-threads=1
cargo test -p win32-rt --lib --target "$target" -- misc::opengl32 --test-threads=1
cargo test -p port-loader --test opengl_e2e --target "$target" -- --ignored --nocapture --test-threads=1
```
