// dxc -T cs_6_6 -E ReadTiles -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_texture.dxil indexed_texture.hlsl
// dxc -T cs_6_6 -E ReadTiles -DMIXED -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_mixed.dxil indexed_texture.hlsl
ByteAddressBuffer requests : register(t2);
Texture2D<float4> tiles[] : register(t0, space3);
SamplerState pointSampler : register(s0);
RWByteAddressBuffer output : register(u0);
RWTexture2D<float4> image : register(u1);
#ifdef MIXED
ByteAddressBuffer extra[] : register(t7, space4);
#endif

// The two selectors have different lower bounds. Lane zero leaves before
// the wave sum. Its requests and those of skipped iterations must be inert.
[numthreads(32, 1, 1)]
void ReadTiles(uint lane : SV_GroupIndex)
{
    if (!lane || lane >= 8) return;
    uint4 job = requests.Load4(lane * 16);
    uint value = lane;
    [loop] for (uint i = 0; i < job.y; ++i) {
        uint index = job.x + i * job.z;
        float4 x = tiles[NonUniformResourceIndex(index)].SampleGrad(
            pointSampler, float2(0.25, 0.5), float2(0.5, 0), float2(0, 1));
        value += uint(x.r) + uint(x.a);
    }
    uint other = NonUniformResourceIndex(job.w | 1u);
    uint width, height, levels;
    tiles[other].GetDimensions(0, width, height, levels);
    value += width + height + levels + uint(tiles[other].Load(int3(1, 0, 0)).r);
#ifdef MIXED
    value += extra[NonUniformResourceIndex(job.w)].Load(0);
#endif
    uint total = WaveActiveSum(value);
    uint prefix = WavePrefixSum(value);
    output.Store4(lane * 16, uint4(value, total, prefix, lane));
    if (WaveIsFirstLane()) image[uint2(0, 0)] = float4(total, value, 0, 1);
}
