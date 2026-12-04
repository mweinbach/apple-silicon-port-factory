# DXIL unordered access views

Rasterizer-ordered views require fragment ordering across overlapping
primitives. An atomic update alone cannot provide that guarantee. The
native importer declines them explicitly.

## Extension slots

The [NVAPI shader extension protocol](https://github.com/NVIDIA/nvapi/blob/main/nvHLSLExtnsInternal.h)
uses a structured UAV with 256-byte elements. A driver can interpret
counter increments as command arguments and results. A DXIL request has
no record of which slot the application registered. Names can be stripped.
The importer therefore declines counter UAVs of that stride, including
ordinary buffers whose layout is ambiguous. Supporting them requires
extension registration provenance or an independent proof of ordinary use.

In a read-only Tier 1 capture, 74 inline ray requests (72 distinct shaders)
used this protocol. DXC disassembly showed candidate cluster queries in
all 72 and committed cluster queries in 64. The [vendor opcode table](https://github.com/NVIDIA/nvapi/blob/main/nvShaderExtnEnums.h)
defines these as 94 and 95. Neither allocating tickets nor returning a
constant establishes a valid cluster ID for the active acceleration structure.
