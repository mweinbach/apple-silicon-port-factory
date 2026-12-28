// dxc -T ps_6_6 -E independent -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.independent.dxil indexed_draw.independent.hlsl
#include "indexed_draw.hlsl"

// A live quad needs its neighbor's value before any lane can leave.
// After the derivative, each lane can bypass, stop early or take the
// entire loop. The post-derivative descriptor need not exist on a bypass.
float4 independent(Vertex v) : SV_Target {
    uint x = uint(v.position.x);
    uint index = 24 + v.stream + bias + (x & 1);
    float left = tiles[NonUniformResourceIndex(index)].Load(int3(0, 0, 0)).r;
    float dx = ddx_fine(left);
    if ((mode & 1) && (x & 1))
        return float4(left, dx, -2, -3);
    float total = 0;
    uint count = 0;
    [loop] for (uint i = 0; i <= x; ++i) {
        if ((mode & 2) && i == 2)
            break;
        total += tiles[NonUniformResourceIndex(index + side)].Load(int3(i & 1, 0, 0)).r;
        count += 1;
    }
    return float4(left, dx, total, count);
}
