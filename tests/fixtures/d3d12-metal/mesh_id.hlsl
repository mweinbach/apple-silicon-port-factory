// dxc -T ms_6_5 -E exportID -Fo mesh_id.ms.dxil mesh_id.hlsl
// dxc -T ps_6_5 -E consumeID -Fo mesh_id.ps.dxil mesh_id.hlsl
#define RS "RootConstants(num32BitConstants=4, b0)"
struct Vertex { float4 p : SV_Position; };
struct Primitive { uint id : SV_PrimitiveID; };
[RootSignature(RS)]
[outputtopology("triangle")]
[numthreads(4,1,1)]
void exportID(uint i : SV_GroupIndex, out vertices Vertex v[4], out indices uint3 t[2], out primitives Primitive p[2]) {
    SetMeshOutputCounts(4, 2);
    v[i].p = float4((i & 1) ? 1 : -1, (i & 2) ? 1 : -1, 0.5, 1);
    if (i < 2) {
        t[i] = i ? uint3(1,3,2) : uint3(0,1,2);
        p[i].id = (i == 0 ? 0x78563412u : 0xf1a5bc8du);
    }
}
[RootSignature(RS)]
float4 consumeID(uint id : SV_PrimitiveID) : SV_Target {
    return float4(id & 255, (id >> 8) & 255, (id >> 16) & 255, id >> 24) / 255.0;
}
