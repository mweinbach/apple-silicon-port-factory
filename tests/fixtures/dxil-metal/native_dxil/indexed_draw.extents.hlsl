// dxc -T ps_6_6 -E extents -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.extents.dxil indexed_draw.extents.hlsl
// dxc -T ps_6_6 -E separate -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.separate.dxil indexed_draw.extents.hlsl
// dxc -T ps_6_6 -E partial -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.partial.dxil indexed_draw.extents.hlsl
#include "indexed_draw.hlsl"

// Expose the actual view extent, requested level and level count. The
// first lookup must never be replaced with a query on the allocation.
float4 extents(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias + odd;
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    uint w, h, n;
    t.GetDimensions(0, w, h, n);
    uint x, y, count;
    t.GetDimensions(mode, x, y, count);
    uint a, b, levels;
    [branch] if (side) {
        t.GetDimensions(side - 1, a, b, levels);
    } else {
        a = x;
        b = y;
        levels = count;
    }
    return float4(w + 32 * h, x + 32 * y, a + 32 * b,
                  n + 32 * count + 1024 * levels);
}

// The queries have different handles. Only the second query runs on
// the odd lanes when side is nonzero.
float4 separate(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias;
    uint w = 0, h = 0, n = 0;
    [branch] if (!side || !odd)
        tiles[NonUniformResourceIndex(index)].GetDimensions(0, w, h, n);
    uint x, y, count;
    tiles[NonUniformResourceIndex(index + odd)].GetDimensions(mode, x, y, count);
    return float4(w, h, x, y);
}

// An arbitrary first mip cannot reconstruct a larger odd-sized parent.
float4 partial(Vertex v) : SV_Target {
    Texture2D<float4> t = tiles[NonUniformResourceIndex(24 + v.stream + bias)];
    uint w, h, n, x, y, count;
    t.GetDimensions(mode, w, h, n);
    t.GetDimensions(side, x, y, count);
    return float4(w, h, x, y);
}
