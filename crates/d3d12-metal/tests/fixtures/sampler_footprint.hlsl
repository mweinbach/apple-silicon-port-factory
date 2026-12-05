// dxc -T cs_6_5 -E CS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sampler_footprint.cs.dxil sampler_footprint.hlsl
Texture2D<float4> image : register(t0);
SamplerState state : register(s0);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(1, 1, 1)]
void CS()
{
    // Texel (6, 7) in a 16 by 16 view. The green step starts at x = 8.
    float2 uv = float2(6.5, 7.5) / 16;
    float2 x = float2(1, 0) / 16, y = x.yx;
    report[0] = image.SampleGrad(state, uv, 8 * x, y);
    report[1] = image.SampleGrad(state, uv, x, 8 * y);
    report[2] = image.SampleGrad(state, uv, x, 8 * y, int2(2, 0));
    report[3] = float4(
        image.SampleGrad(state, uv, 2 * x, 2 * y).x,
        image.SampleGrad(state, uv, 8 * x, 4 * x).x,
        image.SampleGrad(state, uv, 4 * x + y, 4 * x - y).x,
        image.SampleGrad(state, uv, x, y / 4).x);
    report[4] = float4(
        image.SampleGrad(state, uv, 0, 0).x,
        image.SampleGrad(state, uv, 8 * x, y, int2(0, 0), 1.25).x,
        image.SampleGrad(state, uv, 8 * x, y, int2(0, 0), 4.01).x,
        image.SampleLevel(state, uv, 1).x);
    // Perpendicular unit diagonals land exactly at the first mip midpoint.
    // The unequal parallel pair has major length 35/4. Normalizing by its
    // largest component can destroy parallelism before the ellipse test.
    float2 d = 0.25 * (3*x + 4*y);
    report[5] = float4(
        image.SampleGrad(state, uv, x+y, x-y).x,
        image.SampleGrad(state, uv, d, 7*d).x,
        image.SampleGrad(state, uv, -7*d, d).x,
        image.SampleGrad(state, uv, x/1024, y/2048).x);
}
