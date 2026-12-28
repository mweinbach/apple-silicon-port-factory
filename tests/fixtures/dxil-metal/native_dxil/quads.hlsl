// dxc -T cs_6_8 -E Spatial -Qstrip_debug -Qstrip_reflect -Fo spatial.dxil quads.hlsl
// dxc -T cs_6_7 -E Linear -Qstrip_debug -Qstrip_reflect -Fo linear.dxil quads.hlsl
// dxc -T cs_6_7 -E Partial -Qstrip_debug -Qstrip_reflect -Fo partial.dxil quads.hlsl
// dxc -T cs_6_8 -E Wide -Qstrip_debug -Qstrip_reflect -Fo wide.dxil quads.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

void writeQuad(uint3 tid, uint3 local, uint3 group, uint index, uint n, uint lane)
{
    // The test dispatches a 2 by 2 by 2 grid of whole thread groups.
    uint g = group.x + 2 * group.y + 4 * group.z;
    uint base = 64 * (n * g + index);
    uint x = src.Load((n * g + index) * 4);
    bool vote = (x & 1) != 0;
    dst.Store4(base, uint4(tid, lane));
    dst.Store4(base + 16, uint4(local, index));
    dst.Store4(base + 32, uint4(QuadReadAcrossX(x), QuadReadAcrossY(x),
                               QuadReadAcrossDiagonal(x), QuadReadLaneAt(x, g & 3)));
    dst.Store4(base + 48, uint4(QuadAny(vote), QuadAll(vote), QuadReadAcrossX(vote),
                               asuint(QuadReadAcrossDiagonal(asfloat(x)))));
}

#if __SHADER_TARGET_MINOR >= 8
[WaveSize(16, 64, 64)]
[numthreads(8, 4, 2)]
void Spatial(uint3 t : SV_DispatchThreadID, uint3 l : SV_GroupThreadID,
             uint3 g : SV_GroupID, uint i : SV_GroupIndex)
{
    writeQuad(t, l, g, i, 64, WaveGetLaneIndex());
}

// Width still constrains the pipeline when no wave call survives.
[WaveSize(64)]
[numthreads(64, 1, 1)]
void Wide(uint i : SV_GroupIndex)
{
    dst.Store(4 * i, i);
}
#else
[numthreads(32, 1, 1)]
void Linear(uint3 t : SV_DispatchThreadID, uint3 l : SV_GroupThreadID,
            uint3 g : SV_GroupID, uint i : SV_GroupIndex)
{
    writeQuad(t, l, g, i, 32, WaveGetLaneIndex());
}

[numthreads(6, 2, 1)]
void Partial(uint3 t : SV_DispatchThreadID, uint3 l : SV_GroupThreadID,
             uint3 g : SV_GroupID, uint i : SV_GroupIndex)
{
    writeQuad(t, l, g, i, 12, ~0u);
}
#endif
