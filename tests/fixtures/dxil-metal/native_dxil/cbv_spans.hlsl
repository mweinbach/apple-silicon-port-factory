// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -WX -Fo cbv_spans.dxil cbv_spans.hlsl
cbuffer Parameters : register(b0) {
    uint4 all_words;
    float3 triplet;
    uint unused;
    uint2 pair;
    uint2 padding;
    uint4 sparse;
}
StructuredBuffer<uint4> source : register(t0);
RWByteAddressBuffer target : register(u0);

[numthreads(1, 1, 1)]
void main()
{
    target.Store4(0, all_words);
    target.Store3(16, asuint(triplet));
    target.Store2(32, pair);
    target.Store2(48, sparse.yw);
    target.Store4(64, source[0]);
}
