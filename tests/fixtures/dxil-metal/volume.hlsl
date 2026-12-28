// for entry in shifted fixed conditional permuted readsDestination; do
//   dxc -T cs_6_6 -E "$entry" -O3 -Qstrip_debug -Qstrip_reflect volume.hlsl -Fo "volume_$entry.cs.dxil"
// done
Texture3D<float3> source : register(t0);
RWTexture3D<float3> target : register(u0);
cbuffer Parameters : register(b0) { uint4 pad; uint4 origin; }

[numthreads(3, 2, 2)]
void shifted(uint3 p : SV_DispatchThreadID) {
    p += uint3(origin.z, 0, origin.x);
    target[p] = source.Load(int4(p, 0));
}

[numthreads(3, 2, 2)]
void fixed(uint3 p : SV_DispatchThreadID) {
    target[p] = source.Load(int4(p, 0));
}

[numthreads(3, 2, 2)]
void conditional(uint3 p : SV_DispatchThreadID) {
    if (p.x != 0) target[p] = source.Load(int4(p, 0));
}

[numthreads(3, 2, 2)]
void permuted(uint3 p : SV_DispatchThreadID) {
    target[p.xzy] = source.Load(int4(p, 0));
}

[numthreads(3, 2, 2)]
void readsDestination(uint3 p : SV_DispatchThreadID) {
    target[p] += source.Load(int4(p, 0));
}
