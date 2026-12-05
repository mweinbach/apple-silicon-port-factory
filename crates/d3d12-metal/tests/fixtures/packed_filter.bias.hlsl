// dxc -T ps_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo packed_filter.bias.dxil packed_filter.bias.hlsl
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
Texture2DArray<float4> image : register(t0);
SamplerState state : register(s5);
cbuffer Params : register(b0) { float2 step_uv; float layer; uint query; }

float4 main(float4 p : SV_Position) : SV_Target {
    return image.SampleBias(state, float3(p.xy * step_uv, layer), 0.75);
}
