#include <metal_stdlib>
using namespace metal;

struct Record {
    uint4 tag;
    uint4 first;
    uint4 lower;
    uint4 last;
    uint4 upper;
    uint4 previous;
};

static __attribute__((noinline)) float4 endpoint(
    texture2d<float> image, sampler state, float2 pos, float request) {
    return image.sample(state, pos, level(request), int2(0));
}

kernel void check_endpoints(
    texture2d<float> image [[texture(0)]], sampler state [[sampler(0)]],
    device Record* rows [[buffer(0)]], constant uint& batch [[buffer(1)]],
    uint lane [[thread_position_in_grid]]) {
    // Include the center, both boundaries, offsets in both directions,
    // positions outside the view and points near the texel transitions.
    uint levels = image.get_num_mip_levels();
    float2 uv = float2(float(int(lane * 37u % 131u) - 32) / 64.0f,
                       float(int(lane * 23u % 97u) - 16) / 64.0f);
    if (lane == 0u) uv = float2(0.5f);
    if (lane == 1u) uv = float2(0.0f);
    if (lane == 2u) uv = float2(1.0f);
    if (lane >= 64u) {
        float x = float(lane - 64u) * 0.015625f;
        uv = float2(x + ((lane & 1u) ? 0.5f : -0.5f) / float(image.get_width()), x);
    }
    float last = float(levels - 1u);
    Record r;
    r.tag = uint4(batch, lane, levels, image.get_width());
    r.first = as_type<uint4>(image.sample(state, uv, level(0.0f), int2(0)));
    r.lower = as_type<uint4>(endpoint(image, state, uv, 0.0f));
    r.last = as_type<uint4>(image.sample(state, uv, level(last), int2(0)));
    r.upper = as_type<uint4>(endpoint(image, state, uv, 15.0f));
    r.previous = as_type<uint4>(endpoint(image, state, uv, max(0.0f, last - 1.0f)));
    rows[batch * 128u + lane] = r;
}
