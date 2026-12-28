// dxc -T ps_6_6 -E sample_array -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo view_lod.ps.dxil view_lod.hlsl
// Repeat for each remaining entry, naming the output view_lod.<entry>.dxil.
// Use vs_6_6 for share_vs.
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

float4 load_too(float4 p : SV_Position) : SV_Target {
    return sample_array(p) + image.Load(int4(0, 0, 0, 0));
}

float4 gather_too(float4 p : SV_Position) : SV_Target {
    return sample_array(p) + image.GatherRed(state, float3(p.xy * step_uv, layer));
}

Texture2DArray<float4> neighbor : register(t1);

float4 share(float4 p : SV_Position) : SV_Target {
    return sample_array(p) + neighbor.Sample(state, float3(p.xy * step_uv, layer));
}

float4 share_vs(uint i : SV_VertexID) : SV_Position {
    float z = neighbor.SampleLevel(state, float3(0, 0, 0), 0).x / 8;
    return float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, z, 1);
}

float4 instruction_min(float4 p : SV_Position) : SV_Target {
    return image.Sample(state, float3(p.xy * step_uv, layer), int2(0, 0), 1.0);
}

Texture2D<float4> surface : register(t0);

float4 sample_2d(float4 p : SV_Position) : SV_Target {
    return surface.Sample(state, p.xy * step_uv);
}

// The same aggregate access flags as sample_2d. Gather still needs view mip zero.
float4 gather_2d(float4 p : SV_Position) : SV_Target {
    return sample_2d(p) + surface.GatherRed(state, p.xy * step_uv);
}

Texture2D<float4> detail : register(t1);
SamplerState aux : register(s3);

float4 pairs(float4 p : SV_Position) : SV_Target {
    float2 uv = p.xy * step_uv;
    return float4(surface.Sample(state, uv).ra, detail.SampleLevel(aux, uv, query).ra);
}

// Each sampler is also used by the other image.
float4 two_samplers(float4 p : SV_Position) : SV_Target {
    float2 uv = p.xy * step_uv;
    return float4(surface.Sample(state, uv).r, detail.SampleLevel(aux, uv, query).r,
                  surface.SampleBias(aux, uv, 1.25, int2(1, 0)).r,
                  detail.SampleGrad(state, uv, float2(.125, 0), float2(0, .125)).r);
}

float4 other_gather(float4 p : SV_Position) : SV_Target {
    float2 uv = p.xy * step_uv;
    return float4(surface.Sample(state, uv).r, detail.GatherRed(state, uv).xyz);
}

float4 mixed(float4 p : SV_Position) : SV_Target {
    SamplerState s = SamplerDescriptorHeap[query & 7];
    Texture2D<float4> t = ResourceDescriptorHeap[2];
    float2 uv = p.xy * step_uv;
    return float4(surface.Sample(s, uv).rg, t.Sample(state, uv).rg);
}

SamplerState choices[3] : register(s3);

float4 ranged(float4 p : SV_Position) : SV_Target {
    return surface.SampleGrad(choices[query % 3], p.xy * (step_uv * 0.125),
                              float2(step_uv.x, 0), float2(0, step_uv.y));
}
