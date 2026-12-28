// for s in joinrows splitrows; do dxc -T ps_6_6 -E $s -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.$s.dxil indexed_draw.join.hlsl; done
#include "indexed_draw.hlsl"

float4 visit(Vertex v, bool split) {
    uint odd = uint(v.position.x) & 1;
    uint base = (v.stream - 7 + bias + odd) << 4;
    Texture2D<float4> a = tiles[NonUniformResourceIndex(base | 3)];
    Texture2D<float4> b = tiles[NonUniformResourceIndex(base | 1)];
    float x = a.Load(int3(0, 0, 0)).r;
    float y = b.Load(int3(0, 0, 0)).r;
    float z = 0;
    [branch] if (mode == 2 && !odd) {
        z = tiles[NonUniformResourceIndex(base | 5)].Load(int3(0, 0, 0)).r;
        if (split) z += tiles[NonUniformResourceIndex(base | 6)].Load(int3(1, 0, 0)).r;
    }
    // Both post-join reads depend on the value from the selected arm.
    uint pixel = z > 0;
    x += a.Load(int3(pixel, 0, 0)).r;
    y += b.Load(int3(pixel, 0, 0)).r;
    return float4(x, y, z, 1);
}

float4 joinrows(Vertex v) : SV_Target { return visit(v, false); }
float4 splitrows(Vertex v) : SV_Target { return visit(v, true); }
