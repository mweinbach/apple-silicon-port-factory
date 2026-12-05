// Two Vulkan combined bindings. The image and sampler arrays share a
// binding, but the lane chooses their elements independently.
[[vk::binding(0, 1)]] Texture2D<float4> images[2];
[[vk::binding(0, 1)]] SamplerState modes[2];
[[vk::binding(1, 1)]] RWStructuredBuffer<float4> result;
[[vk::binding(2, 1)]] Texture2D<float4> directImage;
[[vk::binding(2, 1)]] SamplerState directSampler;

[numthreads(4, 1, 1)]
void main(uint lane : SV_GroupIndex) {
    float2 uv = float2(1.25, 0.25);
    float4 selected = images[NonUniformResourceIndex(lane & 1)].SampleLevel(
        modes[NonUniformResourceIndex(lane >> 1)], uv, 0);
    result[lane] = selected + 0.5 * directImage.SampleLevel(directSampler, uv, 0);
}
