// Project-owned dispatch replay fixtures. Rebuild with
// dxc -T cs_6_6 -E main -Fo planes.cs.dxil depth.hlsl
// dxc -T cs_6_6 -E main -DCOMPARE=1 -Fo compare.cs.dxil depth.hlsl
Texture2DArray<float> depths : register(t0);
RWByteAddressBuffer result : register(u0);
#ifdef COMPARE
SamplerComparisonState less : register(s0);
#else
Texture2DArray<uint2> stencils : register(t1);
#endif

[numthreads(8, 1, 1)]
void main(uint x : SV_DispatchThreadID) {
#ifdef COMPARE
    float3 uv = float3((x + 0.5) / 8.0, 0.5, 0);
    result.Store(4 * x, asuint(depths.SampleCmpLevelZero(less, uv, 0.5)));
#else
    int4 at = int4(x, 0, 0, 0);
    result.Store2(8 * x, uint2(asuint(depths.Load(at)), stencils.Load(at).y));
#endif
}
