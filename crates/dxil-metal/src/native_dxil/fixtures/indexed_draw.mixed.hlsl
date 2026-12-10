// dxc -T ps_6_6 -E mixed -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.mixed.dxil indexed_draw.mixed.hlsl
#include "indexed_draw.groups.hlsl"

// A later block alternates two known rows with a new request. A hole
// at +5 matters only for the lanes that take the inner branch.
float4 mixed(Vertex v) : SV_Target {
    if (mode == 1) return ddx_fine(v.uv.x);
    uint odd = uint(v.position.x) & 1;
    uint base = (v.stream - 7 + bias + odd) << 4;
    Texture2D<float4> a = tiles[NonUniformResourceIndex(base | 3)];
    Texture2D<float4> b = tiles[NonUniformResourceIndex(base | 1)];
    float x = a.Load(int3(0, 0, 0)).r;
    float y = b.Load(int3(0, 0, 0)).r;
    float z = 0;
    if (mode == 2 && !odd) {
        x += a.Load(int3(1, 0, 0)).r;
        z = tiles[NonUniformResourceIndex(base | 5)].Load(int3(0, 0, 0)).r;
        y += b.Load(int3(1, 0, 0)).r;
    }
    return float4(x, y, z, 1);
}
