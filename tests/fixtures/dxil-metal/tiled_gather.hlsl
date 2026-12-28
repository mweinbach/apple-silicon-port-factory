// From this directory
// for entry in writeTile readTile skipLane; do
//   dxc -T cs_6_6 -E "$entry" -O3 -Qstrip_debug -Qstrip_reflect tiled_gather.hlsl -Fo "tiled_gather_$entry.cs.dxil"
// done
StructuredBuffer<uint> tiles : register(t5);
Texture2D<float4> source : register(t0);
Texture2D<float4> neighbors : register(t1);
SamplerState pointClamp : register(s0);
RWTexture2D<float4> color : register(u3);
RWTexture2D<unorm float> weight : register(u7);

uint2 pixel(uint x) {
    uint word = tiles[x >> 6];
    return uint2(word & 65535, word >> 16) * 8 + uint2(x & 7, (x >> 3) & 7);
}

[numthreads(64, 1, 1)]
void writeTile(uint x : SV_DispatchThreadID) {
    uint2 p = pixel(x);
    color[p] = source.GatherRed(pointClamp, float2(0.5, 0.5)) + float4(0, 0, p);
}

[numthreads(64, 1, 1)]
void readTile(uint x : SV_DispatchThreadID) {
    uint2 p = pixel(x);
    float4 v = source.Load(int3(p, 0));
    color[p] = v + neighbors.GatherGreen(pointClamp, float2(0.5, 0.5));
    weight[p] = saturate(v.x);
}

[numthreads(64, 1, 1)]
void skipLane(uint x : SV_DispatchThreadID) {
    if (x & 1) writeTile(x);
}
