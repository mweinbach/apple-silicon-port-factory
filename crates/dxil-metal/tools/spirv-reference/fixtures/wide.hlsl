// Twelve independently indexed read/write images exceed the direct slot limit.
RWTexture2D<float4> images[12] : register(u2, space3);
cbuffer Params : register(b0) { float bias; }

[numthreads(12, 1, 1)]
void updateImages(uint i : SV_GroupIndex) {
    uint j = NonUniformResourceIndex(11 - i);
    images[j][uint2(0, 0)] = images[j][uint2(0, 0)] * 2 + bias + float(i);
}
