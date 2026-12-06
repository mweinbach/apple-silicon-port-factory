// Metal Shading Language 4.1, section 6.13. Address only valid faces at
// mip zero. Vary the signed coordinates around all four edges and corners.
#include <metal_stdlib>
using namespace metal;

constexpr sampler fixed_edge(coord::normalized, address::clamp_to_edge, filter::nearest);

kernel void cube_reads(texturecube<float> source [[texture(0)]],
                       sampler bound_edge [[sampler(0)]],
                       device float4 *output [[buffer(0)]],
                       uint i [[thread_position_in_grid]]) {
    int2 point = int2(int(i & 7u), int((i >> 3) & 7u)) - 2;
    uint face = i >> 6;
    device float4 *row = output + 14 * i;
    row[0] = source.read(fixed_edge, point, face, 0u);
    row[1] = source.read(bound_edge, point, face, 0u);
    auto fx = source.block_read<2, 1>(fixed_edge, point, face, 0u);
    auto bx = source.block_read<2, 1>(bound_edge, point, face, 0u);
    auto fy = source.block_read<1, 2>(fixed_edge, point, face, 0u);
    auto by = source.block_read<1, 2>(bound_edge, point, face, 0u);
    row[2] = fx.value<0, 0>();
    row[3] = fx.value<1, 0>();
    row[4] = bx.value<0, 0>();
    row[5] = bx.value<1, 0>();
    row[6] = fy.value<0, 0>();
    row[7] = fy.value<0, 1>();
    row[8] = by.value<0, 0>();
    row[9] = by.value<0, 1>();

    // Independent control. Do not assume either sampler form handles the
    // boundary. Only issue a block read when the entire block is in range.
    int last = int(source.get_width()) - 1;
    auto checked = [&](int2 xy) {
        return source.read(uint2(clamp(xy, int2(0), int2(last))), face, 0u);
    };
    row[10] = checked(point);
    row[11] = checked(point + int2(1, 0));
    if (all(point >= 0) && point.y <= last && point.x < last) {
        auto pair = source.block_read<2, 1>(fixed_edge, point, face, 0u);
        row[12] = pair.value<0, 0>();
        row[13] = pair.value<1, 0>();
    } else {
        row[12] = row[10];
        row[13] = row[11];
    }
}
