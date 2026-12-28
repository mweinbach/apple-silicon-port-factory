// for s in colors altered effect swapped; do dxc -T ps_6_6 -E write_color -D "$s=1" -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$s.dxil" indexed_draw.colors.hlsl; done
#include "indexed_draw.hlsl"

float2 quantize(float2 xy, bool flip) {
    [branch] if (flip)
        xy = (1 - abs(xy.yx)) * float2(xy.x < 0 ? -1 : 1, xy.y < 0 ? -1 : 1);
    uint2 q = uint2(round(xy * float2(127.0, 255.0) + float2(127.0, 255.0)));
    uint p = q.x | (q.y << 8);
    return float2(p & 255u, (p >> 8) & 511u);
}

void write_color(Vertex v, out float4 result : SV_Target) {
    uint lane = uint(v.position.x) & 1;
    uint index = 31u + bias + lane;
    float x = tiles[NonUniformResourceIndex(index)].Load(int3(0, 0, 0)).x;
    float2 xy = float2(x * 0.125, asfloat(mode));
    bool flip = x < 0.0;
    [branch] if ((side & 1) == lane) {
        float2 q = quantize(xy, flip);
        result = float4(q, x, asfloat(mode));
    } else {
#if effect
        if (x < 0.0) discard;
#endif
#if altered
        float2 q = quantize(xy, !flip);
#else
        float2 q = quantize(xy, flip);
#endif
#if swapped
        result = float4(q.yx, -17, 1.0);
#else
        result = float4(q, -17, 1.0);
#endif
    }
}
