// dxc -T ps_6_6 -E dependent -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.dependent.dxil indexed_draw.dependent.hlsl
#include "indexed_draw.hlsl"

// Two independent reads share a null check. The final address needs
// the first result and the final gradient needs the neighboring lane.
float4 dependent(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias + odd;
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    float a = t.Load(int3(0, 0, 0)).r;
    float b = t.Load(int3(0, 0, 0), int2(1, 0)).r;
    uint column = (uint(a) >> 1) & 1;
    float c = t.Load(int3(column, 0, 0)).r;
    return float4(a, b, c, ddx_fine(c));
}
