// dxc -T cs_6_6 -E Depth -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo lines_depth.dxil lines_depth.hlsl
Texture1D<float> depthLine : register(t0);
Texture1DArray<float> depthLayers : register(t1);
SamplerComparisonState compareDepth : register(s0);
SamplerState pointDepth : register(s1);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(4, 1, 1)]
void Depth(uint i : SV_DispatchThreadID)
{
    report[i] = float4(
        depthLine.SampleCmpLevelZero(compareDepth, i * 0.25, 0.5, 1),
        depthLayers.SampleCmpLevelZero(compareDepth, float2(0.5, float(i) - 0.5), 0.5, -1),
        depthLine.SampleGrad(pointDepth, 0.125, 0, 0.5),
        depthLayers.Load(int3(0, i, 0)));
}
