// dxc -T cs_6_6 -E Atomic -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo lines_atomic.dxil lines_atomic.hlsl
RWTexture1D<int> singleDst : register(u0);
RWTexture1DArray<uint> arrayDst : register(u1);
RWStructuredBuffer<uint2> report : register(u2);

[numthreads(8, 1, 1)]
void Atomic(uint i : SV_DispatchThreadID)
{
    int old;
    uint prior;
    uint x = i == 7 ? 65536 : i;
    uint layer = i == 6 ? 65536 : i == 7 ? ~0u : i;
    InterlockedMin(singleDst[x], -int(10 + i), old);
    InterlockedCompareExchange(arrayDst[uint2(1, layer)], 99u, i + 20u, prior);
    report[i] = uint2(asuint(old), prior);
}
