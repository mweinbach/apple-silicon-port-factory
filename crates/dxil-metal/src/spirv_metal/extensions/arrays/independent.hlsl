// Distinct selectors in one SIMD group. Crossing the right texture edge
// distinguishes repeat from clamp, even for the same texture and level.
struct Params { float4 bias; };
[[vk::binding(3, 2)]] Texture2D<float4> images[];
[[vk::binding(2, 1)]] SamplerState samplers[2];
[[vk::binding(5, 4)]] ConstantBuffer<Params> params[];
[[vk::binding(0, 0)]] RWStructuredBuffer<float4> output;

[[vk::ext_capability(5306)]] // UniformBufferArrayNonUniformIndexing
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    float4 color = images[NonUniformResourceIndex((i & 1) * 4)].SampleLevel(
        samplers[NonUniformResourceIndex((i >> 1) & 1)], float2(1.25, 0.25), 0);
    output[i] = color + params[NonUniformResourceIndex(i >> 2)].bias;
}
