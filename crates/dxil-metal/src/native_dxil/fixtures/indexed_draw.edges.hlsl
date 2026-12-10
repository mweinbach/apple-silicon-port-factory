// dxc -T ps_6_6 -E edges -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.edges.dxil indexed_draw.edges.hlsl
#include "indexed_draw.hlsl"

// The first diamond preserves t on both paths. Only one arm of the
// second diamond replaces it. All lanes need t again before the gradient.
float4 edges(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias + odd;
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    uint w, h;
    t.GetDimensions(w, h);
    float r = 0;
    [branch] if (odd)
        r = t.Load(int3(1, 0, 0)).r;
    float a = t.Load(int3(0, 0, 0)).r;
    float b = 0;
    [branch] if (odd && (mode & 1))
        b = tiles[NonUniformResourceIndex(index + (mode >> 1))].Load(int3(0, 0, 0)).r;
    float c = t.Load(int3(odd, 0, 0)).r;
    return float4(w + r, a, ddx_fine(a + c), b + c);
}
