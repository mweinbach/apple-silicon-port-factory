// Project-owned compute control. Rebuild with tools/build_fixtures.sh.
// The 12-byte constants leave padding before the next root pointer. One table
// starts after a hole and includes a dynamically indexed, bounded SRV array.
cbuffer Push : register(b2, space1) { uint base; uint scale; uint tag; }
cbuffer Values : register(b3, space1) { uint addend; }
ByteAddressBuffer seed : register(t3, space2);
StructuredBuffer<uint> inputs[2] : register(t6, space2);
RWByteAddressBuffer results : register(u1, space2);

[RootSignature("RootConstants(num32BitConstants=3,b2,space=1),"
               "CBV(b3,space=1),SRV(t3,space=2),"
               "DescriptorTable(SRV(t6,numDescriptors=2,space=2,offset=3),UAV(u1,space=2))")]
[numthreads(8, 1, 1)]
void main(uint i : SV_DispatchThreadID)
{
    uint v = inputs[tag & 1][i];
    results.Store((base + i) * 4, seed.Load(i * 4) + scale * v + addend + tag);
}
