// dxc -T cs_6_6 -E main -Fo stencil.cs.dxil stencil.hlsl
// All four views alias one typeless D32S8 allocation. Keep a separate
// green-only register to test exact replay of older zero-alpha views.
Texture2DArray<float> depth : register(t0);
Texture2DArray<uint4> stencil : register(t1);
Texture2DArray<uint4> mapped : register(t2);
Texture2DArray<uint4> green : register(t3);
SamplerComparisonState less : register(s0);
RWByteAddressBuffer result : register(u0);

[numthreads(8, 1, 1)]
void main(uint x : SV_DispatchThreadID) {
    int4 at = int4(x, 0, 0, 0);
    float3 uv = float3((x + 0.5) / 8.0, 0.5, 0);
    uint base = 64 * x;
    result.Store4(base, uint4(asuint(depth.Load(at)),
                              asuint(depth.SampleCmpLevelZero(less, uv, 0.5)),
                              green.Load(at).y, 0xace));
    result.Store4(base + 16, stencil.Load(at));
    result.Store4(base + 32, mapped.Load(at));
    result.Store4(base + 48, stencil.Load(int4(8, 0, 0, 0)));
}
