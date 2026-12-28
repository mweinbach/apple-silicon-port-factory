// dxc -T vs_6_6 -E vertex -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo packed_depth.vs.dxil packed_depth.hlsl
// dxc -T ps_6_6 -E pixel  -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo packed_depth.ps.dxil packed_depth.hlsl
// Three SRVs of the same D32S8 mip and layer. Both stages consume every
// component, so a bare depth view or a missing stencil alpha changes color.
Texture2DArray<float4> depth : register(t0);
Texture2DArray<float> shadow : register(t1);
Texture2DArray<uint4> stencil : register(t2);
SamplerState nearest : register(s0);
SamplerComparisonState less : register(s1);

struct Varyings {
    float4 position : SV_Position;
    nointerpolation float4 first : TEXCOORD0;
};

Varyings vertex(uint id : SV_VertexID)
{
    Varyings v;
    v.position = float4(id == 1 ? 3 : -1, id == 2 ? 3 : -1, 0.5, 1);
    v.first = depth.Load(int4(0, 0, 0, 0)) + float4(stencil.Load(int4(0, 0, 0, 0)));
    return v;
}

float4 pixel(Varyings v) : SV_Target
{
    float3 uv = float3(v.position.xy / float2(8, 2), 0);
    float4 d = depth.Sample(nearest, uv);
    float4 s = float4(stencil.Load(int4(int2(v.position.xy), 0, 0)));
    float c = shadow.SampleCmp(less, uv, 0.5);
    return v.first + d + s + float4(0, 0, c, 0);
}
