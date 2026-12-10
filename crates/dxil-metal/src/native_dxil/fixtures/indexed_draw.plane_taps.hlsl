// for e in plane_taps shifted_taps; do dxc -T ps_6_6 -E "$e" -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$e.dxil" indexed_draw.plane_taps.hlsl; done
#include "indexed_draw.lines.hlsl"

// Exercise the same four explicit gradients and four scalar mip requests
// through one entry. The last lookup may have a distinct immediate offset.
float4 packed_plane(Vertex v, bool shifted) {
    [branch] if ((mode & 1) == 0) return lines(v);
    uint index = 24 + v.stream + bias + (uint(v.position.x) & 1);
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    float2 uv = v.uv;
    float4 result = float4(t.SampleLevel(pointSampler, uv, asfloat(side)).r,
                           t.SampleLevel(pointSampler, 1.0 - uv, 0.5).r,
                           t.SampleLevel(pointSampler, float2(0.5, uv.y), -2.0).r,
                           t.SampleLevel(pointSampler, uv + float2(0.5, 0), 2.0).r);
    if (shifted) result.w += t.SampleLevel(pointSampler, uv, 0.0, int2(1, 0)).r;
    return result;
}

float4 plane_taps(Vertex v) : SV_Target { return packed_plane(v, false); }
float4 shifted_taps(Vertex v) : SV_Target { return packed_plane(v, true); }
