// for s in mip_match mip_swizzle mip_position mip_endpoint mip_unbounded; do dxc -T ps_6_6 -E "$s" -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$s.dxil" indexed_draw.mip_pair.hlsl; done
#include "indexed_draw.hlsl"

float neighborhood(Texture2D<float4> t, uint level, uint variant) {
    uint w, h, m;
    t.GetDimensions(level, w, h, m);
    float a = t.Load(int3(0, 0, level)).r;
    float4 b = t.Load(int3(min(w, variant == 2 ? 2u : 1u), 0, level));
    return a + (variant == 1 ? b.g : b.r);
}

float4 paired(Vertex v, uint variant) {
    float request = asfloat(side);
    uint index = 24 + v.stream + bias + uint(request == 1024.0);
    float result = 0;
    [loop] for (uint i = 0; i < mode; i++) {
        Texture2D<float4> t = tiles[NonUniformResourceIndex(index + i)];
        uint w, h, n;
        t.GetDimensions(0, w, h, n);
        float lod = variant == 4 ? request : min(max(request, 0.0), float(n));
        uint cap = uint(max(int(n) - 1, 0));
        uint lo = min(uint(lod), cap);
        uint hi = min(lo + 1, cap);
        float f = frac(lod);
        float p = 0;
        [branch] if ((lo == hi) | (f > 0.0)) {
            p = neighborhood(t, hi, 0);
        }
        [branch] if ((lo != hi) & (f < (variant == 3 ? 0.5 : 1.0))) {
            float q = neighborhood(t, lo, variant);
            p = (p - q) * f + q;
        }
        float extra = tiles[NonUniformResourceIndex(index + i + 1)].Load(int3(0, 0, 0)).r;
        result += p + extra;
    }
    return float4(result, ddx_fine(result), 0, 1);
}

float4 mip_match(Vertex v) : SV_Target { return paired(v, 0); }
float4 mip_swizzle(Vertex v) : SV_Target { return paired(v, 1); }
float4 mip_position(Vertex v) : SV_Target { return paired(v, 2); }
float4 mip_endpoint(Vertex v) : SV_Target { return paired(v, 3); }
float4 mip_unbounded(Vertex v) : SV_Target { return paired(v, 4); }
