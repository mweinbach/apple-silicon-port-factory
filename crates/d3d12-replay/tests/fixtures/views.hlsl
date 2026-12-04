// Project-owned dispatch replay fixture. Rebuild with
// dxc -T cs_6_6 -E main -Fo views.cs.dxil views.hlsl
cbuffer Params : register(b2, space1) {
    uint bias;
    uint count;
    uint mask;
};
ByteAddressBuffer raw : register(t0);
Buffer<uint> typed : register(t1);
RWTexture2D<uint> image : register(u0);
RWStructuredBuffer<uint> values : register(u1);

[numthreads(4, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    if (i >= count) return;
    uint result = (raw.Load(i * 4) + typed[i] + bias) ^ mask;
    image[uint2(i, 1)] = result;
    values[i] = result + 1;
    values.IncrementCounter();
}
