// dxc -T cs_6_6 -E Compare -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo compare.dxil compare.hlsl
Texture2D<float> single : register(t0);
Texture2DArray<float> layers : register(t1);
SamplerComparisonState compareDepth : register(s0);
SamplerState ordinary : register(s1);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(4, 2, 1)]
void Compare(uint3 id : SV_DispatchThreadID)
{
    float2 uv = (float2(id.xy) + 0.5) / float2(4, 2);
    float threshold = float(id.y + 1) * 0.25;
    uint w, h, count, levels;
    layers.GetDimensions(0, w, h, count, levels);
    uint index = 2 * (id.y * 4 + id.x);
    report[index] = float4(
        single.SampleCmpLevelZero(compareDepth, uv, threshold),
        single.SampleCmpLevelZero(compareDepth, uv + float2(0.125, 0), threshold),
        layers.SampleCmpLevelZero(compareDepth, float3(uv, id.x - 0.5), threshold, int2(-1, 0)),
        count * 16 + levels);
    report[index + 1] = float4(
        single.SampleLevel(ordinary, uv, 0),
        layers.Load(int4(id.xy, 1, 0)),
        layers.SampleGrad(ordinary, float3(uv, 1), float2(0.5, 0), float2(0, 1)),
        single.Load(int3(-1, id.y, 0)));
}
