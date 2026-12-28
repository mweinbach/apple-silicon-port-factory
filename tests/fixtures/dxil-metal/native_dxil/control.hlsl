// dxc -T cs_6_6 -E Rotate -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo control.dxil control.hlsl
cbuffer Params : register(b2, space3) { uint count, rounds, salt; }
StructuredBuffer<uint2> src : register(t4, space1);
RWByteAddressBuffer dst : register(u7, space2);

[numthreads(4, 2, 1)]
void Rotate(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    uint id = group.x * 8 + lane;
    if (id >= count) return;
    uint2 pair = src[id];
    uint a = pair.x, b = pair.y, acc = salt;
    [loop] for (uint i = 0; i < rounds + (id & 1); ++i) {
        acc = (acc * 33u) ^ (a + i);
        uint tmp = a;
        a = b;
        b = tmp;
    }
    dst.Store3(id * 16, uint3(a, b, acc));
}
