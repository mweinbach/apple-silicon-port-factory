// dxc -T cs_6_6 -E Main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sample_components.dxil sample_components.hlsl
// dxc -T cs_6_6 -E Main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -DCUBES=1 -Fo sample_components.cube.dxil sample_components.hlsl
RWStructuredBuffer<float4> output : register(u0);
SamplerState lowSampler : register(s0);

#if CUBES
TextureCube<float4> a : register(t0);
TextureCube<float4> b : register(t1);
SamplerState highSampler : register(s1);

[numthreads(32, 1, 1)]
void Main(uint id : SV_GroupIndex) {
    uint face = id % 6;
    float axis = (face & 1) ? -1.0f : 1.0f;
    float3 dir = face < 2 ? float3(axis, 0, 0) :
                 face < 4 ? float3(0, axis, 0) : float3(0, 0, axis);
    float mip = float(id % 5) * 0.25f;
    output[3 * id] = a.SampleLevel(lowSampler, dir, mip).xxxx;
    output[3 * id + 1] = b.SampleLevel(highSampler, -dir, 1.0f - mip).xxxx;
    if (id & 1)
        output[3 * id + 2] = a.SampleLevel(highSampler, -dir, mip).xxxx;
    else
        output[3 * id + 2] = float4(3, -4, 5, -6);
}
#else
Texture2D<float4> a : register(t0);
Texture2D<float4> b : register(t1);
Texture2D<float4> c : register(t2);
Texture2D<float4> d : register(t3);

[numthreads(32, 1, 1)]
void Main(uint id : SV_GroupIndex) {
    float2 uv = (float2(id & 7, id >> 3) - float2(2, 1)) * 0.25f + 0.125f;
    output[6 * id] = a.SampleLevel(lowSampler, uv, 0).xxxx;
    output[6 * id + 1] = b.SampleLevel(lowSampler, uv.yx, 0).xyxy;
    output[6 * id + 2] = c.SampleLevel(lowSampler, uv, 0).xyzz;
    output[6 * id + 3] = d.SampleLevel(lowSampler, 1.0f - uv, 0).xyyx;
    // These two full-width results are outside the common body.
    output[6 * id + 4] = a.SampleLevel(lowSampler, uv, 0, int2(1, -1));
    output[6 * id + 5] = b.SampleLevel(lowSampler, uv, 1);
}
#endif
