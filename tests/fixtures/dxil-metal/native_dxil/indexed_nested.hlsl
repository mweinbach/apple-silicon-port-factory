// dxc -T cs_6_6 -E NestedLoads -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_nested.dxil indexed_nested.hlsl
ByteAddressBuffer requests : register(t2);
Texture2D<float4> colors : register(t3);
ByteAddressBuffer data[] : register(t7, space3);
RWByteAddressBuffer output : register(u0);
RWTexture2D<float4> pixel : register(u1);

[numthreads(32, 1, 1)]
void NestedLoads()
{
    uint lane = WaveGetLaneIndex();
    if (lane == 0) return;
    uint color = 0;
    if (WaveIsFirstLane())
        color = (uint)colors.Load(int3(0, 0, 0)).x;
    color = WaveReadLaneFirst(color);
    uint sum = color;
    [loop] for (uint i = 0; i < 1 + (lane >> 4); ++i) {
        uint x = 0;
        [loop] for (uint j = 0; j < 1 + (lane & 1); ++j) {
            uint slot = i && j ? requests.Load(4 * lane) : 0;
            x += data[NonUniformResourceIndex(slot)].Load(0);
        }
        sum += WaveActiveSum(x);
    }
    uint total = WaveActiveSum(sum);
    if (WaveIsFirstLane()) {
        output.InterlockedAdd(0, total);
        pixel[uint2(0, 0)] = float4(total, color, 1, 1);
    }
}
