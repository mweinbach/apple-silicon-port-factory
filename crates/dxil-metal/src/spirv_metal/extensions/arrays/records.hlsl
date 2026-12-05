// Two independently ranged storage tables. The record stride is 20 bytes
// under scalarBlockLayout. Each descriptor selection is lane dependent.
struct Record { float3 prefix; float2 value; };
[[vk::binding(0, 1)]] StructuredBuffer<Record> records[];
[[vk::binding(1, 1)]] StructuredBuffer<uint> indices[2];
[[vk::binding(2, 1)]] RWStructuredBuffer<uint> writes[2];
[[vk::binding(0, 0)]] RWStructuredBuffer<uint4> output;

[[vk::ext_capability(5308)]] // StorageBufferArrayNonUniformIndexing
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint j = indices[NonUniformResourceIndex(i & 1)][i >> 1];
    float2 v = records[NonUniformResourceIndex(i & 1)][j].value;
    uint count, stride;
    records[NonUniformResourceIndex(i & 1)].GetDimensions(count, stride);
    writes[NonUniformResourceIndex(i & 1)][i >> 1] = 37 + i;
    output[i] = uint4(asuint(v), count, j);
}
