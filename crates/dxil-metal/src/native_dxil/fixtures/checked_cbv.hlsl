// dxc -T cs_6_5 -E Bounds -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -WX -Fo checked_cbv.dxil checked_cbv.hlsl
cbuffer Parameters : register(b0) {
    float3 weights;
    uint count;
    uint seed;
}
cbuffer Extra : register(b1) {
    uint salt;
}
RWByteAddressBuffer dst : register(u0);

[numthreads(8, 1, 1)]
void Bounds(uint lane : SV_GroupIndex)
{
    uint result = lane;
    // The nonzero arm proves words 0..3 of Parameters accessible. It
    // proves nothing about seed, salt, or the load after the merge.
    [branch] if (count != 0) {
        [loop] for (uint i = 0; i < min(count, 4u); ++i) {
            [branch] if ((lane ^ i) & 1u) {
                result += asuint(weights.x) ^ asuint(weights.y) ^ asuint(weights.z);
            } else {
                result ^= salt + seed;
            }
        }
    }
    dst.Store2(8 * lane, uint2(result, asuint(weights.y)));
}
