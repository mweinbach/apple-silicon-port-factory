// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo mip.dxil mip.hlsl
// Repeat with -D FIXED=1 -Fo mip_fixed.dxil for the literal case.
// For unsigned DXC builds apply dxil_metal::dxbc::sign_container to each output.
cbuffer Params : register(b1) {
    float4 unused;
    float4 levels;
};
Texture2DArray<float4> source : register(t2);
SamplerState filterState : register(s3);
RWTexture2DArray<float4> target : register(u1);

[numthreads(2, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
#if FIXED
    float mip = 1.0;
#else
    float mip = levels.z;
#endif
    // Reverse the relative slices. Exercise both a positive and a negative
    // texel offset at the selected mip, including the clamp at the edge.
    float3 uv = float3(0.25, 0.5, 1 - i);
    target[uint3(0, 0, i)] = source.SampleLevel(filterState, uv, mip, int2(1, -1));
}
