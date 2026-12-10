// for e in iteration clipped rooted; do dxc -T ps_6_6 -E $e -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.$e.dxil indexed_draw.iteration.hlsl; done
#include "indexed_draw.hlsl"

// Every iteration can change the bound texture and the active lanes.
// The last derivative still needs the sum computed by an uncovered lane.
float4 evaluate(Vertex v, bool clip_odd, bool read_root) {
    uint x = uint(v.position.x);
    uint odd = x & 1;
    float sum = 0, extra = 0;
    [loop] for (uint i = 0; i <= x; ++i) {
        uint index = 24 + v.stream + ((x + i) & 1);
        sum += tiles[NonUniformResourceIndex(index + odd * bias)].Load(int3(i & 1, 0, 0)).r;
        if (read_root) sum += float(jobs.Load(4 * i));
        if (clip_odd && odd && i == side) discard;
        [branch] if (!odd) {
            extra += tiles[NonUniformResourceIndex(index + mode)].Load(int3(1, 0, 0)).r;
        }
    }
    return float4(sum, extra, ddx_fine(sum), ddx_fine(extra));
}

float4 iteration(Vertex v) : SV_Target { return evaluate(v, false, false); }
float4 clipped(Vertex v) : SV_Target { return evaluate(v, true, false); }
float4 rooted(Vertex v) : SV_Target { return evaluate(v, false, true); }
