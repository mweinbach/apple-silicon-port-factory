// dxc -T ps_6_6 -E samples -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo heap_lod.samples.dxil heap_lod.hlsl
// Repeat for gather_too, query_too, instruction_min and computed_indices.
// Build load_vs as vs_6_6.
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
cbuffer Inputs : register(b0) {
    uint images, states, singleImage;
    float layer;
    float2 scale, origin;
}

float4 samples(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    Texture2DArray<float4> b = ResourceDescriptorHeap[images >> 16];
    Texture2D<float4> c = ResourceDescriptorHeap[singleImage];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    SamplerState t = SamplerDescriptorHeap[states >> 16];
    float2 uv = pos.xy * scale + origin;
    float3 p = float3(uv, layer);
    return float4(a.Sample(s, p).r, b.Sample(s, p).r, c.Sample(t, uv).r,
                  a.Sample(t, p, int2(1, 0)).r);
}

float4 gather_too(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    float3 p = float3(pos.xy * scale + origin, layer);
    return a.Sample(s, p) + a.GatherRed(s, p);
}

float4 query_too(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    Texture2DArray<float4> b = ResourceDescriptorHeap[images >> 16];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    uint w, h, layers, levels;
    a.GetDimensions(0, w, h, layers, levels);
    float3 p = float3(pos.xy * scale + origin, layer);
    return float4(a.Sample(s, p).r, b.Sample(s, p).r, w, levels);
}

float4 instruction_min(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    return a.Sample(s, float3(pos.xy * scale + origin, layer), int2(0, 0), 1.0);
}

// These uniform expressions have finite ranges but no inline mask/shift
// proof. Submission must check every reachable image and sampler.
float4 computed_indices(float4 pos : SV_Position) : SV_Target {
    Texture2D<float4> t = ResourceDescriptorHeap[images % 3];
    SamplerState s = SamplerDescriptorHeap[states % 6];
    return t.Sample(s, pos.xy * scale + origin);
}

float4 load_vs(uint i : SV_VertexID) : SV_Position {
    Texture2DArray<float4> a = ResourceDescriptorHeap[0];
    return float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, a.Load(int4(0, 0, 0, 0)).r / 8, 1);
}
