// dxc -T cs_6_5 -E Repeat -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo repeated_texels.dxil repeated_texels.hlsl
Texture2D<float4> first : register(t0);
Texture2D<float4> other : register(t1);
RWStructuredBuffer<uint4> results : register(u0);

[numthreads(32, 1, 1)]
void Repeat(uint id : SV_GroupIndex) {
    int2 p = int2(id & 3, id >> 2);
    uint4 before = asuint(first.Load(int3(p, 0)));
    GroupMemoryBarrierWithGroupSync();
    uint4 after = asuint(first.Load(int3(p, 0)));
    uint4 next = asuint(first.Load(int3(p.yx, 0)));
    uint4 mip = asuint(first.Load(int3(p, 1)));
    uint4 neighbor = asuint(other.Load(int3(p, 0)));
    DeviceMemoryBarrierWithGroupSync();
    uint4 late = asuint(first.Load(int3(p, 0)));
    results[6 * id] = before;
    results[6 * id + 1] = after;
    results[6 * id + 2] = next;
    results[6 * id + 3] = mip;
    results[6 * id + 4] = neighbor;
    results[6 * id + 5] = late;
}
