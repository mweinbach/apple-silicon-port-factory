// For stage vs and ps, run
// dxc -T STAGE_6_6 -E STAGE -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo single_cube.STAGE.dxil single_cube_draw.hlsl
// Repeat ps with -DARRAY_NEIGHBOR=1 -Fo single_cube_array.ps.dxil.
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
TextureCube<float4> cube : register(t0);
TextureCubeArray<float4> arrayView : register(t1);
#ifdef ARRAY_NEIGHBOR
TextureCubeArray<float4> neighbor : register(t2);
#else
TextureCube<float4> neighbor : register(t2);
#endif
SamplerState pointFilter : register(s0);
cbuffer Params : register(b0) { uint mip; }

struct Vertex {
    float4 position : SV_Position;
    nointerpolation float4 positiveZ : TEXCOORD0;
    nointerpolation float4 negativeX : TEXCOORD1;
};

Vertex vs(uint i : SV_VertexID) {
    Vertex v;
    v.position = float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0.5, 1);
    v.positiveZ = cube.SampleLevel(pointFilter, float3(0, 0, 1), mip);
    v.negativeX = arrayView.SampleLevel(pointFilter, float4(-1, 0, 0, 0), mip);
    return v;
}

uint4 ps(Vertex v) : SV_Target {
#ifdef ARRAY_NEIGHBOR
    float4 negativeZ = arrayView.SampleLevel(pointFilter, float4(0, 0, -1, 0), mip);
    float4 positiveY = neighbor.SampleLevel(pointFilter, float4(0, 1, 0, mip + 6), mip);
#else
    float4 negativeZ = cube.SampleLevel(pointFilter, float3(0, 0, -1), mip);
    float4 positiveY = neighbor.SampleLevel(pointFilter, float3(0, 1, 0), mip);
#endif
    uint x = uint(v.position.x);
    return asuint(x == 0 ? v.positiveZ : x == 1 ? v.negativeX : x == 2 ? negativeZ : positiveY);
}
