// Loads and stores select different images and disjoint rows in one dispatch.
[[vk::binding(2, 0)]] Texture2D<float4> inputs[];
[[vk::binding(1, 1)]] RWTexture2D<float4> planes[2];

[[vk::ext_capability(5307)]] // SampledImageArrayNonUniformIndexing
[[vk::ext_capability(5309)]] // StorageImageArrayNonUniformIndexing
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint d = i & 1;
    int x = int(i >> 1);
    float4 a = inputs[NonUniformResourceIndex(d * 2)].Load(int3(x, 0, 0));
    a += inputs[1].Load(int3(3 - x, 3, 0));
    float4 b = planes[NonUniformResourceIndex(1 - d)][uint2(x, 1)];
    uint w, h;
    planes[NonUniformResourceIndex(d)].GetDimensions(w, h);
    planes[NonUniformResourceIndex(d)][uint2(x, 2)] = a + b + float4(0, 0, w, h);
}
