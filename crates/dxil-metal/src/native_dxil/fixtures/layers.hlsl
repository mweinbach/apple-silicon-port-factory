// dxc -T cs_6_6 -E Layers -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo layers.dxil layers.hlsl
Texture2DArray<float4> layers : register(t0);
Texture3D<float4> volume : register(t1);
SamplerState samp : register(s0);
RWTexture2DArray<float4> dst : register(u0);
RWTexture3D<float4> copy : register(u1);
RWStructuredBuffer<uint4> report : register(u2);

[numthreads(4, 2, 1)]
void Layers(uint3 id : SV_DispatchThreadID)
{
    uint w, h, d, m, x, y, z;
    layers.GetDimensions(0, w, h, d, m);
    volume.GetDimensions(0, x, y, z, m);
    float slice = float(id.x) - 0.5f;
    float2 uv = (float2(id.xy) + 0.5f) / float2(w, h);
    float4 texel = layers.Load(int4(id, 0));
    float4 other = volume.Load(int4(id, 0), int3(0, 0, 1));
    float4 gather = layers.GatherGreen(samp, float3(uv, slice), int2(0, -1));
    float4 sampled = layers.SampleLevel(samp, float3(uv, slice), 0);
    dst[id] = float4(gather.xy, sampled.z, texel.w);
    copy[id] = float4(other.x, gather.zw, sampled.w);
    report[(id.z * 2 + id.y) * 4 + id.x] = uint4(w | (h << 16), d, x | (y << 16), z | (m << 16));
}
