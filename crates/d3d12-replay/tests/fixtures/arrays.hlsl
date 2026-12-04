// Project-owned dispatch replay fixture. Rebuild with
// dxc -T cs_6_6 -E main -Fo arrays.cs.dxil arrays.hlsl
cbuffer RootData : register(b0) { uint scale; };
cbuffer TableData : register(b2, space1) { uint bias; };
Texture2DArray<uint> images[2] : register(t4, space2);
Buffer<uint3> triples : register(t8, space2);
RWByteAddressBuffer output : register(u0);

[numthreads(4, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    uint pixel = images[NonUniformResourceIndex(i & 1)].Load(int4(i, 0, 0, 0));
    output.Store(i * 4, pixel + scale * triples[i].y + bias);
}
