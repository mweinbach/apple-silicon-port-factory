// for entry in visibility latekill eager fromlane stride2; do dxc -T ps_6_6 -E "$entry" -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$entry.dxil" indexed_draw.visibility.hlsl; done
#include "indexed_draw.hlsl"

// The draw supplies a row count in a root CBV and a read-only SRV of
// (base << 8) | count. Each lane uses only a subset of the selected rows.
// An unused hole must decline the optimization without raising a fault.
float4 shade(Vertex v, bool kill, bool lane, uint step) {
    uint x = uint(v.position.x);
    float red = 0, green = 0;
    [loop] for (uint i = 0; i < job; i += step) {
        uint row = jobs.Load(i << 2);
        uint n = row & 255;
        [branch] if (kill && (x & 1) != 0 && i == side) discard;
        [branch] if ((x & 1) == (i & 1)) {
            [loop] for (uint j = 0; j < n; ++j) {
                uint index = (row >> 8) + j + bias + (lane ? x : 0);
                float4 c = tiles[NonUniformResourceIndex(index)].Load(int3(x & 1, 0, 0));
                red += c.r;
                green += c.g;
            }
        }
    }
    return float4(red, green, ddx_fine(red), v.position.z);
}

float4 visibility(Vertex v) : SV_Target { return shade(v, false, false, 1); }
float4 latekill(Vertex v) : SV_Target { return shade(v, true, false, 1); }
[earlydepthstencil]
float4 eager(Vertex v) : SV_Target { return shade(v, false, false, 1); }
float4 fromlane(Vertex v) : SV_Target { return shade(v, false, true, 1); }
float4 stride2(Vertex v) : SV_Target { return shade(v, false, false, 2); }
