// dxc -T ps_6_6 -E sample_array -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo view_lod.ps.dxil view_lod.hlsl
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
Texture2DArray<float4> image : register(t0);
SamplerState state : register(s5);
cbuffer Params : register(b0) { float2 step_uv; float layer; uint query; }

float4 sample_array(float4 p : SV_Position) : SV_Target {
    float4 color = image.Sample(state, float3(p.xy * step_uv, layer));
    uint w, h, n, levels;
    image.GetDimensions(query, w, h, n, levels);
    return float4(color.xy, w, levels);
}
