// dxc -T cs_6_6 -E Levels -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo level_calls.dxil level_calls.hlsl
TextureCube<float4> firstCube : register(t0);
TextureCube<float4> nextCube : register(t1);
SamplerState lowSampler : register(s0);
SamplerState highSampler : register(s1);
RWStructuredBuffer<float4> output : register(u0);

[numthreads(32, 1, 1)]
void Levels(uint id : SV_GroupIndex) {
    uint face = id % 6;
    float axis = (face & 1) ? -1.0f : 1.0f;
    float3 dir = face < 2 ? float3(axis, 0, 0) :
                 face < 4 ? float3(0, axis, 0) : float3(0, 0, axis);
    float mip = float(id % 5) * 0.25f;
    output[3 * id] = firstCube.SampleLevel(lowSampler, dir, mip);
    output[3 * id + 1] = nextCube.SampleLevel(highSampler, -dir, 1.0f - mip);
    if (id & 1)
        output[3 * id + 2] = firstCube.SampleLevel(highSampler, -dir, mip);
    else
        output[3 * id + 2] = float4(3, -4, 5, -6);
}
