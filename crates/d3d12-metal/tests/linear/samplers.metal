// Independent implementation of the project-owned static_samplers.hlsl fixture.
#include <metal_stdlib>
using namespace metal;
struct TextureSlot { ulong unused; texture2d<float> tex; ulong meta; };
struct SamplerSlot { sampler state; ulong unused; ulong meta; };
struct OutputSlot { device float4 *data; ulong unused; ulong meta; };
struct Root {
    constant TextureSlot *textures;
    device float4 *output;
    constant SamplerSlot *samplers;
};
static_assert(sizeof(TextureSlot) == 24 && sizeof(SamplerSlot) == 24 &&
              sizeof(OutputSlot) == 24 && sizeof(Root) == 24, "argument layout");

inline void sample_pair(texture2d<float> tex, sampler a, sampler b, device float4 *out, uint i) {
    float2 uv(-1.0f + (float(i) + 0.5f) / 16.0f * 3.0f, 0.5f);
    out[2 * i] = tex.sample(a, uv, level(0));
    out[2 * i + 1] = tex.sample(b, uv, level(0));
}

kernel void table_order(constant Root &r [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    sample_pair(r.textures[0].tex, r.samplers[0].state, r.samplers[1].state, r.output, i);
}
kernel void static_order(constant Root &r [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    sample_pair(r.textures[0].tex, r.samplers[1].state, r.samplers[0].state, r.output, i);
}

// The harness supplies byte offsets from either MSC reflection or its own sparse layout.
kernel void flat(constant uchar *r [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    auto tex = reinterpret_cast<constant TextureSlot *>(r + TEX_OFFSET);
    auto a = reinterpret_cast<constant SamplerSlot *>(r + S0_OFFSET);
    auto b = reinterpret_cast<constant SamplerSlot *>(r + S1_OFFSET);
    auto out = reinterpret_cast<constant OutputSlot *>(r + OUT_OFFSET);
    sample_pair(tex->tex, a->state, b->state, out->data, i);
}
