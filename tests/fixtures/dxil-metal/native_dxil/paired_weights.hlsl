// dxc -T cs_6_6 -E Weights -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo paired_weights.dxil paired_weights.hlsl
Texture2D<float4> a : register(t0);
Texture2D<float4> b : register(t1);
SamplerState first : register(s0);
SamplerState second : register(s1);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(32,1,1)]
void Weights(uint id : SV_GroupIndex) {
    float2 uv = (float2(id & 7, id >> 3) + 0.5f) * 0.125f;
    // Mix positive normal, negative and zero floors within one group.
    float lo = uv.x * 2.0f - 0.375f;
    float2 step = float2(uv.x, -uv.y) * 0.0625f;
    float2 sum = 0;
    [unroll]
    for (uint i = 1; i <= 10; ++i) {
        float2 delta = step * float(i);
        float2 x = a.SampleLevel(first, uv + delta, 0).xy;
        float2 y = a.SampleLevel(first, uv - delta, 0).xy;
        float wx = 1.0f / max(x.x, lo);
        float wy = 1.0f / max(y.y, lo);
        float2 w = float2(wx + y.x, wy + x.y);
        float2 p = b.SampleLevel(second, uv + delta, 0).xy;
        float2 q = b.SampleLevel(second, uv - delta, 0).xy;
        sum += (p + q) * w;
    }
    report[id] = float4(sum, uv);
}
