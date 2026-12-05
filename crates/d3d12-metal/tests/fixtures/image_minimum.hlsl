// dxc -T ps_6_6 -E gradients -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo image_minimum.gradients.dxil image_minimum.hlsl
// Repeat for each entry. Use vs_6_6 for vertex and cs_6_6 for compute.
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
cbuffer Inputs : register(b0) {
    uint images, states, other;
    float layer;
    float2 scale, levels;
}

float4 gradients(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    Texture2DArray<float4> b = ResourceDescriptorHeap[images >> 16];
    Texture2DArray<float4> c = ResourceDescriptorHeap[other];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    SamplerState t = SamplerDescriptorHeap[states >> 16];
    float2 uv = pos.xy * scale;
    float2 dx = float2(scale.x, 0), dy = float2(0, scale.y);
    uint w, h, count, mips, unused;
    // Only the count of levels is required below an active minimum.
    b.GetDimensions(0, w, h, count, mips);
    b.GetDimensions(mips - 1, w, h, count, unused);
    return float4(a.SampleGrad(s, float3(uv, 0), dx, dy).r,
                  b.SampleGrad(t, float3(uv, floor(layer * count)), dx, dy).r,
                  c.SampleGrad(s, float3(uv, 0), dx, dy).r, 10 * mips + count);
}

float4 biased(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    Texture2DArray<float4> b = ResourceDescriptorHeap[images >> 16];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    SamplerState t = SamplerDescriptorHeap[states >> 16];
    float3 p = float3(pos.xy * scale, layer);
    return float4(a.SampleBias(s, p, 1.25).r, a.SampleLevel(t, p, levels.x).r,
                  b.SampleBias(s, p, -0.25).r, b.SampleLevel(t, p, levels.y).r);
}

// The volume makes every sampled state DimensionAware. Both arrays have
// the same sample flags and sampler link, but b also needs a gather.
float4 mixed_uses(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    Texture2DArray<float4> b = ResourceDescriptorHeap[images >> 16];
    Texture3D<float4> volume = ResourceDescriptorHeap[other];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    SamplerState t = SamplerDescriptorHeap[states >> 16];
    float3 p = float3(pos.xy * scale, layer);
    float2 dx = float2(scale.x, 0), dy = float2(0, scale.y);
    uint w, h, count, mips;
    a.GetDimensions(0, w, h, count, mips);
    return float4(a.SampleGrad(s, p, dx, dy).r,
                  b.SampleGrad(s, p, dx, dy).r + b.GatherGreen(s, p).x,
                  volume.SampleLevel(t, 0.5, 0).r, mips);
}

float4 excluded(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    Texture2DArray<float4> b = ResourceDescriptorHeap[images >> 16];
    Texture2DArray<float4> c = ResourceDescriptorHeap[other];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    SamplerState t = SamplerDescriptorHeap[states >> 16];
    float3 p = float3(pos.xy * scale, layer);
    uint w, h, count, mips;
    b.GetDimensions(0, w, h, count, mips);
    return float4(a.SampleGrad(s, p, scale.xx, scale.yy, int2(0, 0), 1).r
                    + a.SampleLevel(t, p, 0).r,
                  mips, c.SampleLevel(t, p, 0).r, c.Load(int4(0, 0, 0, 1)).r);
}

float4 varying(float4 pos : SV_Position) : SV_Target {
    Texture2DArray<float4> a = ResourceDescriptorHeap[NonUniformResourceIndex(uint(pos.x) & 1)];
    SamplerState s = SamplerDescriptorHeap[0];
    return a.SampleLevel(s, float3(0, 0, 0), 0);
}

struct Varying {
    float4 pos : SV_Position;
    float2 result : TEXCOORD0;
};

Varying vertex(uint i : SV_VertexID) {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    Varying v;
    v.pos = float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0, 1);
    v.result = a.SampleLevel(s, float3(0, 0, layer), levels.x).rg;
    return v;
}

float4 fragment(Varying v) : SV_Target {
    Texture2DArray<float4> b = ResourceDescriptorHeap[images >> 16];
    SamplerState t = SamplerDescriptorHeap[states >> 16];
    return float4(v.result, b.SampleGrad(t, float3(0, 0, 0),
                                       float2(scale.x, 0), float2(0, scale.y)).rg);
}

// Pair with view_lod.share_vs to observe its fixed array lookup directly.
float4 depth(float4 p : SV_Position) : SV_Target {
    return float4(p.z * 8, 0, 0, 1);
}

RWByteAddressBuffer result : register(u0);
[numthreads(1, 1, 1)]
void compute() {
    Texture2DArray<float4> a = ResourceDescriptorHeap[images & 65535];
    Texture2DArray<float4> b = ResourceDescriptorHeap[images >> 16];
    SamplerState s = SamplerDescriptorHeap[states & 65535];
    uint w, h, count, mips;
    b.GetDimensions(0, w, h, count, mips);
    result.Store4(4, asuint(float4(a.SampleLevel(s, float3(0, 0, layer), levels.x).rg,
                                   b.SampleGrad(s, float3(0, 0, 0),
                                                float2(scale.x, 0), float2(0, scale.y)).r,
                                   mips)));
}
