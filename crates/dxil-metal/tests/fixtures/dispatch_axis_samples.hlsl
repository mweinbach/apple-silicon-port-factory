// dxc -T cs_6_6 -E main -O3 -Qstrip_debug -Qstrip_reflect dispatch_axis_samples.hlsl -Fo dispatch_axis_samples.cs.dxil
Texture2D<float4> gathers : register(t0);
Texture2D<float4> samples : register(t1);
SamplerState state : register(s0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    float2 uv = (tid.xy + 0.5) / 16;
    float4 v;
    switch (tid.z) {
        case 0: v = gathers.GatherRed(state, uv); break;
        case 1: v = samples.SampleLevel(state, uv, 0); break;
        case 2: v = gathers.GatherBlue(state, uv); break;
        default: return;
    }
    result.Store4(16 * (tid.x + 16 * tid.y + 256 * tid.z), asuint(v));
}
