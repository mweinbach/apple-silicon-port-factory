#include <metal_stdlib>
using namespace metal;

struct Output {
    uint4 pixel;
    uint4 row0, row1;
    uint4 column0, column1;
    uint4 base, implicit;
    uint4 echo;
};

inline Output read_pairs(texturecube<float> tex, uint4 q, bool rely_on_clamp) {
    const int2 coord = int2(q.xy);
    const uint face = q.z, mip = q.w;
    constexpr sampler point(address::clamp_to_edge, filter::nearest, mip_filter::nearest);
    constexpr sampler spatial(address::clamp_to_edge);
    uint side = tex.get_width(mip);
    uint4 pixel = as_type<uint4>(tex.read(q.xy, face, mip));
    Output out = {pixel, pixel, pixel, pixel, pixel,
                  as_type<uint4>(tex.read(q.xy, face, 0u)),
                  as_type<uint4>(tex.read(spatial, coord, face, mip)), q};

    // At the end of an axis, replicate the last texel explicitly. The
    // second kernel measures what happens without these two guards.
    if (rely_on_clamp || q.x + 1u < side) {
        auto row = tex.block_read<2, 1>(point, coord, face, mip);
        out.row0 = as_type<uint4>(row.value<0, 0>());
        out.row1 = as_type<uint4>(row.value<1, 0>());
    }
    if (rely_on_clamp || q.y + 1u < side) {
        auto column = tex.block_read<1, 2>(point, coord, face, mip);
        out.column0 = as_type<uint4>(column.value<0, 0>());
        out.column1 = as_type<uint4>(column.value<0, 1>());
    }
    return out;
}

kernel void guarded_pairs(texturecube<float> tex [[texture(0)]],
                          device const uint4* requests [[buffer(0)]],
                          device Output* result [[buffer(1)]],
                          uint id [[thread_position_in_grid]]) {
    result[id] = read_pairs(tex, requests[id], false);
}

kernel void hardware_clamp(texturecube<float> tex [[texture(0)]],
                           device const uint4* requests [[buffer(0)]],
                           device Output* result [[buffer(1)]],
                           uint id [[thread_position_in_grid]]) {
    result[id] = read_pairs(tex, requests[id], true);
}
