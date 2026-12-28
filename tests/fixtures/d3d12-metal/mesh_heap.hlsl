// Compile objectMain, meshMain and pixelMain with as_6_6, ms_6_6 and ps_6_6.
#define RS "RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED)"
struct Payload { uint red; };
groupshared Payload data;
struct Vertex { float4 pos : SV_Position; nointerpolation uint2 rg : TEXCOORD3; };

[RootSignature(RS)]
[numthreads(1,1,1)]
void objectMain()
{
    ByteAddressBuffer red = ResourceDescriptorHeap[0];
    data.red = red.Load(0);
    DispatchMesh(1, 1, 1, data);
}

[RootSignature(RS)]
[outputtopology("triangle")]
[numthreads(4,1,1)]
void meshMain(uint i : SV_GroupIndex, in payload Payload p,
              out vertices Vertex v[4], out indices uint3 t[2])
{
    ByteAddressBuffer green = ResourceDescriptorHeap[1];
    // Use both halves and a variable shift at the 32-bit boundary.
    uint64_t mask = uint64_t(1) << (green.Load(0) & 63);
    uint g = uint((mask + 0xffffffffull) >> 32);
    SetMeshOutputCounts(4, 2);
    v[i].pos = float4((i & 1) ? 1 : -1, (i & 2) ? 1 : -1, 0.5, 1);
    v[i].rg = uint2(p.red, g);
    if (i < 2) t[i] = i ? uint3(1,3,2) : uint3(0,1,2);
}

[RootSignature(RS)]
float4 pixelMain(Vertex v) : SV_Target
{
    ByteAddressBuffer blue = ResourceDescriptorHeap[2];
    return float4(v.rg, blue.Load(0), 255) / 255.0;
}
