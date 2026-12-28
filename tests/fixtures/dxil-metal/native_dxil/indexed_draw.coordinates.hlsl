// dxc -T ps_6_6 -E coordinates -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.coordinates.dxil indexed_draw.coordinates.hlsl
#include "indexed_draw.hlsl"

float4 coordinates(Vertex v) : SV_Target {
    uint index = 24 + v.stream + bias + (uint(v.position.x) & 1);
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    uint width, height, levels;
    t.GetDimensions(0, width, height, levels);
    float x = saturate(v.uv.x) * float(width);
    uint mip = uint(min(max(asfloat(mode), 0.0), float(levels)));
    // The last input has no upper or lower bound, even on a small image.
    uint arbitrary = uint(float(width) * asfloat(side));
    return float4(uint(x), uint(x - 0.5), mip, arbitrary & 0xffffu);
}
