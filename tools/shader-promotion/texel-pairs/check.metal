#include <metal_stdlib>
using namespace metal;

struct Sample {
    uint4 plain[4], rows[4], columns[4], scalar[4], upper, clamped;
};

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
