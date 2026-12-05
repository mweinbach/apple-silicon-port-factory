// dxc -T ps_6_6 -E ps -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo draw_feedback.ps.dxil draw_feedback.hlsl
// Repeat for ps_6_6 both and vs_6_6 reader, using the entry name in the output filename.
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
Texture2D<float> history : register(t3);
Texture2D<float> bias : register(t4);
SamplerState pointClamp : register(s0);
cbuffer Params : register(b0) { uint offset; }

void ps(float4 p : SV_Position, out float color : SV_Target0, out float observed : SV_Target1) {
    // Mirrored reads cross pixels, including pixels outside a partial draw.
    float2 uv = float2(1.0 - p.x * 0.25, p.y * 0.5);
    observed = history.SampleLevel(pointClamp, uv, 0);
    color = observed * 2.0 + bias.Load(int3(0, 0, 0)) + float(offset);
}

// Two independently eligible readers. Either one can name the output.
void both(float4 p : SV_Position, out float color : SV_Target0, out float observed : SV_Target1) {
    float2 uv = float2(1.0 - p.x * 0.25, p.y * 0.5);
    observed = history.SampleLevel(pointClamp, uv, 0);
    color = observed * 2.0 + bias.SampleLevel(pointClamp, float2(0.125, 0.25), 0) + float(offset);
}

// An additional stage requires the same slot. Disjoint repairs can draw
// with the original vertex read and its depth still in range.
float4 reader(uint i : SV_VertexID) : SV_Position {
    float z = history.Load(int3(0, 0, 0)) / 32.0;
    return float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, z, 1);
}
