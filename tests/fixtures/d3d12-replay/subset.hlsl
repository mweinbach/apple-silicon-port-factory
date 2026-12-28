// Project-owned. Rebuild with
// dxc -T cs_6_0 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo subset.cs.dxil subset.hlsl
// dxc -T cs_6_0 -E main -DMIXED -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo subset_mixed.cs.dxil subset.hlsl
ByteAddressBuffer jobs : register(t0);
Texture2D<float4> ordinary : register(t1);
Texture2D<float4> images[] : register(t7, space3);
SamplerState samp : register(s0);
RWByteAddressBuffer output : register(u0);
#ifdef MIXED
ByteAddressBuffer words[] : register(t9, space4);
#endif

[numthreads(4, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint i = jobs.Load(4 * lane) | 4;
    float x = images[NonUniformResourceIndex(i)].SampleGrad(samp, 0.5.xx, float2(1,0), float2(0,1)).x;
    float y = images[1].Load(int3(0,0,0)).x;
    float z = ordinary.Load(int3(0,0,0)).x;
    output.Store3(lane * 12, asuint(float3(x,y,z)));
#ifdef MIXED
    // A second texture interval with a higher lower bound, and a separate
    // sparse raw table. Both contribute to the final four output words.
    uint j = (jobs.Load(4 * lane) & 0x3ffffu) | 8u;
    float other = images[NonUniformResourceIndex(j)].Load(int3(0,0,0)).x;
    uint k = jobs.Load(16 + 4 * lane) & 7u;
    uint bits = words[NonUniformResourceIndex(k)].Load(4 * (k & 1));
    output.Store(48 + 4 * lane, asuint(other) ^ bits);
#endif
}
