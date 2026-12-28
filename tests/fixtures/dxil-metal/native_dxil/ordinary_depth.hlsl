// dxc -T cs_6_6 -E ReadDepth -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo ordinary_depth.dxil ordinary_depth.hlsl
// Keep every component of the ordinary R32_FLOAT fetches observable.
Texture2D<float4> image : register(t0);
Texture2D<float4> subview : register(t1);
Texture2D<float> shadow : register(t2);
SamplerState linearClamp : register(s0);
SamplerState whiteBorder : register(s1);
SamplerState blackBorder : register(s2);
SamplerComparisonState depthCompare : register(s3);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(1, 1, 1)]
void ReadDepth()
{
    float2 center = float2(0.25, 0.5);
    report[0] = image.Load(int3(0, 0, 0));
    report[1] = image.Load(int3(-1, 0, 0));
    report[2] = subview.Load(int3(1, 0, 0));
    report[3] = subview.Load(int3(0, 0, 1));
    report[4] = image.SampleLevel(linearClamp, center, 0);
    report[5] = image.SampleLevel(linearClamp, center, 0.5);
    report[6] = image.SampleGrad(linearClamp, center, float2(0.5, 0), float2(0, 1));
    report[7] = image.SampleLevel(linearClamp, float2(0.125, 0.25), 0, int2(1, 0));
    report[8] = image.SampleLevel(whiteBorder, 0, 0);
    report[9] = image.SampleLevel(blackBorder, 0, 0);
    report[10] = image.GatherRed(linearClamp, center);
    report[11] = image.GatherGreen(whiteBorder, 0);
    report[12] = image.GatherBlue(linearClamp, center);
    report[13] = image.GatherAlpha(blackBorder, 0);
    uint w, h, levels;
    subview.GetDimensions(0, w, h, levels);
    report[14] = float4(w, h, levels, 0);
    report[15] = shadow.SampleCmpLevelZero(depthCompare, center, 0.5);
}
