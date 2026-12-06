// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo half_store.dxil half_store.hlsl
RWByteAddressBuffer rows : register(u0);
RWTexture2D<float2> image : register(u1);

[numthreads(8, 1, 1)]
void main(uint lane : SV_DispatchThreadID)
{
    uint offset = lane * 32;
    float4 p = asfloat(rows.Load4(offset));
    float bias = asfloat(rows.Load(offset + 16));
    float2 value = float2(p.x / p.y, p.z * p.w + bias);
    rows.Store2(offset + 20, asuint(value));
    image[uint2(lane, 0)] = value;
}
