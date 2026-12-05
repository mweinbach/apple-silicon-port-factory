// From this directory, build with
// for entry in paint conditional readBack stamp relay; do
//   dxc -T cs_6_6 -E "$entry" -O3 -Qstrip_debug -Qstrip_reflect image_tiles.hlsl -Fo "image_tiles_$entry.cs.dxil"
// done
StructuredBuffer<uint> tiles : register(t5);
Texture2D<float4> input : register(t0);
RWTexture2D<float4> color : register(u3);
RWTexture2D<unorm float> weight : register(u7);
groupshared float values[64];

uint2 pixel(uint x) {
    uint tile = tiles[x >> 6];
    return uint2(tile & 65535, tile >> 16) * 8 + uint2(x & 7, (x >> 3) & 7);
}

[numthreads(64, 1, 1)]
void paint(uint x : SV_DispatchThreadID) {
    uint2 p = pixel(x);
    uint lane = x & 63;
    values[lane] = 1 + (float)lane;
    GroupMemoryBarrierWithGroupSync();
    color[p] = float4(values[63 - lane], p.x, p.y, 1);
    weight[p] = 1;
}

[numthreads(64, 1, 1)]
void conditional(uint x : SV_DispatchThreadID) {
    uint2 p = pixel(x);
    if (x & 1) color[p] = 1;
    weight[p] = 1;
}

[numthreads(1, 1, 1)]
void readBack(uint3 id : SV_DispatchThreadID) {
    color[id.xy] = input.Load(int3(id.xy, 0));
}

// A single destination with a nonzero payload distinguishes real stores
// from initialized holes. The other entry can supply a subsequent reader.
[numthreads(64, 1, 1)]
void stamp(uint x : SV_DispatchThreadID) {
    uint2 p = pixel(x);
    color[p] = float4(64 - (x & 63), p.x, p.y, 1);
}

[numthreads(64, 1, 1)]
void relay(uint x : SV_DispatchThreadID) {
    uint2 p = pixel(x);
    color[p] = input.Load(int3(p, 0));
    weight[p] = 1;
}
