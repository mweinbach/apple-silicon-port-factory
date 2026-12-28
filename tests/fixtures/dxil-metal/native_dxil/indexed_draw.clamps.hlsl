// dxc -T ps_6_6 -E clamps -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.clamps.dxil indexed_draw.clamps.hlsl
#include "indexed_draw.hlsl"

float4 clamps(Vertex v) : SV_Target {
    uint index = 24 + v.stream + bias + (uint(v.position.x) & 1);
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    uint width, height, levels;
    t.GetDimensions(0, width, height, levels);
    float scaled = saturate(asfloat(mode)) * float(width);
    int x = asint(uint(scaled));
    int left = min(max(asint(asuint(x) - 1u), 0), int(width));
    int center = min(max(x, 0), int(width));
    int right = min(max(asint(asuint(x) + 1u), 0), int(width));
    uint last = asuint(max(0, asint(width - 1u)));
    uint shifted = min(uint(scaled - 0.5), last);
    // The other axis, the last valid texel and the raw input each
    // require their own upper bound. Both extents can be zero.
    return float4(center + 8 * min(x, int(height)), left + 8 * right,
                  shifted + 8 * min(asuint(x), last), min(side, width));
}
