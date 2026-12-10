// for s in wrap stride secondsite restart; do dxc -T ps_6_6 -E $s -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.$s.dxil indexed_draw.repeat.hlsl; done
#include "indexed_draw.hlsl"

// The ordinal wraps on the second iteration. Skipping the mandatory
// refresh would hide an out-of-range texture register.
float4 wrap(Vertex v) : SV_Target {
    uint base = v.stream - 7u + bias;
    float4 sum = 0;
    [loop] for (uint i = 0; i < (mode & 15); ++i) {
        uint ordinal = side - i;
        uint reg = base + (ordinal >> 2);
        sum += tiles[NonUniformResourceIndex(reg)].SampleLevel(pointSampler, v.uv, 0);
    }
    return sum;
}

// A stride of two can change the quotient with low bits other than 3.
float4 stride(Vertex v) : SV_Target {
    uint base = v.stream - 7u + bias;
    float4 sum = 0;
    [loop] for (uint i = 0; i < (mode & 15); i += 2) {
        uint reg = base + ((side - i) >> 2);
        sum += tiles[NonUniformResourceIndex(reg)].SampleLevel(pointSampler, v.uv, 0);
    }
    return sum;
}

float4 secondsite(Vertex v) : SV_Target {
    uint base = v.stream - 7u + bias;
    float4 sum = 0;
    [loop] for (uint i = 0; i < (mode & 15); ++i) {
        uint reg = base + ((side - i) >> 2);
        Texture2D<float4> source = tiles[NonUniformResourceIndex(reg)];
        sum += source.SampleLevel(pointSampler, v.uv, 0);
        sum += source.Load(int3(i & 1, 0, 0));
    }
    return sum;
}

// The same header has a new coordinate and first partial group on every
// outer iteration. The previous vector is never valid on a fresh entry.
float4 restart(Vertex v) : SV_Target {
    uint base = v.stream - 7u + bias;
    float4 sum = 0;
    [loop] for (uint n = 0; n < (side & 3); ++n) {
        float2 uv = float2(0.25f + 0.5f * float(n & 1), 0.5f);
        [loop] for (uint i = 0; i < (mode & 15); ++i) {
            uint reg = base + n + (((mode & 15) - 1 - i) >> 2);
            sum += tiles[NonUniformResourceIndex(reg)].SampleLevel(pointSampler, uv, 0);
        }
    }
    return sum;
}
