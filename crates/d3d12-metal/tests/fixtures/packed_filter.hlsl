// For each entry sweep, edges, gradient and pairs run
// dxc -T cs_6_5 -E ENTRY -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo packed_filter.ENTRY.dxil packed_filter.hlsl
// For direct use cs_6_6. Sign unsigned output with dxil_metal::dxbc::sign_container.
Texture1D<float4> line0 : register(t0);
Texture1DArray<float4> lines : register(t1);
Texture2D<float4> plane : register(t2);
Texture2DArray<float4> planes : register(t3);
Texture3D<float4> volume : register(t4);
ByteAddressBuffer inputs : register(t5);
Texture2D<float4> other : register(t6);
SamplerState s : register(s0);
SamplerState independent : register(s1);
RWByteAddressBuffer dst : register(u0);

[numthreads(1,1,1)]
void sweep(uint i : SV_DispatchThreadID) {
    float f = float(i) / 256;
    float u = .25 + f / 2;
    uint p = 128 * i;
    dst.Store4(p,       asuint(line0.SampleLevel(s, u, 0)));
    dst.Store4(p + 16,  asuint(lines.SampleLevel(s, float2(u, .5), 0)));
    dst.Store4(p + 32,  asuint(plane.SampleLevel(s, float2(u, .25), 0)));
    dst.Store4(p + 48,  asuint(plane.SampleLevel(s, float2(.25, u), 0)));
    dst.Store4(p + 64,  asuint(planes.SampleLevel(s, float3(.25, u, 1.5), 0)));
    dst.Store4(p + 80,  asuint(volume.SampleLevel(s, float3(.25, .25, u), 0)));
    dst.Store4(p + 96,  asuint(line0.SampleLevel(s, .25, f)));
    dst.Store4(p + 112, asuint(lines.SampleLevel(s, float2(u, 99), 0, -1)));
}

[numthreads(1,1,1)]
void edges(uint i : SV_DispatchThreadID) {
    float4 v = asfloat(inputs.Load4(i * 16));
    uint p = 64 * i;
    dst.Store4(p,      asuint(plane.SampleLevel(s, v.xy, v.w)));
    dst.Store4(p + 16, asuint(plane.SampleLevel(s, v.xy, v.w, int2(-8, 7))));
    dst.Store4(p + 32, asuint(volume.SampleLevel(s, v.xyz, v.w)));
    dst.Store4(p + 48, asuint(volume.SampleLevel(s, v.xyz, v.w, int3(7, -8, -3))));
}

[numthreads(1,1,1)]
void gradient(uint i : SV_DispatchThreadID) {
    float4 v = asfloat(inputs.Load4(i * 16));
    float4 a = plane.SampleGrad(s, v.xy, float2(1, 0), float2(0, .25), int2(0, 0), v.z);
    dst.Store4(i * 32, asuint(a));
    dst.Store4(i * 32 + 16, asuint(plane.SampleLevel(s, v.xy, v.w)));
}

[numthreads(1,1,1)]
void pairs() {
    dst.Store4(0, asuint(plane.SampleLevel(s, .5, 0)));
    dst.Store4(16, asuint(plane.SampleLevel(independent, .5, 0)));
    dst.Store4(32, asuint(other.SampleLevel(independent, .5, 0)));
}

#if __SHADER_TARGET_MINOR >= 6
[numthreads(1,1,1)]
void direct() {
    Texture2D<float4> t = ResourceDescriptorHeap[2];
    SamplerState state = SamplerDescriptorHeap[0];
    dst.Store4(0, asuint(t.SampleLevel(state, .5, 0)));
}
#endif

// Compile indexed and projected like sweep. The common table has a
// load-only prefix and a suffix which can also be sampled.
Texture2D<float4> indexedImages[4] : register(t0);
[numthreads(1,1,1)]
void indexed() {
    uint i = inputs.Load(0);
    float4 loaded = indexedImages[NonUniformResourceIndex((i >> 2) & 3)].Load(0);
    float4 sampled = indexedImages[NonUniformResourceIndex((i & 1) | 2)].SampleLevel(s, 0.5, 0);
    dst.Store4(0, asuint(loaded));
    dst.Store4(16, asuint(sampled));
}

RWTexture2D<float4> target : register(u1);
[numthreads(1,1,1)]
void projected() {
    float4 v = plane.SampleLevel(s, 0.5, 1);
    dst.Store4(0, asuint(v));
    target[uint2(0,0)] = v;
}
