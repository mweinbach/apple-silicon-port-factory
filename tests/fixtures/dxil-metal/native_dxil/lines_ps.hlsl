// dxc -T ps_6_6 -E LinesPS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo lines_ps.dxil lines_ps.hlsl
cbuffer Select : register(b0) { uint slot; }
struct Result {
    float4 color : SV_Target0;
    float4 shadow : SV_Target1;
};

Result LinesPS(float4 position : SV_Position)
{
    Texture1D<float4> stripTex = ResourceDescriptorHeap[slot & 1];
    Texture1DArray<float4> singleton = ResourceDescriptorHeap[2];
    Texture1D<float> depthLine = ResourceDescriptorHeap[3];
    Texture1DArray<float> depthArray = ResourceDescriptorHeap[4];
    SamplerState smp = SamplerDescriptorHeap[0];
    SamplerComparisonState cmp = SamplerDescriptorHeap[1];

    // Eight texels across four pixels. The implicit level is 1.
    float u = position.x * 0.25;
    Result result;
    result.color = float4(stripTex.Sample(smp, u).x,
                          stripTex.SampleBias(smp, u, 1, -1).x,
                          singleton.SampleBias(smp, float2(u, 65536), -1).y,
                          singleton.Load(int3(0, -1, 0)).w);
    result.shadow = float4(depthLine.SampleCmp(cmp, u, 0.5, 1),
                           depthArray.SampleCmp(cmp, float2(u, 0), 0.5),
                           depthLine.Sample(smp, u),
                           depthArray.SampleBias(smp, float2(u, 0), -1));
    return result;
}
