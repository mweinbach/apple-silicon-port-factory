# Build a Metal program from SPIR-V

> **Archived (`legacy-rust`):** The Rust-only `vulkan-program` offline binary was retired and is archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag). The active Blood `0.0.26` Vulkan stack lives under `blood/packages/vulkan-*` and `win32-vulkan*`.

Use `vulkan-program` when your application can supply Metal resources and encode
the operations described by the compiler. An entry may produce several Metal
functions. Keep the interface with the library. A geometry expansion needs a
host to allocate its stream, check overflow and draw it. A sparse texture needs
the right tiles resident. A Metal function name alone cannot describe either.

For a Windows Vulkan application use the [guest bridge](VULKAN_SHADERS.md)
and `vulkan-store`. That path records the actual pipeline, descriptor sets and
driver interface. The two tools use different inventories and reject each
other's directories. The [coverage example](../crates/dxil-metal/examples/vulkan-coverage/README.md)
can survey a tree, including invalid inputs, without producing a package.

## Build, reproduce and play

Start on an Apple Silicon Mac with Xcode's Metal tools and SPIRV-Tools
`spirv-val` on the search path. This example uses an empty output parent. The
build reads the same bytes it sends to the validator.

```sh
cargo build --locked --target aarch64-apple-darwin -p dxil-metal --bin vulkan-program
tool="$PWD/target/aarch64-apple-darwin/debug/vulkan-program"
work=$(mktemp -d)
"$tool" build "$COMPUTE_SPV" --target macos-26.0 --out "$work/programs" \
  --emit-msl "$work/sources" > "$work/build.json"
"$tool" reproduce "$work/programs" "$COMPUTE_SPV"
id=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["inventory_sha256"])' "$work/build.json")
env PATH=/absent PORT_SHADER_BACKEND=cache-only "$tool" verify "$work/programs" \
  --target macos-26.0 --id "$id" --link
```

* **Build** selects the sole entry of one file, or every requested entry of
  explicit programs. It validates every selected original before translation.
  Pass `--spirv-val FILE` for a specific validator. Default validation uses
  Vulkan 1.3. Set `--target-env` to match the source. Only use
  `--scalar-block-layout` when the source allows that feature. Both settings
  travel in the inventory. A valid module can still require unsupported
  device features, an incompatible partner or additional runtime state.
* **Reproduce** reads the private originals by digest and repeats validation,
  translation and library compilation. It compares the complete inventory
  and every library byte. Use the same compiler build and Xcode. Keep originals
  and the optional emitted MSL directory on the build machine.
* **Verify** reads only the package. Pin the ID from a trusted release record
  or sign and verify the enclosing distribution. The internal digest alone
  detects damage. Anyone able to replace the entire tree can recompute it.
  Verification checks the compiler build, target, canonical index, exact
  file set and library exports including Metal function types. It rejects
  symbolic links, extra files and changed bytes.
* **Verify with a device** adds `--load` to open every function or `--link`
  to also create the pipeline states supported by each program. For instance,
  a standalone vertex or fragment library can load but still needs its
  partner, attachment formats and vertex layout to draw. Requesting an
  incomplete link fails. Neither check dispatches work. Actual rendering
  requires the host to implement the interface and check the output.

Build a separate package for each deployment, for example `ios-26.0` and
`ios-simulator-26.0`. A Mac can verify those files offline. Device operations
require the matching platform and a sufficient OS version. The package ships
Metal library bytes. Final device pipeline creation can still cost time.

## Export optimized SPIR-V

Use this optional step when you want to inspect, validate or package the
rewritten module. Ordinary builds read the file you give them. The command
requires a new output file and keeps the original byte order and entry list.
It runs `spirv-val` on both sides with the same Vulkan target and feature
flags. Pass `--scalar-block-layout` only for programs using that feature.

```sh
"$tool" optimize "$COMPUTE_SPV" --target-env vulkan1.3 \
  --out "$work/optimized.spv" > "$work/optimization.json"
"$tool" build "$work/optimized.spv" --target-env vulkan1.3 \
  --target macos-26.0 --out "$work/optimized-programs"
"$tool" reproduce "$work/optimized-programs" "$work/optimized.spv"
```

Keep the JSON with the original. The two digests identify which bytes to
use in a group request and for reproduction. Change a stage digest only
after matching its original digest. Preserve stage order, entry names,
specializations and ray record selection.

The Rust API `vulkan_shader::optimize_module` handles the whole module.
`optimize_entry` also checks that the requested declaration exists.
Callers of either API validate the bytes separately. The local shader
rewrites also apply to geometry, tessellation, mesh and ray stages.
Supported ARM graphs can share identical constants under the
[graph import checks](../crates/dxil-metal/ARM_TENSORS.md). Some modules
pass through byte for byte. A rewrite count measures changes to SPIR-V.
Measure any speed or memory benefit on the intended workload.

The [coverage regression](../crates/dxil-metal/examples/vulkan-coverage/README.md#check-export-and-fresh-device-replay-in-one-run)
can build, reproduce and link the resulting packages in a separate process.
This workflow leaves the live Vulkan bridge and its selection policy alone.

## Select a group

Use an ordered JSON list of programs. Each object contains a unique `label`
and a nonempty `stages` list. Each stage has the lowercase `sha256` of the
original file bytes, numeric SPIR-V execution `model` (explicit `null` for an
ARM graph) and exact `entry`. Optional `specialization` pairs carry constant
IDs and raw 32-bit words. Preserve order, especially for ray records. Alternate
specializations are separate requests. Use multiple `--programs` files or
repeat `--label` to select exact names.

For example, with the pinned [sample groups](../crates/dxil-metal/examples/vulkan-coverage/samples-programs.json)
and their original shader tree, build the geometry group with its vertex and
fragment partners.

```sh
groups=crates/dxil-metal/examples/vulkan-coverage/samples-programs.json
"$tool" build "$SHADERS" --programs "$groups" \
  --label 'gshader_to_mshader/glsl/gshader_to_mshader geometry' \
  --target macos-26.0 --out "$work/geometry"
"$tool" verify "$work/geometry" --link
```

The list also exercises incomplete or incompatible inputs. Build stops on a
failed selected group and never silently substitutes a companion. File names
do not establish identity or validity.

### Select ray records explicitly

Ray programs normally assign records by stage order. For a custom shader
binding table add `ray_groups` to that program. Its `miss` and `callable`
arrays contain zero-based stage indices. Each `hit` entry has `closest`,
`any` and `intersection` indices or explicit nulls. Stage zero must be ray
generation. Records can share stages. The table travels with the request
through export, lookup and reproduction.

The [zero-hit example](../crates/dxil-metal/examples/vulkan-coverage/samples-zero-hit.json)
selects the original reflection ray generator and primary miss. Its one
triangle hit record explicitly has three nulls. Traversal can still hit.
On a hit the shader keeps its incoming payload. A miss executes the selected
miss body. Leaving out the table does **not** request this behavior.

```sh
zero=crates/dxil-metal/examples/vulkan-coverage/samples-zero-hit.json
"$tool" build "$SHADERS" --programs "$zero" --spirv-val "$validator" \
  --target macos-26.0 --out "$work/zero"
"$tool" verify "$work/zero" --link
cargo build --locked -p dxil-metal --example vulkan_ray --target aarch64-apple-darwin
PORT_SHADER_BACKEND=cache-only target/aarch64-apple-darwin/debug/examples/vulkan_ray \
  replay-zero-hit "$work/zero"
```

This independent composition tests the ray generator under ordinary Vulkan
validation. Keep it separate from the original reflection program. The
original closest-hit stage requires scalar block layout. See the
[ray host contract](../crates/dxil-metal/src/vulkan_shader/program/ray/README.md)
for scene, record and launch requirements.

## Use a verified library in a Metal host

[Package](../crates/dxil-metal/src/vulkan_store/programs.rs) holds the verified
bytes in memory. `lookup` matches the complete original request, including
stage order. `load` additionally checks the current platform and opens the
functions. Read the program's `interface` and function kinds before creating
resources. Validate the exact interface version and reject unknown requirements.
The lower-level Rust build callback must supply bytes it independently
validated under the declared rules.

Ordinary stages use `vulkan-stage/v1`. Read the final bindings and
`requirements` in the reflection. The validated intermediate interface can
precede changes made during emission. Check the [SPIR-V adapter](../crates/dxil-metal/SPIRV_METAL.md),
[descriptor arrays](../crates/dxil-metal/SPIRV_DESCRIPTOR_ARRAYS.md),
[attachments](../crates/dxil-metal/SPIRV_INPUT_ATTACHMENTS.md),
[sparse images and fragment regions](../crates/dxil-metal/SPIRV_IMAGES.md),
[physical buffer addresses](../crates/dxil-metal/src/spirv_metal/extensions/address/README.md),
[geometry expansion](../crates/dxil-metal/src/vulkan_shader/program/geometry/README.md)
and [ARM tensors and graphs](../crates/dxil-metal/ARM_TENSORS.md) as applicable.
Do not infer Windows bridge support from an offline library or a synthetic link.

The integration test covers three SDKs, reproduction, a fresh process with
tools absent, mismatched platform and identity, altered files and an internally
rehashed index that lies about an exported function type.

```sh
cargo test --locked -p dxil-metal --target aarch64-apple-darwin \
  --test vulkan_program -- --include-ignored --test-threads=1
```
