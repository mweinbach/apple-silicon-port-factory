// DXC casts the group pointer for this store. dxil-spirv expresses the
// pointer alias with OpCopyObject. Exercise the optimized result on device.
groupshared uint scratch[32];
RWStructuredBuffer<float> result : register(u0);

[numthreads(32, 1, 1)]
void exchange(uint i : SV_GroupIndex) {
    scratch[i] = asuint(float(i) * 3.5f);
    GroupMemoryBarrierWithGroupSync();
    result[i] = asfloat(scratch[31 - i]);
}
