// for entry in full partial; do
//   dxc -T cs_6_6 -E "$entry" -O3 -Qstrip_debug -Qstrip_reflect placed_sample.hlsl -Fo "placed_sample.$entry.dxil"
// done
Texture2D<float4> src : register(t0);
SamplerState pointClamp : register(s0);
RWTexture2D<float4> dst : register(u0);

// Sample the upper-left region of a 128 by 128 source at texel centers.
// The odd group dimensions exercise both axes of the coverage check.
[numthreads(7, 5, 1)]
void full(uint3 p : SV_DispatchThreadID) {
    dst[p.xy] = src.SampleLevel(pointClamp, (p.xy + 0.5) / 128, 0);
}

[numthreads(7, 5, 1)]
void partial(uint3 p : SV_DispatchThreadID) {
    float4 value = src.SampleLevel(pointClamp, (p.xy + 0.5) / 128, 0);
    if (p.x & 1)
        dst[p.xy] = value;
}
