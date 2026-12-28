// Two candidate kernels for the project's static_samplers.cs.dxil fixture.
// Each is intentionally wrong for the other root signature.
#include <metal_stdlib>
using namespace metal;

struct TextureEntry { ulong address; texture2d<float> texture; ulong metadata; };
struct SamplerEntry { sampler state; ulong unused; ulong metadata; };
struct Root {
    constant TextureEntry *textures;
    device float4 *output;
    constant SamplerEntry *samplers;
};
static_assert(sizeof(TextureEntry) == 24 && sizeof(SamplerEntry) == 24 && sizeof(Root) == 24);

inline void sample_pair(constant Root &args, uint lane, uint mirror) {
    float2 uv((float(lane) + 0.5f) * (3.0f / 16.0f) - 1.0f, 0.5f);
    auto tex = args.textures[0].texture;
    args.output[lane * 2] = tex.sample(args.samplers[mirror].state, uv, level(0));
    args.output[lane * 2 + 1] = tex.sample(args.samplers[1 - mirror].state, uv, level(0));
}

kernel void table_order(constant Root &args [[buffer(2)]], uint lane [[thread_position_in_grid]]) {
    sample_pair(args, lane, 0);
}

kernel void static_order(constant Root &args [[buffer(2)]], uint lane [[thread_position_in_grid]]) {
    sample_pair(args, lane, 1);
}

// The caller must report a missing specialization before submitting this kernel.
constant uint mirror_index [[function_constant(0)]];
kernel void specialized_order(constant Root &args [[buffer(2)]], uint lane [[thread_position_in_grid]]) {
    sample_pair(args, lane, mirror_index);
}
