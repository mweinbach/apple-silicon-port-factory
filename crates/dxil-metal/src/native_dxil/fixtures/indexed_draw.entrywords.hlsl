// for e in entrywords latewords; do dxc -T ps_6_6 -E "$e" -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$e.dxil" indexed_draw.entrywords.hlsl; done
#include "indexed_draw.hlsl"

// The first component comes from a load that executes for every pixel.
// Fetch the other words on divergent paths and in the loop below.
float4 entrywords(Vertex v) : SV_Target {
    uint x = uint(v.position.x);
    uint n = mode;
    uint sum = 0;
    [loop] for (uint i = 0; i < n; ++i) {
        sum += ((x + i) & 1) ? mode : x;
    }
    uint next = 0;
    [branch] if (x >= 1) {
        [loop] for (uint j = 0; j < bias; ++j)
            next += ((x + j) & 1) ? bias : mode;
    }
    uint index = (x + v.stream) & 31;
    float r = tiles[NonUniformResourceIndex(index)].Load(int3(0, 0, 0)).x;
    return float4(sum, next, side ^ x, r);
}

// No row in the entry block. Keep the branch ahead of the first read.
float4 latewords(Vertex v) : SV_Target {
    [branch] if (v.position.x < 1) return 0;
    return entrywords(v);
}
