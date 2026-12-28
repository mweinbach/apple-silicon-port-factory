// dxc -T cs_6_5 -E StaticFields -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo static_fields.dxil static_fields.hlsl
struct Item {
    uint tag;
    uint4 value;
};
StructuredBuffer<Item> src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(1, 1, 1)]
void StaticFields(uint i : SV_DispatchThreadID)
{
    dst.Store4(0, src[0].value);
    dst.Store4(16, src[4].value);
    // These loads keep the ordinary capped index calculation. For the
    // first, a wrapping 32-bit byte offset could alias the first element.
    dst.Store4(32, src[0x40000000u].value);
    dst.Store4(48, src[i].value);
}
