// For each of taps and shapes, use
// dxc -T cs_6_6 -E ENTRY -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo decoded_float.ENTRY.dxil decoded_float.hlsl
// Sign unsigned output with dxil_metal::dxbc::sign_container.
TextureCube<float4> cube : register(t0);
TextureCubeArray<float4> cubes : register(t1);
Texture2D<float4> plane : register(t2);
Texture2DArray<float4> planes : register(t3);
Texture3D<float4> volume : register(t4);
ByteAddressBuffer queries : register(t5);
SamplerState state : register(s0);
RWByteAddressBuffer dst : register(u0);

// Observe the real decoded tap independently of the filtering path.
[numthreads(1,1,1)]
void taps(uint i : SV_DispatchThreadID) {
    float4 v = asfloat(queries.Load4(16 * i));
    uint xy = asuint(v.z);
    dst.Store4(32 * i, asuint(plane.Load(int3(xy & 65535, xy >> 16, 0))));
    dst.Store4(32 * i + 16, asuint(plane.SampleLevel(state, v.xy, v.w)));
}

[numthreads(1,1,1)]
void shapes(uint i : SV_DispatchThreadID) {
    float4 v = asfloat(queries.Load4(16 * i));
    float3 ray = float3(1, 1 - 2 * v.y, 1 - 2 * v.x);
    dst.Store4(80 * i, asuint(cube.SampleLevel(state, ray, v.w)));
    dst.Store4(80 * i + 16, asuint(cubes.SampleLevel(state, float4(ray, v.z), v.w)));
    dst.Store4(80 * i + 32, asuint(plane.SampleLevel(state, v.xy, v.w)));
    dst.Store4(80 * i + 48, asuint(planes.SampleLevel(state, v.xyz, v.w)));
    dst.Store4(80 * i + 64, asuint(volume.SampleLevel(state, v.xyz, v.w)));
}
