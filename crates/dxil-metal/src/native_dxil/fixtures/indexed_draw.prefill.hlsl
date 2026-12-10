// for e in prefill varyfirst; do dxc -T ps_6_6 -E "$e" -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$e.dxil" indexed_draw.prefill.hlsl; done
#include "indexed_draw.hlsl"

// Empty and nonempty inner loops alternate between adjacent pixels.
// A previous nonzero trip must never leak into the next empty trip.
float4 nested(Vertex v, bool dynamicStart) {
    float slope = ddx(v.uv.x);
    uint x = uint(v.position.x);
    float3 sum = 0;
    [loop] for (uint j = 0; j < (mode & 7); ++j) {
        uint trips = (x + side + j) & 3;
        float3 saved = float3(dynamicStart ? float(x + 3) : -3.0f, 5, 7);
        [loop] for (uint k = 0; k < trips; ++k) {
            uint r = v.stream + ((k + bias) & 3);
            float color = tiles[NonUniformResourceIndex(r)].Load(int3(0, 0, 0)).x;
            saved = float3(saved.y + color, saved.z - float(k), saved.x + float(j));
        }
        sum += saved;
    }
    return float4(sum, slope);
}

float4 prefill(Vertex v) : SV_Target { return nested(v, false); }
float4 varyfirst(Vertex v) : SV_Target { return nested(v, true); }
