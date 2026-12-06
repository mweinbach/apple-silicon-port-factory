// dxc -T cs_6_6 -E VolumeRun -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sample_run.dxil sample_run.hlsl
Texture3D<float4> a : register(t0);
Texture3D<float4> b : register(t1);
Texture3D<float4> c : register(t2);
Texture3D<float4> d : register(t3);
SamplerState state : register(s0);
RWStructuredBuffer<float4> dst : register(u0);

[numthreads(32,1,1)]
void VolumeRun(uint id : SV_GroupIndex) {
    int3 p = int3(id & 7, id >> 3, (id * 3) & 7) - int3(2, 1, 2);
    float3 uvw = float3(p) * 0.25f + 0.125f;
    GroupMemoryBarrierWithGroupSync();
    float4 r0 = a.SampleLevel(state, uvw, 0);
    float4 r1 = b.SampleLevel(state, uvw, 0);
    float4 r2 = c.SampleLevel(state, uvw, 0);
    float4 r3 = d.SampleLevel(state, uvw, 0);
    dst[4*id] = r0;
    dst[4*id+1] = r1;
    dst[4*id+2] = r2;
    dst[4*id+3] = r3;
}
