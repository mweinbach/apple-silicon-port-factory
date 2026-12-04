// The unbounded table starts at t5. Heap indices are absolute and deliberately
// have holes. The resource, table and sampler selections vary independently.
Texture2D<float4> table[] : register(t5, space2);
RWStructuredBuffer<float4> result : register(u0);

[numthreads(16, 1, 1)]
void gather(uint i : SV_DispatchThreadID) {
    Texture2D<float4> image = ResourceDescriptorHeap[NonUniformResourceIndex(1 + 2 * (i & 1))];
    SamplerState state = SamplerDescriptorHeap[NonUniformResourceIndex(2 + ((i >> 1) & 1))];
    float4 a = image.SampleLevel(state, float2(-0.375, 0.5), 0);
    float4 b = table[NonUniformResourceIndex((i >> 2) & 1)].Load(int3(i & 3, 0, 0));
    result[i] = a + b;
}
