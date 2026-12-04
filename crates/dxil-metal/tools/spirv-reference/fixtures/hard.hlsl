// Same register in two spaces, a lengths side table, divergent data,
// shared memory, a fixed wave size, and a separate atomic result.
ByteAddressBuffer values : register(t0, space1);
ByteAddressBuffer other : register(t0, space2);
cbuffer Params : register(b0, space1) { uint bias; }
RWByteAddressBuffer result : register(u0, space1);
groupshared uint sharedValues[32];

[WaveSize(32)]
[numthreads(32, 1, 1)]
void reduce(uint i : SV_GroupIndex) {
    uint bytes;
    values.GetDimensions(bytes);
    uint x = values.Load(i * 4);
    uint y = other.Load(i * 4);
    uint v = ((x & 1) ? x + y : x ^ y) + bias;
    sharedValues[i] = v;
    GroupMemoryBarrierWithGroupSync();
    uint total = WaveActiveSum(v);
    result.Store(4 * i, total + sharedValues[31 - i] + bytes);
    result.InterlockedAdd(128, v);
}
