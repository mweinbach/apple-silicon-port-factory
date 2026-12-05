// dxc -T ms_6_6 -E mesh -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo mesh_depth.ms.dxil mesh_depth.hlsl
// The pixel shader reads t1. ExecuteIndirect can replace the triangle depth.
cbuffer Params : register(b0) { float z; };
struct Vertex { float4 position : SV_Position; };

[outputtopology("triangle")]
[numthreads(1, 1, 1)]
void mesh(out vertices Vertex v[3], out indices uint3 tri[1]) {
    SetMeshOutputCounts(3, 1);
    v[0].position = float4(-1, -1, z, 1);
    v[1].position = float4(-1,  3, z, 1);
    v[2].position = float4( 3, -1, z, 1);
    tri[0] = uint3(0, 1, 2);
}
