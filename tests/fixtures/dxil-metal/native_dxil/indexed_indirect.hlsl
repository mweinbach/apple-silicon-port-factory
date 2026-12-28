// dxc -T cs_6_6 -E ReadCommand -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_indirect.dxil indexed_indirect.hlsl
cbuffer Command : register(b0) { uint job; uint salt; }
ByteAddressBuffer requests : register(t2);
Texture2D<float4> tiles[] : register(t0, space3);
ByteAddressBuffer extra[] : register(t7, space4);
RWByteAddressBuffer output : register(u0);

// ExecuteIndirect patches job and salt. The selected registers still depend
// on GPU-written data. Each active command has its own destination.
[numthreads(1, 1, 1)]
void ReadCommand()
{
    uint2 request = requests.Load2(job * 16);
    float4 texel = tiles[NonUniformResourceIndex(request.x)].Load(int3(1, 0, 0));
    uint word = extra[NonUniformResourceIndex(request.y)].Load(0);
    output.Store4(job * 16, uint4(asuint(texel.r), asuint(texel.a), word, salt));
}
