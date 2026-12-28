// dxc -T ps_6_6 -E query_sample -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo heap_dimensions.query_sample.dxil heap_dimensions.hlsl
// Repeat for query_range, query_load and query_varying. Sign unsigned output with
// dxil_metal::dxbc::sign_container.
cbuffer Inputs : register(b0) {
    uint images, states, mip;
    float layer;
    float2 scale;
}

float4 query_sample(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> sizes = ResourceDescriptorHeap[images & 65535];
    Texture2DArray<float4> colors = ResourceDescriptorHeap[images >> 16];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    uint w, h, layers, levels, unused;
    // Only the level count is guaranteed at a clamped-off level.
    sizes.GetDimensions(0, w, h, layers, levels);
    sizes.GetDimensions(levels - 1, w, h, layers, unused);
    float3 p = float3(pos.xy * scale, floor(layer * layers));
    float4 c = colors.Sample(s, p);
    // The float fixture tags layers in green, the compressed one in alpha.
    return float4(levels, layers, c.r, c.g + c.a);
}

float4 query_range() : SV_Target {
    Texture2D<float4> sizes = ResourceDescriptorHeap[images % 3];
    uint w, h, levels;
    sizes.GetDimensions(mip, w, h, levels);
    return float4(w, h, levels, 1);
}

float4 query_load() : SV_Target {
    Texture2DArray<float4> t = ResourceDescriptorHeap[images & 65535];
    uint w, h, layers, levels;
    t.GetDimensions(mip, w, h, layers, levels);
    return float4(levels, layers, t.Load(int4(0, 0, 0, 0)).rg);
}

float4 query_varying(float4 pos : SV_Position) : SV_Target {
    uint index = NonUniformResourceIndex(uint(pos.x) & 1);
    Texture2D<float4> t = ResourceDescriptorHeap[index];
    uint w, h, levels;
    t.GetDimensions(0, w, h, levels);
    return float4(levels, 0, 0, 1);
}
