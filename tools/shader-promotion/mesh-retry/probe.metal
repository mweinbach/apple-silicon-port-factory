// Diagnostic only. The original indirect dimensions are immutable.
// Keep the full rerun armed until all pixels of the original scratch
// attachment have been checked for a surviving rejection color. A
// legitimate occurrence of that color conservatively repeats the draw.
#include <metal_stdlib>
using namespace metal;

kernel void pf_arm_retry(device const uint *args [[buffer(0)]], device uint *result [[buffer(1)]]) {
    result[0] = args[0];
    result[1] = args[1];
    result[2] = args[2];
    result[3] = 0x46554c4cu;
}
// Each 16 x 16 tile reports visited pixels, ordinary colors, possible
// rejections and corrupt counts. Partial tiles keep every thread active.
inline uint4 pf_tally(uint4 x, uint lane, uint group, uint groups, threadgroup uint4 *bins) {
    uint4 s = simd_sum(x);
    if (lane == 0u)
        bins[group] = s;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    uint4 t(0u);
    if ((lane | group) == 0u) {
        for (uint j = 0u; j < groups; ++j)
            t += bins[j];
    }
    return t;
}
kernel void pf_visit_flags(texture2d<float, access::read> witness [[texture(0)]],
                           device uint *result [[buffer(1)]], device uint4 *tiles [[buffer(2)]],
                           uint2 p [[thread_position_in_grid]],
                           uint2 g [[threadgroup_position_in_grid]],
                           uint lane [[thread_index_in_simdgroup]],
                           uint group [[simdgroup_index_in_threadgroup]],
                           uint groups [[simdgroups_per_threadgroup]]) {
    uint w = witness.get_width(), h = witness.get_height();
    uint4 value(0u);
    if (p.x < w && p.y < h) {
        float4 c = witness.read(p);
        bool possible = all(c == float4(1.0f, 0.0f, 1.0f, 0.0f));
        value = uint4(1u, uint(!possible), uint(possible), 0u);
    }
    threadgroup uint4 bins[32];
    uint4 total = pf_tally(value, lane, group, groups, bins);
    if ((lane | group) == 0u) {
        uint slot = g.y * ((w + 15u) / 16u) + g.x;
        // For a negative control only, leave the last tile untouched.
        if (result[8] != 1u || slot + 1u != ((w + 15u) / 16u) * ((h + 15u) / 16u))
            tiles[slot] = total;
    }
}
kernel void pf_decide_retry(
    texture2d<float, access::read> witness [[texture(0)]], device const uint *args [[buffer(0)]],
    device uint *result [[buffer(1)]], device const uint4 *tiles [[buffer(2)]],
    uint i [[thread_index_in_threadgroup]], uint lane [[thread_index_in_simdgroup]],
    uint group [[simdgroup_index_in_threadgroup]], uint groups [[simdgroups_per_threadgroup]]) {
    uint w = witness.get_width(), h = witness.get_height();
    uint across = (w + 15u) / 16u, down = (h + 15u) / 16u;
    uint4 local(0u);
    for (uint k = i; k < across * down; k += 256u) {
        uint4 v = tiles[k];
        uint area = min(16u, w - (k % across) * 16u) * min(16u, h - (k / across) * 16u);
        bool ok = v.x == area && all(v.yzw <= area) && v.y + v.z + v.w == area;
        local += ok ? v : uint4(0u, 0u, 0u, 1u);
    }
    threadgroup uint4 bins[32];
    uint4 total = pf_tally(local, lane, group, groups, bins);
    // Use the same writer as pf_tally. A linear index need not identify SIMD lane zero.
    if ((lane | group) == 0u) {
        bool armed = (result[3] == 0x46554c4cu && result[0] == args[0] && result[1] == args[1] &&
                      result[2] == args[2]);
        bool allow = armed && total.x == w * h && total.y != 0u && total.z == 0u && total.w == 0u;
        result[4] = total.x;
        result[5] = total.y;
        result[6] = total.z;
        result[7] = total.w;
        // The indirect triplet is aligned as three packed uints. Never
        // write the fourth word of the guest's indirect parameters.
        result[0] = allow ? 0u : args[0];
        result[1] = allow ? 0u : args[1];
        result[2] = allow ? 0u : args[2];
        result[3] = allow ? 0x534b4950u : 0x46554c4cu;
    }
}

struct Clip {
    float4 position [[position]];
    uint layer [[flat]];
};
using LayerMesh = mesh<Clip, void, 4, 2, topology::triangle>;
// A whole-screen layer, a hidden layer and a foreground layer covering
// the right half. Draw order and depth are independently checked on CPU.
[[mesh]] void layers(LayerMesh out, uint3 group [[threadgroup_position_in_grid]],
                     uint lane [[thread_index_in_threadgroup]]) {
    if (lane == 0) {
        uint k = group.x;
        float x = k == 2u ? 0.0f : -1.0f, z = k == 1u ? 0.25f : 0.5f;
        out.set_vertex(0u, Clip{float4(x, -1, z, 1), k});
        out.set_vertex(1u, Clip{float4(x, 1, z, 1), k});
        out.set_vertex(2u, Clip{float4(1, -1, z, 1), k});
        out.set_vertex(3u, Clip{float4(1, 1, z, 1), k});
        out.set_index(0u, 0u);
        out.set_index(1u, 1u);
        out.set_index(2u, 2u);
        out.set_index(3u, 2u);
        out.set_index(4u, 1u);
        out.set_index(5u, 3u);
        out.set_primitive_count(2u);
    }
}
struct Outputs {
    float4 a [[color(0)]];
    float4 b [[color(1)]];
    float4 c [[color(2)]];
    float4 d [[color(3)]];
    float4 e [[color(4)]];
};
// A real color can collide with this marker. It only triggers an extra
// draw and must never be interpreted as proof that the guest was wrong.
constant float4 flagged = float4(1, 0, 1, 0);
inline Outputs shade(Clip e, constant uint *cfg) {
    bool right = e.layer == 2u;
    float4 a = float4(1, 0, 0, 1), b = float4(0, 1, 0, 1), c = float4(0, 0, 1, 1),
           d = float4(0, 1, 1, 0), f = float4(1, 1, 0, 0);
    // Mode 9 is an intentionally incompatible guest with a discard.
    if (cfg[0] == 9u && e.layer == 0u) {
        discard_fragment();
        return {};
    }
    if (e.layer == 1u)
        return {f, f, f, f, f};
    return {right ? (cfg[0] == 3u ? flagged : b) : a, right ? d : b, right ? f : c, right ? c : d,
            right ? a : f};
}
fragment Outputs normal(Clip e [[stage_in]], constant uint *cfg [[buffer(0)]]) {
    return shade(e, cfg);
}
fragment Outputs predict(Clip e [[stage_in]], constant uint *cfg [[buffer(0)]]) {
    uint mode = cfg[0];
    bool hidden = e.position.z != 0.5f;
    bool second = e.layer == 2u;
    // 1/7/9 inject false rejections. 2 only loses an overwritten writer.
    bool inject = (mode == 1u && second) |
                  (mode == 2u && e.layer == 0u && uint(e.position.x) >= cfg[1] / 2) |
                  ((mode == 7u || mode == 9u) && e.layer == 0u);
    if (mode != 8u && (hidden || inject))
        return {flagged, flagged, flagged, flagged, flagged};
    return shade(e, cfg);
}
