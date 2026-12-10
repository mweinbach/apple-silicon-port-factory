// for s in mip_pair mip_wrap mip_other mip_union; do dxc -T ps_6_6 -E "$s" -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$s.dxil" indexed_draw.mip_pair.hlsl; done
#include "indexed_draw.hlsl"

// A missing mip chain reports zero levels. Only the signed clamp
// makes both candidate levels zero in that case.
float4 pair_loads(Vertex v, bool clampLimit, bool other, bool anySide) {
    uint odd = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias + odd;
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    uint w, h, levels;
    t.GetDimensions(0, w, h, levels);
    uint last = clampLimit ? uint(max(int(levels) - 1, 0)) : levels - 1u;
    uint a = min(mode, last);
    uint b = min(side, last);
    float x = -3, y = -5;
    bool take = anySide ? ((a != b) | (side == 7u)) : ((a != b) & (w != 9u));
    [branch] if (take) {
        Texture2D<float4> u = tiles[NonUniformResourceIndex(index + uint(other))];
        uint width, height, n;
        u.GetDimensions(b, width, height, n);
        x = u.Load(int3(0, 0, b)).r;
        y = u.Load(int3(0, 0, b), int2(1, 0)).r + float(width);
    }
    return float4(levels, x, y, ddx_fine(x));
}

float4 mip_pair(Vertex v) : SV_Target { return pair_loads(v, true, false, false); }
float4 mip_wrap(Vertex v) : SV_Target { return pair_loads(v, false, false, false); }
float4 mip_other(Vertex v) : SV_Target { return pair_loads(v, true, true, false); }
float4 mip_union(Vertex v) : SV_Target { return pair_loads(v, true, false, true); }
