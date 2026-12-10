// dxc -T ps_6_6 -E fractions -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.fractions.dxil indexed_draw.fractions.hlsl
#include "indexed_draw.hlsl"

float4 fractions(Vertex v) : SV_Target {
    uint index = 24 + v.stream + bias + (uint(v.position.x) & 1);
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    uint width, height, levels;
    t.GetDimensions(0, width, height, levels);
    float x = saturate(v.uv.x) * float(width);
    float level = min(max(asfloat(mode), 0.0), float(levels));
    // A lower bound alone still permits positive infinity.
    float unbounded = frac(max(asfloat(side), 0.0));
    return float4(frac(x), frac(x - 0.5), frac(level), isnan(unbounded) ? -3.0 : unbounded);
}
