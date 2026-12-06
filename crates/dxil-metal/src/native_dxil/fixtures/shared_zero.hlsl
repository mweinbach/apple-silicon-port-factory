// dxc -T cs_6_6 -E Planes -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo shared_zero.dxil shared_zero.hlsl
Texture2D<float4> a : register(t0);
Texture2D<float4> b : register(t1);
Texture2D<float4> c : register(t2);
Texture2D<float4> d : register(t3);
SamplerState state : register(s0);
RWStructuredBuffer<float4> output : register(u0);

[numthreads(32,1,1)]
void Planes(uint id : SV_GroupIndex) {
    float2 uv = (float2(id & 7, id >> 3) - float2(2, 1)) * 0.25f + 0.125f;
    output[6*id]   = a.SampleLevel(state, uv, 0);
    output[6*id+1] = b.SampleLevel(state, uv.yx, 0);
    output[6*id+2] = c.SampleLevel(state, uv, 0, int2(0, 0));
    output[6*id+3] = d.SampleLevel(state, 1.0f - uv, 0);
    output[6*id+4] = a.SampleLevel(state, uv, 0, int2(1,-1));
    output[6*id+5] = b.SampleLevel(state, uv, 1);
}
