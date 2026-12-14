// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo fused_dot.dxil fused_dot.hlsl
// Repeat with -Gis -Fo fused_dot.precise.dxil.
ByteAddressBuffer args : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main() {
    float4 a = asfloat(args.Load4(0));
    float4 b = asfloat(args.Load4(16));
    result.Store3(0, asuint(float3(dot(a.xy, b.xy), dot(a.xyz, b.xyz), dot(a, b))));
}
