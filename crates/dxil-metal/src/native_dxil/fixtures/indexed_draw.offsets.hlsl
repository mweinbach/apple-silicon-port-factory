// dxc -T ps_6_6 -E offsets -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.offsets.dxil indexed_draw.offsets.hlsl
#include "indexed_draw.hlsl"

float4 offsets(Vertex v) : SV_Target {
    uint key = v.stream + bias + (uint(v.position.x) & 1);
    Texture2D<float4> t = tiles[NonUniformResourceIndex(key)];
    uint width, height, levels;
    t.GetDimensions(0, width, height, levels);
    uint m = min(job, uint(max(int(levels) - 1, 0)));
    uint w, h, count;
    t.GetDimensions(m, w, h, count);
    float2 q = saturate(v.uv) * float2(w, h);

    // A half-texel shift and a saturating last index on each axis.
    uint2 last = uint2(max(int2(w, h) - 1, 0));
    uint2 a = min(uint2(q - 0.5), last);
    uint2 b = min(uint2(q - 0.5) + 1, last);
    float p0 = t.Load(int3(a, m)).r;
    float p1 = t.Load(int3(b.x, a.y, m)).r;
    float p2 = t.Load(int3(a.x, b.y, m)).r;
    float p3 = t.Load(int3(b, m)).r;

    // The center may equal the extent. A negative offset can bring
    // it back in bounds. Positive offsets must retain the border.
    int2 center = asint(uint2(q));
    int2 extent = int2(w, h);
    int2 lo = min(max(asint(asuint(center) - 1u), 0), extent);
    int2 hi = min(max(asint(asuint(center) + 1u), 0), extent);
    float4 v0 = t.Load(int3(lo, m));
    float4 v1 = t.Load(int3(lo.x, hi.y, m));
    float4 v2 = t.Load(int3(hi.x, lo.y, m));
    float4 v3 = t.Load(int3(hi, m));

    // Deliberately change the axis, mip, resource, and immediate offset.
    float s0 = t.Load(int3(b.y, a.x, m)).g;
    float s1 = t.Load(int3(b, side)).g;
    float s2 = t.Load(int3(b, m), int2(1, 0)).g;
    float s3 = tiles[NonUniformResourceIndex(key ^ 1u)].Load(int3(b, m)).g;
    return float4(p0, p1, p2, p3) + v0 + v1 + v2 + v3 + float4(s0, s1, s2, s3);
}
