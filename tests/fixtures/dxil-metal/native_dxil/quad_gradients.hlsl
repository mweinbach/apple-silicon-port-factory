// dxc -T ps_6_5 -E Gradients -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo quad_gradients.dxil quad_gradients.hlsl
ByteAddressBuffer indices : register(t0);
Texture2D<float4> tex[2] : register(t1);
SamplerState nearest : register(s0);

float4 Gradients(float4 p : SV_Position, nointerpolation uint id : TEXCOORD0) : SV_Target
{
    uint index = indices.Load4(16 * id).x & 1;
    float2 q = p.xy;
    switch (uint(p.x) & 3) {
        case 0: q.x -= float(indices.Load(4)) * 0.5;
        case 1: q.x += float(indices.Load(8)) * 0.5; break;
        case 2: q.x -= 1; break;
        default: q.x += 2; break;
    }
    if ((uint(p.y) & 3) == 1 && (uint(p.x) & 1) != 0) discard;
    float dx = ddx_fine(q.x);
    float a = tex[NonUniformResourceIndex(index)].Sample(nearest, q / 8).r;
    float dy = ddy_fine(q.y);
    float b = tex[NonUniformResourceIndex(index)].SampleBias(nearest, q / 8, 1).r;
    return float4(a, b, dx, dy);
}

// dxc -T vs_6_5 -E Triangles -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo quad_triangles.dxil quad_gradients.hlsl
void Triangles(uint vertex : SV_VertexID, out float4 p : SV_Position, out uint id : TEXCOORD0)
{
    // Two triangles share the diagonal. Duplicate that edge so the flat
    // descriptor ID is independent of which vertex is provoking.
    id = vertex / 3;
    uint v = vertex % 3;
    float2 xy = float2(v == 1 ? 1 : -1, v == 2 ? -1 : 1);
    p = float4(id == 0 ? xy : -xy, 0.5, 1);
}
