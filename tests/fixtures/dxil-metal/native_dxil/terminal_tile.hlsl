// dxc -T cs_6_5 -E Tile -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo terminal_tile.dxil terminal_tile.hlsl
RWTexture2D<int4> dst : register(u0);

[numthreads(4, 4, 1)]
void Tile(uint3 id : SV_DispatchThreadID)
{
    uint2 p = id.xy << 1;
    dst[p] = dst[p] + int4(1, 2, 3, 4);
    int4 v = dst[p] ^ int4(17, 33, 65, 129);
    dst[p] = v;
    dst[p | uint2(1, 0)] = v + 1;
    dst[p | uint2(0, 1)] = v + 2;
    dst[p | uint2(1, 1)] = v + 3;
}
