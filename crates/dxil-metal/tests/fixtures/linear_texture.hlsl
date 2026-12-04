// Project-owned view and data lifetime control. Rebuild with tools/build_fixtures.sh.
cbuffer Values : register(b4, space3) { uint addend; }
Texture2D<uint> source : register(t1);
ByteAddressBuffer words : register(t4);
RWTexture2D<uint> dest : register(u2);

[RootSignature("DescriptorTable(CBV(b4,space=3,offset=1,flags=DATA_VOLATILE),"
               "SRV(t1,offset=3),UAV(u2,offset=0),SRV(t4,offset=2))")]
[numthreads(8, 1, 1)]
void main(uint i : SV_DispatchThreadID)
{
    uint width, height, bytes;
    source.GetDimensions(width, height);
    words.GetDimensions(bytes);
    uint x = i + 1;
    dest[uint2(x, 0)] = source.Load(int3(x, 0, 0)) + words.Load(i * 4)
                       + addend + width + height + bytes;
}
