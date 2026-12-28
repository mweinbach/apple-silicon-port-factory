// for s in null_pair null_escape null_product null_sign null_view null_kill null_loop null_next; do dxc -T ps_6_6 -E "$s" -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$s.dxil" indexed_draw.null_pair.hlsl; done
#include "indexed_draw.hlsl"

// The branch follows the derivative. Both paths must return +0 for a
// selected null texture. Width is also consumed by a later mip query.
float4 read_pair(Vertex v, uint test) {
    float delta = ddx_fine(v.uv.x);
    [branch] if (delta < -1.0) return delta;
    uint lane = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias + lane;
    uint level = mode;
    uint gate = side;
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    uint w, h, n;
    t.GetDimensions(0, w, h, n);
    float a = t.Load(int3(0, 0, 0)).r;
    float b = t.Load(int3(1, 0, 0)).r;
    float result = a + b;
    uint m = min(level, uint(max(int(n) - 1, 0)));
    [branch] if (((w + gate) & 1) != 0) {
        Texture2D<float4> u = tiles[NonUniformResourceIndex(index + uint(test == 4))];
        uint width, height, count;
        u.GetDimensions(m, width, height, count);
        float p = u.Load(int3(0, 0, m)).r;
        float q = u.Load(int3(min(width, 1u), 0, m)).r;
        if (test == 5 && q == 0) discard;
        result = p + q;
        if (test == 2) result *= asfloat(gate);
        if (test == 3) result *= -1.0;
    }
    // A loop after the derivative makes this a scheduled per-lane tail.
    float sum = result;
    [loop] for (uint step = 0; step < ((gate >> 1) & 3u); ++step)
        sum += result;
    return float4(sum, test == 1 ? float(n) : delta, lane, 1);
}
float4 null_pair(Vertex v) : SV_Target { return read_pair(v, 0); }
float4 null_escape(Vertex v) : SV_Target { return read_pair(v, 1); }
float4 null_product(Vertex v) : SV_Target { return read_pair(v, 2); }
float4 null_sign(Vertex v) : SV_Target { return read_pair(v, 3); }
float4 null_view(Vertex v) : SV_Target { return read_pair(v, 4); }
float4 null_kill(Vertex v) : SV_Target { return read_pair(v, 5); }

// Two checked sites per iteration. The second site may be a missing
// descriptor even when the first one is a valid null.
float4 null_loop(Vertex v) : SV_Target {
    uint index = 24 + v.stream + bias;
    float result = 0;
    [loop] for (uint i = 0; i < mode; ++i) {
        Texture2D<float4> t = tiles[NonUniformResourceIndex(index + i)];
        uint w, h, n;
        t.GetDimensions(0, w, h, n);
        uint m = min(i, uint(max(int(n) - 1, 0)));
        float p = 0;
        [branch] if ((w & 1) == 0) {
            uint width, height, count;
            t.GetDimensions(m, width, height, count);
            p = t.Load(int3(0, 0, m)).r + t.Load(int3(min(width, 1u), 0, m)).r;
        }
        [branch] if (w > 0) {
            uint width, height, count;
            t.GetDimensions(m, width, height, count);
            p += t.Load(int3(min(width, 1u), 0, m)).r;
        }
        float extra = tiles[NonUniformResourceIndex(index + i + 1)].Load(int3(0, 0, 0)).r;
        result += p + extra;
    }
    return float4(result, ddx_fine(result), 0, 1);
}

// The first conditional still qualifies when the next branch needs a
// different handle. A null first tile must not suppress the second.
float4 null_next(Vertex v) : SV_Target {
    uint index = 24 + v.stream + bias;
    float result = 0;
    [loop] for (uint i = 0; i < mode; ++i) {
        Texture2D<float4> t = tiles[NonUniformResourceIndex(index + i)];
        uint w, h, n;
        t.GetDimensions(0, w, h, n);
        uint m = min(i, uint(max(int(n) - 1, 0)));
        float p = 0;
        [branch] if ((w & 1) == 0) {
            uint width, height, count;
            t.GetDimensions(m, width, height, count);
            p = t.Load(int3(0, 0, m)).r + t.Load(int3(min(width, 1u), 0, m)).r;
        }
        float extra = tiles[NonUniformResourceIndex(index + i + 1)].Load(int3(0, 0, 0)).r;
        [branch] if ((i & 1u) == 0) p += extra * extra;
        result += p + extra;
    }
    return float4(result, ddx_fine(result), 0, 1);
}
