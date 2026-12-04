// dxc -T cs_6_6 -E Depth -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo depth_heap66.dxil descriptor_sampling.hlsl

SamplerComparisonState states[2] : register(s5, space4);

[numthreads(32, 1, 1)]
void Depth(uint id : SV_DispatchThreadID)
{
    Texture2D<float> t = ResourceDescriptorHeap[NonUniformResourceIndex(2 + ((id >> 2) & 1))];
    SamplerComparisonState cmp = SamplerDescriptorHeap[NonUniformResourceIndex(4 + (id & 1))];
    SamplerState grad = SamplerDescriptorHeap[NonUniformResourceIndex(6 + ((id >> 1) & 1))];
    RWByteAddressBuffer report = ResourceDescriptorHeap[0];
    float2 uv = (float2((id >> 3) & 3, id >> 5) + 0.5) / float2(4, 2);
    float a = t.SampleCmpLevelZero(cmp, uv, 0.5);
    float b = t.SampleCmpLevelZero(states[NonUniformResourceIndex((id >> 1) & 1)], uv, 0.5);
    float c = t.SampleGrad(grad, uv, float2(0.25, 0), float2(0, 0.5));
    float d = t.SampleGrad(grad, uv, float2(0.5, 0), float2(0, 1));
    report.Store4(id * 16, asuint(float4(a, b, c, d)));
}
