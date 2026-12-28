// From this directory, with DXC on PATH
// dxc -T vs_6_5 -E Triangles -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo masked_vs.dxil masked_gradients.hlsl
// dxc -T ps_6_5 -E Masked -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo masked_ps.dxil masked_gradients.hlsl
// dxc -T ps_6_5 -E Computed -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo computed_ps.dxil masked_gradients.hlsl
// dxc -T ps_6_6 -E Heap -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo heap_gradients_ps.dxil masked_gradients.hlsl
struct Pixel {
    float4 p : SV_Position;
    noperspective float2 uv : TEXCOORD0;
};

Pixel Triangles(uint vertex : SV_VertexID)
{
    uint v = vertex % 3;
    float2 xy = float2(v == 1 ? 1 : -1, v == 2 ? -1 : 1);
    if (vertex >= 3) xy = -xy;
    Pixel o;
    o.p = float4(xy, 0.5, 1);
    // Different slopes on the two sides of the shared diagonal.
    o.uv = (float2(xy.x, -xy.y) + 1) * (vertex < 3 ? 0.5 : 1) + 1.0 / 64;
    return o;
}

cbuffer Control : register(b0) { uint mode; }
Texture2D<float4> images[2] : register(t3);
SamplerState filters[2] : register(s1);
RWByteAddressBuffer effects : register(u0);

struct Colors {
    float4 taps : SV_Target0;
    float4 slopes : SV_Target1;
};

Colors Masked(Pixel p)
{
    uint2 xy = uint2(p.p.xy);
    uint addr = 4 * (xy.y * 8 + xy.x);
    effects.InterlockedAdd(addr, 16);
    if ((xy.x & 3) == 1 && (xy.y & 3) == 1) discard;
    Colors o;
    o.taps = -1;
    o.slopes = -2;
    [branch] if (mode == 4 || (mode < 2 && ((xy.x | xy.y) & 3) == 0)) return o;

    uint visits = mode >= 2 ? 1 : 1 + ((xy.x + 2 * xy.y) & 3);
    o.taps = 0;
    o.slopes = 0;
    [loop] for (uint j = 0; j < visits; ++j) {
        uint t = NonUniformResourceIndex((mode & 1) ? xy.x & 1 : 0);
        uint s = NonUniformResourceIndex((mode & 1) ? xy.y & 1 : 0);
        float4 tap = images[t].SampleBias(filters[s], p.uv, float(j & 1), int2(1, -1));
        o.taps += tap;
        o.slopes += float4(ddx_fine(p.uv.x), ddy_fine(p.uv.y),
                           images[t].Sample(filters[s], p.uv).x, 1);
        effects.InterlockedAdd(addr, 1);
    }
    return o;
}

float4 Computed(Pixel p) : SV_Target
{
    uint2 xy = uint2(p.p.xy);
    if ((xy.x & 3) == 1 && (xy.y & 3) == 1) discard;
    // The first mode can vary between quads but all four neighbors agree.
    // Mode 1 visits only the top-left lane. Its branch-local temporary
    // gradients are a test of the documented choice for an undefined case.
    [branch] if (mode == 1 ? ((xy.x | xy.y) & 1) != 0 : (xy.x & 2) != 0)
        return -3;
    float q = p.p.x * p.p.y;
    float2 uv = p.uv * 2;
    return float4(ddx_fine(q), ddy_fine(q), ddx_coarse(q), images[0].Sample(filters[0], uv).x);
}

#if __SHADER_TARGET_MINOR >= 6
// The whole quad executes both operations. Only descriptor selection
// diverges. Neither array layer nor comparison reference contributes to LOD.
float4 Heap(Pixel p) : SV_Target
{
    uint2 xy = uint2(p.p.xy);
    uint x = xy.x & 1, y = xy.y & 1;
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(x)];
    SamplerState s = SamplerDescriptorHeap[NonUniformResourceIndex(y)];
    Texture2DArray<float> depth = ResourceDescriptorHeap[2];
    SamplerComparisonState cmp = SamplerDescriptorHeap[NonUniformResourceIndex(2 + y)];
    float3 address = float3(p.uv, x ? 1.25 : 0.5);
    return float4(t.Sample(s, p.uv).rgb, depth.SampleCmp(cmp, address, 0.5));
}
#endif
