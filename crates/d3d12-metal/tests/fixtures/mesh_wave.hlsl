// dxc -T as_6_6 -E objectWave -Fo mesh_wave.as.dxil mesh_wave.hlsl
// dxc -T ms_6_6 -E meshWave -Fo mesh_wave.ms.dxil mesh_wave.hlsl
#define RS "RootConstants(num32BitConstants=4, b0)"
struct Payload { uint total; };
groupshared Payload sharedData;

[RootSignature(RS)]
[numthreads(32, 1, 1)]
void objectWave(uint lane : SV_GroupIndex)
{
    uint total = WaveActiveSum(lane) + WaveGetLaneCount();
    if (lane == 0) sharedData.total = total;
    DispatchMesh(1, 1, 1, sharedData);
}

struct V { float4 pos : SV_Position; float4 color : COLOR0; };
[RootSignature(RS)]
[outputtopology("triangle")]
[numthreads(8, 4, 1)]
void meshWave(uint lane : SV_GroupIndex, uint3 local : SV_GroupThreadID,
              uint3 tid : SV_DispatchThreadID, in payload Payload p,
              out vertices V v[4], out indices uint3 tris[2])
{
    uint x = QuadReadAcrossX(local.x) ^ local.x;
    uint y = QuadReadAcrossY(local.y) ^ local.y;
    uint neighbors = WaveActiveSum(x + 2 * y);
    uint row = WaveActiveCountBits(tid.y == 1);
    uint width = WaveGetLaneCount();
    SetMeshOutputCounts(4, 2);
    if (lane < 4) {
        v[lane].pos = float4((lane & 1) ? 1 : -1, (lane & 2) ? 1 : -1, 0.5, 1);
        v[lane].color = float4(p.total - 500, neighbors, width + row, 255) / 255.0;
    }
    if (lane < 2)
        tris[lane] = lane == 0 ? uint3(0, 1, 2) : uint3(1, 3, 2);
}
