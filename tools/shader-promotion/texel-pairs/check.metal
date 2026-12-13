#include <metal_stdlib>
using namespace metal;

struct Sample {
    uint4 plain[4], rows[4], columns[4], scalar[4], upper, clamped, rim[5], pair[4], center[2], inclusive[64];
};

// For each axis, vary the neighbor and the original upper bound.
// 0 moves back and clamps at zero. 1 keeps the coordinate. 2 moves
// forward up to the extent. 3 moves forward up to the last texel.
// K=0 is the original integer read. K=-1 uses the sampler.
template<int K, int X, int Y>
inline uint4 neighbor(texture2d<float, access::read> t, int2 p, int2 last, uint level) {
    constexpr int2 step = int2(X == 3 ? 1 : X - 1, Y == 3 ? 1 : Y - 1);
    if (K == 0) {
        int2 bound = last + int2(X != 3, Y != 3);
        return as_type<uint4>(t.read(uint2(clamp(p + step, int2(0), bound)), level));
    }
#if defined(CLAMP_ORIGIN)
    p = min(p, last);
#endif
    constexpr sampler edge(address::clamp_to_edge, filter::nearest, mip_filter::nearest);
    constexpr sampler bottom(s_address::clamp_to_edge, t_address::clamp_to_border,
                             border_color::transparent_black, filter::nearest, mip_filter::nearest);
    constexpr sampler right(s_address::clamp_to_border, t_address::clamp_to_edge,
                            border_color::transparent_black, filter::nearest, mip_filter::nearest);
    constexpr sampler border(address::clamp_to_border, border_color::transparent_black,
                             filter::nearest, mip_filter::nearest);
    constexpr bool edge_x = X == 0 || X == 3;
    constexpr bool edge_y = Y == 0 || Y == 3;
    if (edge_x && edge_y) return as_type<uint4>(t.read(edge, p, step, level));
    if (edge_x) return as_type<uint4>(t.read(bottom, p, step, level));
    if (edge_y) return as_type<uint4>(t.read(right, p, step, level));
    return as_type<uint4>(t.read(border, p, step, level));
}

template<int K, int Y>
inline void row(texture2d<float, access::read> t, int2 p, int2 last, uint level, thread uint4 *out) {
    out[0] = neighbor<K, 0, Y>(t, p, last, level);
    out[1] = neighbor<K, 1, Y>(t, p, last, level);
    out[2] = neighbor<K, 2, Y>(t, p, last, level);
    out[3] = neighbor<K, 3, Y>(t, p, last, level);
}

// K = 0 clamps positive neighbors. K = -1 clamps negative neighbors.
// The origin is always a texel inside the selected mip of the view.
template<int K>
inline Sample quartet(texture2d<float, access::read> t, int2 coord, uint level) {
    constexpr sampler point(address::clamp_to_edge, filter::nearest, mip_filter::nearest);
    int2 last = int2(t.get_width(level), t.get_height(level)) - 1;
    int2 a = max(coord + K, int2(0));
    int2 b = min(coord + (K + 1), last);
    Sample r;
    r.plain[0] = as_type<uint4>(t.read(uint2(a), level));
    r.plain[1] = as_type<uint4>(t.read(uint2(b.x, a.y), level));
    r.plain[2] = as_type<uint4>(t.read(uint2(a.x, b.y), level));
    r.plain[3] = as_type<uint4>(t.read(uint2(b), level));
    auto u = t.block_read<2, 1>(point, coord, int2(K, K), level);
    auto v = t.block_read<2, 1>(point, coord, int2(K, K + 1), level);
    auto l = t.block_read<1, 2>(point, coord, int2(K, K), level);
    auto h = t.block_read<1, 2>(point, coord, int2(K + 1, K), level);
    r.rows[0] = as_type<uint4>(u.value<0, 0>());
#if defined(DUPLICATE_NEIGHBOR)
    r.rows[1] = as_type<uint4>(u.value<0, 0>());
#else
    r.rows[1] = as_type<uint4>(u.value<1, 0>());
#endif
    r.rows[2] = as_type<uint4>(v.value<0, 0>());
    r.rows[3] = as_type<uint4>(v.value<1, 0>());
    r.columns[0] = as_type<uint4>(l.value<0, 0>());
    r.columns[1] = as_type<uint4>(h.value<0, 0>());
    r.columns[2] = as_type<uint4>(l.value<0, 1>());
    r.columns[3] = as_type<uint4>(h.value<0, 1>());
    r.scalar[0] = as_type<uint4>(t.read(point, coord, int2(K, K), level));
    r.scalar[1] = as_type<uint4>(t.read(point, coord, int2(K + 1, K), level));
    r.scalar[2] = as_type<uint4>(t.read(point, coord, int2(K, K + 1), level));
    r.scalar[3] = as_type<uint4>(t.read(point, coord, int2(K + 1, K + 1), level));
    // The positive diagonal in a larger stencil can be out of bounds.
    // A pair with an edge sampler would then change its value.
    r.upper = as_type<uint4>(t.read(uint2(coord + 1), level));
    r.clamped = as_type<uint4>(t.read(point, coord, int2(1), level));
    // The other five taps of a 3x3 stencil clamp negative coordinates
    // to zero and preserve out-of-range positive coordinates. Keep
    // the explicit reference independent of the sampler address modes.
    if (K == 0) {
        int2 low = max(coord - 1, int2(0));
        r.rim[0] = as_type<uint4>(t.read(uint2(low.x, coord.y + 1), level));
        r.rim[1] = as_type<uint4>(t.read(uint2(coord.x, coord.y + 1), level));
        r.rim[2] = as_type<uint4>(t.read(uint2(coord.x + 1, low.y), level));
        r.rim[3] = as_type<uint4>(t.read(uint2(coord.x + 1, coord.y), level));
        r.rim[4] = r.upper;
        for (uint p = 0; p < 4; ++p) r.pair[p] = r.rim[p];
        r.center[0] = r.rim[1];
        r.center[1] = r.rim[3];
    } else {
        constexpr sampler bottom(s_address::clamp_to_edge, t_address::clamp_to_border,
                                 border_color::transparent_black, filter::nearest, mip_filter::nearest);
        constexpr sampler right(s_address::clamp_to_border, t_address::clamp_to_edge,
                                border_color::transparent_black, filter::nearest, mip_filter::nearest);
        constexpr sampler border(address::clamp_to_border, border_color::transparent_black,
                                 filter::nearest, mip_filter::nearest);
        r.rim[0] = as_type<uint4>(t.read(bottom, coord, int2(-1, 1), level));
        r.rim[1] = as_type<uint4>(t.read(bottom, coord, int2(0, 1), level));
        r.rim[2] = as_type<uint4>(t.read(right, coord, int2(1, -1), level));
        r.rim[3] = as_type<uint4>(t.read(right, coord, int2(1, 0), level));
        auto south = t.block_read<2, 1>(bottom, coord, int2(-1, 1), level);
        auto east = t.block_read<1, 2>(right, coord, int2(1, -1), level);
        r.pair[0] = as_type<uint4>(south.value<0, 0>());
        r.pair[1] = as_type<uint4>(south.value<1, 0>());
        r.pair[2] = as_type<uint4>(east.value<0, 0>());
        r.pair[3] = as_type<uint4>(east.value<0, 1>());
        r.center[0] = as_type<uint4>(t.read(border, coord, int2(0, 1), level));
        r.center[1] = as_type<uint4>(t.read(border, coord, int2(1, 0), level));
#if defined(WRONG_BORDER)
        r.rim[4] = as_type<uint4>(t.read(point, coord, int2(1, 1), level));
#else
        r.rim[4] = as_type<uint4>(t.read(border, coord, int2(1, 1), level));
#endif
    }
    // The origin may be exactly the extent on either axis. A
    // negative offset can then return to a valid texel.
    for (int j = 0; j < 4; ++j) {
        int2 p = coord + int2(j & 1, j >> 1);
        thread uint4 *out = r.inclusive + j * 16;
        row<K, 0>(t, p, last, level, out);
        row<K, 1>(t, p, last, level, out + 4);
        row<K, 2>(t, p, last, level, out + 8);
        row<K, 3>(t, p, last, level, out + 12);
    }
    return r;
}

kernel void verify_taps(texture2d<float, access::read> t [[texture(0)]],
                        device Sample *out [[buffer(0)]],
                        constant uint &mip [[buffer(1)]],
                        uint2 xy [[thread_position_in_grid]]) {
    uint index = 2 * (xy.y * t.get_width(mip) + xy.x);
    out[index] = quartet<0>(t, int2(xy), mip);
    out[index + 1] = quartet<-1>(t, int2(xy), mip);
}
