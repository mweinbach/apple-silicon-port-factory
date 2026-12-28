// dxc -T ms_6_5 -E route -Fo mesh_layers.ms.dxil mesh_layers.hlsl
// dxc -T ps_6_5 -E identify -Fo mesh_layers.ps.dxil mesh_layers.hlsl
#define RS "RootConstants(num32BitConstants=4, b0)"

struct Vertex { float4 position : SV_Position; };
struct Primitive {
    uint layer : SV_RenderTargetArrayIndex;
    uint viewport : SV_ViewportArrayIndex;
};

[RootSignature(RS)]
[outputtopology("triangle")]
[numthreads(3, 1, 1)]
void route(uint lane : SV_GroupIndex, uint3 group : SV_GroupID,
           out vertices Vertex v[3], out indices uint3 tri[1],
           out primitives Primitive prim[1])
{
    SetMeshOutputCounts(3, 1);
    v[lane].position = float4(lane == 1 ? 3 : -1, lane == 2 ? 3 : -1, 0, 1);
    if (lane == 0) tri[0] = uint3(0, 1, 2);
    if (lane == 1) prim[0].layer = group.y ^ 1;
    if (lane == 2) prim[0].viewport = group.y;
}

[RootSignature(RS)]
float4 identify(Primitive p) : SV_Target
{
    return float4(p.layer, p.viewport, 1, 1);
}
