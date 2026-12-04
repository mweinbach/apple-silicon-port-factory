// dxc -T cs_6_6 -E Compare -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo compare.dxil compare.hlsl
Texture2D<float> single : register(t0);
Texture2DArray<float> layers : register(t1);
SamplerComparisonState compareDepth : register(s0);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(4, 2, 1)]
void Compare(uint3 id : SV_DispatchThreadID)
{
    float2 uv = (float2(id.xy) + 0.5) / float2(4, 2);
    float threshold = float(id.y + 1) * 0.25;
    uint w, h, count, levels;
    layers.GetDimensions(0, w, h, count, levels);
    report[id.y * 4 + id.x] = float4(
        single.SampleCmpLevelZero(compareDepth, uv, threshold),
        single.SampleCmpLevelZero(compareDepth, uv + float2(0.125, 0), threshold),
        layers.SampleCmpLevelZero(compareDepth, float3(uv, id.x - 0.5), threshold, int2(-1, 0)),
        count * 16 + levels);
}
