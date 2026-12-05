# Explicit DXIL `undef` inputs to PHIs

Some valid shaders select a value on only part of their input domain.
For example, a switch may supply three colors and have a default edge
whose incoming color is `undef`. A store after the switch still runs.
The native compiler preserves all three colors and supplies a particular
bit pattern on the default edge. A later computation such as
`asuint(color) | 1` must still set the low bit.

## Source contract

Microsoft specifies the [DXIL bitcode version](https://github.com/microsoft/DirectXShaderCompiler/blob/aa001f3f5445ac062e59f209b6f1f8652b8474f3/docs/DXIL.rst#versioning)
as LLVM 3.7. Its [language reference](https://releases.llvm.org/3.7.1/docs/LangRef.html#undefined-values)
allows an unspecified bit pattern at a use of `undef`. The
[PHI rule](https://releases.llvm.org/3.7.1/docs/LangRef.html#phi-instruction)
places that use on the incoming edge. The checked
[DXC validator](https://github.com/microsoft/DirectXShaderCompiler/blob/aa001f3f5445ac062e59f209b6f1f8652b8474f3/lib/DxilValidation/DxilValidation.cpp#L4441-L4468)
explicitly permits a PHI operand in its check for reads of uninitialized
values. DXIL intrinsics have their own operand rules. In particular,
unused resource coordinates and masked lanes can be required placeholders.

We interpret these rules as permission to choose one typed pattern for
that incoming use and then evaluate the actual program. Native code uses
`false`, unsigned integer zero or positive floating zero for supported
scalar edges that need a choice. This is a compiler decision. The source
does not guarantee zero, that the edge ever executes, or that another
producer such as Metal Shader Converter (MSC) makes the same choice.
Compare other producers on defined paths. Check exceptional paths against
the documented choice, including their control flow and all defined bits.
Other source preconditions, such as valid bindings, synchronization and
the domain of an arithmetic operation, still apply.

The reported type is the source scalar. For `double`, the shared literal
emitter supplies the full 64-bit representation used by binary64 lowering.
For `half`, only the checked [HLSL minimum-precision profile](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/using-hlsl-minimum-precision)
is supported here. Its positive zero widens exactly to the Metal `float`
used for those operations. The ordinary shader feature and layout checks
still apply, including rejection of unsupported native 16-bit operations.

## Inspecting a request

* `dxil_metal::native_dxil::phi_refinements(&request)` runs the ordinary
  pure translation checks. It returns an error on a declined request.
  Code that already translated the request can use `phi_refinements` on
  the DXIL translation or on `native::NativeTranslation` directly. The
  latter also exposes these records through `source_notes()` as
  `SourceNote::UndefPhi`. The [coverage tool](../../crates/d3d12-metal/examples/native-coverage/README.md#inspect-source-decisions)
  reports them per stage alongside other kinds of source decisions.
* Each `PhiRefinement` identifies the function in `entry` and the incoming
  `predecessor`, destination `block`, `instruction` and SSA result `phi`.
  Coordinates refer to imported scalar SSA before optional passes.
  Identical switch edges share a record. The `ty` and `bits` fields give
  the choice. The `reason` names a possible observation, including a
  downstream copy when applicable. The analysis can be conservative.
* The report describes the source proof used to admit the request.
  Optional simplification can later remove a use. The report is independent
  of which path a draw takes. A linked hull translation includes its
  separately named patch function. Vertex helpers and linked adapters
  retain their original body records. Check every stage of a group.
* `native_dxil::translate_strict(&request)` additionally requires the
  [non-observation proof](NATIVE_DXIL_DEFINEDNESS.md) for every explicit
  missing PHI input. An empty DXIL report means this proof succeeded.
  Other sources of unspecified behavior and cross-compiler numerical
  differences are outside this diagnostic.
* Query the original request when inspecting a cache hit. The report is
  translation metadata. The shader cache continues to store the compiled
  library, reflection and binding requirements under the compiler identity.
  No new runtime switch or producer policy is needed.

## Lowering and limits

1. The original program passes ordinary CFG, operand, stage, convergence
   and binding checks first. The importer checks vector rearrangements
   before erasing them. Handles, pointers, invalid copies, illegal direct
   operands and unknown memory remain subject to their own checks.
2. The [edge analysis](../../crates/dxil-metal/src/native_dxil/guards.rs)
   keeps the existing guard, wave leader and publication proofs. When a
   copy may reach an observation, that result propagates backwards to
   every relevant missing root, including shared suffixes and cycles.
   Analysis budget exhaustion declines translation.
3. Only those scalar operands get private IDs. They stay unknown to
   folding, range inference, convergence and alias analysis. This keeps
   an ordinary value or an intrinsic placeholder sharing the original
   constant untouched. Each changed optional pass rechecks the graph.
   Linked ray functions with caller-owned storage still require the
   original strict proof.
4. [Access checks](../../crates/dxil-metal/src/native_dxil/guards/safety.rs)
   follow data, branches, loop joins, discard, device effects and local
   aliases. As in convergence analysis, descriptors and constant-buffer
   contents must remain stable during execution. Different mutable
   descriptors can alias. A choice cannot justify a narrower descriptor
   range, a bare root address, an unsafe shift or division, or divergent
   synchronization. A conditional dereference also checks for a range
   clipped to a declaration. A patch function reading refined hull outputs
   gets the same access checks. Native texture reads and writes use the
   [Metal out-of-bounds rules](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=239).
   Normal
   [submission checks](NATIVE_DESCRIPTOR_ADMISSION.md) still apply.
5. Metal bounds checks protect accesses within one local allocation.
   For affected private storage the [initialization proof](../../crates/dxil-metal/src/native_dxil/guards/initialized.rs)
   also requires a complete set of fixed word writes before reads on every
   path. Partial sets must complete in one block. Lifetime markers reset
   the proof. Initialized constant tables are safe. The compiler declines
   other affected storage it cannot justify.
6. The [shared copy emitter](../../crates/dxil-metal/src/native_dxil/emit/flow.rs)
   snapshots every incoming right-hand side before writing destinations.
   It materializes the typed choice each time the edge executes, even on
   a back edge where a sibling needs the old value. Structured control
   flow, the block selector and the scoped schedule use the same rule.
   No special branch, load, store or output replacement is needed.

## Reproducing the focused checks

The [loop fixture](../../crates/dxil-metal/src/native_dxil/fixtures/guard_edges.ll)
is authored LLVM IR so the precise parallel copies survive import.
Assemble it with DXC's `IDxcAssembler::AssembleToContainer` and check
the result with `IDxcValidator::Validate` using default flags. Both the
API call and the returned operation status must succeed. For negative
controls, put a literal `undef` in the active UAV store value or handle,
or directly in an arithmetic operand. DXC and native import should decline
those programs. The [precision fixture](../../crates/dxil-metal/src/native_dxil/fixtures/guard_precision.hlsl),
the [stage fixtures](../../crates/dxil-metal/src/native_dxil/fixtures/guard_stages.hlsl)
and [selector fixtures](../../crates/dxil-metal/src/native_dxil/fixtures/guard_flow.hlsl)
give their DXC commands in the source.

On a Metal 4 Mac with the offline macOS and iOS tools installed, run the
following from the repository root. The separate reference test requires
MSC. Check stderr for validation diagnostics as well as test status.

```sh
export CARGO_BUILD_JOBS=2 PORT_SHADER_TARGET=macos-27.0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
host=aarch64-apple-darwin
cargo test --locked -p dxil-metal --lib --target "$host" -- native_dxil::tests::defined --test-threads=1
cargo test --locked -p dxil-metal --lib --target "$host" -- --ignored --nocapture --test-threads=1 \
  compile_guarded_libraries refined_selectors_and_disk_cache compare_only_defined_selector_paths
cargo test --locked -p dxil-metal --test native_dxil_graphics --target "$host" -- \
  --ignored --nocapture --test-threads=1 draw_guarded_pixel
```

The compute readback checks every output word, skipped writes and trailing
sentinels. Its fresh cache-only child uses an empty home and tool search
path, requires four disk hits and zero compiles, and rejects an absent
fifth request. The installed MSC returned `UnsupportedInstruction` for
the combined precision fixture. That fixture checks both native paths
against exact CPU products, including both words of the double. The
separate MSC selector comparison covers the three other compute fixtures
on their defined paths. The pixel draw checks three attachments. Offline library
checks include the native mesh stage, vertex adapters and both bodies of
a hull stage. These checks do not establish gameplay or iOS device parity.
