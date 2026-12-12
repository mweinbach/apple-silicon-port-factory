// dxc -T cs_6_5 -E ReadRecord -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo read_record.dxil read_record.hlsl
struct Record {
    uint4 first;
    float3 second;
    uint tag;
    uint2 last;
};
StructuredBuffer<Record> src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(16, 1, 1)]
void ReadRecord(uint lane : SV_GroupIndex)
{
    // The high indices include values whose low byte offset aliases
    // element zero after a wrapping 32-bit multiply by 40.
    uint i = lane < 12 ? lane : (lane == 12 ? 0xffffffffu :
             lane == 13 ? 0x20000000u : lane == 14 ? 107374183u : 0x80000000u);
    Record r = src[i];
    uint base = lane * 48;
    dst.Store4(base, r.first);
    dst.Store3(base + 16, asuint(r.second));
    dst.Store(base + 28, r.tag);
    dst.Store2(base + 32, r.last);
}
