// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo bounded_saturates.dxil bounded_saturates.hlsl
// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo bounded_saturates.precise.dxil bounded_saturates.hlsl
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    float4 v = asfloat(source.Load4(pos));
    float first = saturate(v.x * 2.0);
    float second = saturate(1.0 - saturate((v.x - 0.5) * 2.0));
    result.Store2(pos, asuint(float2(first, second)));
    [branch] if (v.y >= 1.0 || v.z >= 1.0)
        return;
    result.Store2(pos + 8, asuint(saturate(v.yz)));
}
