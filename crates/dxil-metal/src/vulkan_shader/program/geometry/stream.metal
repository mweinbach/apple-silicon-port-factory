#include <metal_stdlib>
using namespace metal;

// GLSL.std.450 MatrixInverse on a nonsingular, well-conditioned float4x4.
// Pivot the augmented system [A | I] by rows. Metal indexes columns first.
inline float4x4 pf_inverse(float4x4 a) {
    // Normalize before elimination so sums of large, well-conditioned
    // entries do not overflow solely because of the input scale.
    float4 peak = max(max(abs(a[0]), abs(a[1])), max(abs(a[2]), abs(a[3])));
    float scale = max(max(peak.x, peak.y), max(peak.z, peak.w));
    for (uint c = 0; c < 4; ++c) a[c] /= scale;
    float4x4 b(1.0f);
    for (uint p = 0; p < 4; ++p) {
        uint pivot = p;
        for (uint r = p + 1; r < 4; ++r)
            if (abs(a[p][r]) > abs(a[p][pivot])) pivot = r;
        for (uint c = 0; c < 4; ++c) {
            float x = a[c][p], y = b[c][p];
            a[c][p] = a[c][pivot]; b[c][p] = b[c][pivot];
            a[c][pivot] = x; b[c][pivot] = y;
        }
        float d = a[p][p];
        for (uint c = 0; c < 4; ++c) {
            a[c][p] /= d;
            b[c][p] /= d;
        }
        for (uint r = 0; r < 4; ++r) {
            if (r == p) continue;
            float factor = a[p][r];
            for (uint c = 0; c < 4; ++c) {
                a[c][r] -= factor * a[c][p];
                b[c][r] -= factor * b[c][p];
            }
        }
    }
    for (uint c = 0; c < 4; ++c) b[c] /= scale;
    return b;
}

// The first four words are MTLDrawPrimitivesIndirectArguments.
struct Draw {
    uint count, instances, start, baseInstance, emitted, overflow;
};
static_assert(sizeof(Draw) == 24, "geometry draw stride");

struct Stream {
    device uint *vertices;
    device uint *indices;
    uint vertexBase, indexBase;
    uint emitted, count, strip, overflow;
};

// Turn each complete window into one list primitive. Reversing the last
// two indices of odd triangles keeps both winding and the provoking vertex.
inline void assemble(thread Stream& s, uint width, uint index) {
    if (++s.strip < width) return;
    s.indices[s.count++] = index + 1u - width;
    if (width == 2) {
        s.indices[s.count++] = index;
    } else if (width == 3) {
        bool odd = (s.strip & 1u) == 0;
        s.indices[s.count++] = odd ? index : index - 1u;
        s.indices[s.count++] = odd ? index - 1u : index;
    }
}
