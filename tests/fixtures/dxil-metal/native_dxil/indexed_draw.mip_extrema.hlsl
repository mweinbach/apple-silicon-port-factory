// dxc -T ps_6_6 -E mip_extrema -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.mip_extrema.dxil indexed_draw.mip_extrema.hlsl
#include "indexed_draw.hlsl"

float mip(float2 a, float2 b, uint count) {
    float d = sqrt(max(dot(a, a), dot(b, b)));
    return min(max(log2(d * 0.5f), 0.0f), float(count));
}

float4 mip_extrema(Vertex v) : SV_Target {
    Texture2D<float4> t = tiles[NonUniformResourceIndex(v.stream + bias)];
    uint w, h, levels;
    t.GetDimensions(0, w, h, levels);
    float2 a = float2(asfloat(mode), v.uv.x);
    float2 b = float2(v.uv.y, asfloat(side));
    float closed = mip(a, b, levels);
    // The same shape with one extra raw use must stay ordered.
    float exposed = mip(a.yx, -b, w);
    return float4(float(uint(closed)), frac(closed),
                  float(uint(exposed)) + frac(exposed), exposed);
}
