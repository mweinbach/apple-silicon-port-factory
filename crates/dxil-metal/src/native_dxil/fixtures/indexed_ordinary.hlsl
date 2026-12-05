// dxc -T cs_6_6 -E ReadPair -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_ordinary.dxil indexed_ordinary.hlsl
ByteAddressBuffer requests : register(t2);
Texture2D<uint4> tiles[] : register(t0, space3);
RWByteAddressBuffer output : register(u0);

// The constant read needs its own admission even when no lane chooses
// that slot dynamically. Resource selection and texel values are uint.
[numthreads(2, 1, 1)]
void ReadPair(uint lane : SV_GroupIndex)
{
    uint index = NonUniformResourceIndex(requests.Load(lane * 16));
    uint4 x = tiles[index].Load(int3(0, 0, 0));
    uint width, height;
    tiles[index].GetDimensions(width, height);
    uint4 fixedValue = tiles[5].Load(int3(0, 0, 0));
    output.Store4(lane * 16, uint4(x.r, x.a, width + height, fixedValue.g));
}
