# GPU selection of texture SRVs

An index can come from GPU work earlier in the same list. It can wrap,
change on each iteration, or differ across lanes. The native compiler
retains the DXIL selector, the physical interval and the nonuniform
annotation. Admission never inspects resource contents to predict it.
The application's [HLSL indexing and derivative obligations](https://learn.microsoft.com/en-us/windows/win32/direct3d12/resource-binding-in-hlsl)
still apply.

## Compute

The [compiler](../dxil-metal/src/native_dxil/indexed.rs) can guard one
finite table interval of ordinary Texture2D SRVs. It checks every use of
each selected handle. The supported operations are Load, GetDimensions,
SampleLevel and SampleGrad. A separate [raw interval](NATIVE_INDEXED_RAW.md)
can coexist. Other operands retain full admission, even if their physical
slots overlap. Existing root-word, mip and inactive-branch proofs take
precedence. The source inspection API reproduces the proof on the original
consumers. Capture must also check the compiled consumers.

Selectors can have different lower bounds. A shared directory requires
the same space, kind, stability flags, table offset, final register and
final table index. Each executed operation checks its own DXIL interval
before using the shared base. A skipped operation never checks or fetches
the descriptor. A failure stops the lane, or stops the entire wave or
threadgroup at a converged vote where peers can depend on each other.
The compiler keeps ordinary admission when it cannot prove participation.

The [queue](src/metal/native/indexed.rs) verifies the entire physical
interval fits the bound heap. It resolves the final managed writes on
each submission attempt, after collecting ordinary access spans. The
application must obey [D3D descriptor lifetime and volatility rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1).
For each group of 32 slots the queue stores two masks and the first packed
view index in 12 bytes.

* A live bit requires an exact successful SRV publication, matching bytes,
  current generation, compatible readable 2D view and a visible, retained
  Metal pool entry. Each packed record copies the original 24 bytes. The
  queue pins every possible owner, checks all levels and slices against
  incompatible accesses, and preserves placed allocation ordering.
  Conflicting placed owners can reject the entire submission.
* A null bit requires a proven [explicit compatible null SRV](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html#null-descriptors),
  including across descriptor copies. The accepted description has identity
  mapping, a supported numeric format, plane zero, possible mip fields and
  no minimum LOD clamp. Only that bit selects the shared null record.
  [CreateShaderResourceView](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createshaderresourceview)
  preserves unbound reads. This includes zero in every sample component
  and zero dimensions and mip count under [resinfo, section 22.4.14](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
* Neither bit permits a fetch from a hole, failed write, stale or incompatible
  view, damaged copy or excluded alias. Selecting one faults before the
  texture operation. The first rejecting lane in each directory records its
  logical register. Queue completion checks the report before the next guest
  fence. Synchronous timing also checks it. Discard failed results, since
  earlier writes or independent work can survive.

[Binding tag 11](../dxil-metal/src/wire/bindings.rs) requires a compute
entry and linked texture rows. Only that tag permits their access bit and
the matching directory membership bits. Mixed dispatches use two private
argument records, raw first. Earlier raw-only entries retain their tag 10
and single record. Rebuild native libraries to obtain the new checks.
The private arguments leave the guest root and descriptor heap intact.
Unmanaged heaps retain their ordinary full-interval contract.

## Indirect and predicated dispatch

For tags 10 and 11 the [indirect path](src/metal/native/indexed/indirect.rs)
uses the existing GPU expansion kernel even for an unpatched list.
The GPU applies the count, predicate and permitted inline root patches.
Each command has its own private arguments pointing to that command's
original root and its own reports. The immutable directory and packed
views are shared. The ordinary [ExecuteIndirect](https://learn.microsoft.com/en-us/windows/win32/direct3d12/indirect-drawing)
root reset still applies. GPU patches cannot replace an admitted resource
address. Unmarked, mip and inactive-branch entries retain their existing
indirect restrictions.

Completion reads the private dimensions Metal actually consumed. The
caller may already have overwritten the input arguments. Each command
stores three DWORDs of dimensions and two DWORDs of status per directory.
Only a zero dimension with untouched status can prove skipped work. For
nonempty commands every directory must report execution. Before commit
each dimension starts outside the [D3D dispatch limits](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-dispatch)
so a missing expansion cannot masquerade as a skip. Reports are checked
in command order. This does not impose an execution order on lanes.

## Reproduction

The [authored shader](../dxil-metal/src/native_dxil/fixtures/indexed_texture.hlsl)
includes both DXC commands. Run the focused compiler and wire checks with
the macOS and iOS Metal SDKs installed. The [physical tests](tests/gpu_native_bindings/indexed_texture.rs)
use delayed GPU requests, late staged writes, a divergent loop, wave prefix
results and two UAV readbacks. The [indirect shader](../dxil-metal/src/native_dxil/fixtures/indexed_indirect.hlsl)
tests GPU-patched constants, count clipping, overwritten arguments and
predication. Placement tests check disjoint mips, alias barriers and retry
after a failed submission. The ordinary descriptor test also runs these
cases in fresh loose and sealed cache-only processes.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  indexed_texture indexed_raw wire::bindings --include-ignored --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  native_descriptor_submission --exact --nocapture --test-threads=1
```

For a focused comparison run the ignored `indexed_texture::physical` test
with separate private caches and `PORT_SHADER_BACKEND=inprocess` under
`PORT_SHADER_COMPILER=native` and `msc`. Both check bound dimensions and
explicit null sampling. Native additionally checks the zero result for
unbound dimensions and Load. On the tested device MSC 4.0.1 added three
to the combined result of that null query and Load. The native expectation
comes from the specification.
