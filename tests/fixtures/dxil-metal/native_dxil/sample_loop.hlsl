// dxc -T cs_6_6 -E Fold -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sample_loop.dxil sample_loop.hlsl
Texture2D<float4> a : register(t0);
Texture2D<float4> b : register(t1);
SamplerState first : register(s0);
SamplerState second : register(s1);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(32,1,1)]
void Fold(uint id : SV_GroupIndex) {
    float2 uv = (float2(id & 7, id >> 3) + 0.5f) * 0.125f;
    float2 step = float2(uv.x, -uv.y) * 0.0625f;
    float sum = 0;
    float weight = 0;
    [unroll]
    for (uint i = 1; i <= 10; ++i) {
        float2 delta = step * float(i);
        float x = a.SampleLevel(first, uv + delta, 0).x;
        float y = b.SampleLevel(second, uv - delta, 0).y;
        float w = saturate(x * 0.5f);
        sum += y * w;
        weight += w;
    }
    report[id] = float4(sum, weight, uv);
}
