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

// The two visible layers overlap on the left quarter. Two more layers
// cover the entire scissor one binary32 step above and below 0.5. A
// widened comparison, wrong draw order or missing layer changes color.
[[mesh]] void mask_layers(LayerMesh out, uint3 group [[threadgroup_position_in_grid]],
                          uint lane [[thread_index_in_threadgroup]]) {
    if (lane != 0)
        return;
    uint k = group.x;
    float right = k == 0u ? 0.0f : k == 3u ? -0.5f : 1.0f;
    float z = as_type<float>(k == 1u ? 0x3effffffu : k == 2u ? 0x3f000001u : 0x3f000000u);
    out.set_vertex(0, Clip{float4(-1, -1, z, 1), k});
    out.set_vertex(1, Clip{float4(-1, 1, z, 1), k});
    out.set_vertex(2, Clip{float4(right, -1, z, 1), k});
    out.set_vertex(3, Clip{float4(right, 1, z, 1), k});
    out.set_index(0, 0);
    out.set_index(1, 1);
    out.set_index(2, 2);
    out.set_index(3, 2);
    out.set_index(4, 1);
    out.set_index(5, 3);
    out.set_primitive_count(2);
}

// Roles 0, 1 and 2 use the same PSO, geometry and late equality test.
// The witness replaces just the first scratch attachment. Positive
// writes accumulate across all primitives because they store one.
fragment Outputs visibility(Clip e [[stage_in]], constant uint4 &cfg [[buffer(0)]],
                            texture2d<float, access::read> mask [[texture(0)]]) {
    uint mode = cfg.x;
    if (cfg.w == 1u) {
        bool hole = (mode == 11u && e.position.x < 8.0f) || mode == 12u || mode == 14u;
        float4 value(hole ? 0.0f : 1.0f);
        return {value, value, value, value, value};
    }
    if (cfg.w == 2u && all(cfg.yz == uint2(mask.get_width(), mask.get_height()))) {
        bool inside = all((e.position.xy >= 0.0f) & (e.position.xy < float2(cfg.yz)));
        uint2 p = uint2(select(float2(0.0f), e.position.xy, inside));
        bool empty = inside & all(mask.read(p) == 0.0f);
        if (!quad_any(!quad_is_helper_thread() & !empty))
            return {flagged, flagged, flagged, flagged, flagged};
    }
    // A neighboring center differs by half a cycle, including at
    // primitive and scissor edges where a helper may supply it.
    float2 stripe = fract(e.position.xy * 0.5f);
    float2 delta = abs(float2(dfdx(stripe.x), dfdy(stripe.y)));
    if (any(delta != 0.5f))
        return {};
    float4 a(1, 0, 0, 1), b(0, 1, 0, 1), c(0, 0, 1, 1), d(0, 1, 1, 0), f(1, 1, 0, 0);
    if (e.layer == 0u)
        return {a, b, c, d, f};
    if (e.layer == 3u)
        return {mode == 16u ? flagged : b, d, f, c, a};
    return {f, f, f, f, f};
}

// Read each physical sample. A resolve would hide disagreement between
// samples and could give a different depth depending on resolve policy.
inline uint packed_sample(float4 value) {
    if (any((value != 0.0f) & (value != 1.0f)))
        return 0xbad00001u;
    uint4 v = uint4(value * 255.0f);
    return v.x | (v.y << 8) | (v.z << 16) | (v.w << 24);
}
kernel void read_samples(texture2d_ms<float> a [[texture(0)]],
                         texture2d_ms<float> b [[texture(1)]],
                         texture2d_ms<float> c [[texture(2)]],
                         texture2d_ms<float> d [[texture(3)]],
                         texture2d_ms<float> e [[texture(4)]],
                         depth2d_ms<float> depth [[texture(5)]],
                         device uint *out [[buffer(0)]], uint2 p [[thread_position_in_grid]]) {
    for (uint k = 0; k < a.get_num_samples(); ++k) {
        uint index = ((p.y * a.get_width() + p.x) * a.get_num_samples() + k) * 6;
        out[index] = packed_sample(a.read(p, k));
        out[index + 1] = packed_sample(b.read(p, k));
        out[index + 2] = packed_sample(c.read(p, k));
        out[index + 3] = packed_sample(d.read(p, k));
        out[index + 4] = packed_sample(e.read(p, k));
        out[index + 5] = as_type<uint>(depth.read(p, k));
    }
}
