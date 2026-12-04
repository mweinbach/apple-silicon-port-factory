// dxc -T cs_6_5 -E TerminalStore -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo terminal_store.dxil terminal_store.hlsl
RWTexture2D<int4> dst : register(u0);

[numthreads(8, 1, 1)]
void TerminalStore(uint3 id : SV_DispatchThreadID)
{
    uint2 p = id.xy;
    [loop] for (uint i = 0; i < id.x; ++i)
        dst[p] = dst[p] + int4(3, -7, 11, 1);
    dst[p] = dst[p] ^ int4(17, 33, 65, 129);
}
