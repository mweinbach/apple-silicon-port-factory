// dxc -T cs_6_6 -E Texels -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo texels.dxil texels.hlsl
Texture2D<int4> src : register(t0);
RWTexture2D<int4> dst : register(u0);
RWByteAddressBuffer echo : register(u1);

[numthreads(4, 2, 1)]
void Texels(uint3 id : SV_DispatchThreadID)
{
    uint w, h, m, dw, dh, bytes;
    src.GetDimensions(0, w, h, m);
    dst.GetDimensions(dw, dh);
    echo.GetDimensions(bytes);
    int4 x = src.Load(int3(id.xy, 0), int2(-1, 1));
    uint a = asuint(x.x);
    uint mask = reversebits(a) ^ (firstbithigh(a) * 257u) ^ firstbitlow(a);
    dst[id.xy] = int4(min(x.y, x.z), asint(mask), countbits(a), x.w);
    uint p = 32 * (id.y * 8 + id.x);
    echo.Store4(p, asuint(dst[id.xy]));
    echo.Store4(p + 16, uint4(w | (h << 16), m, dw | (dh << 16), bytes));
}
