// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo mip_loop.dxil mip_loop.hlsl
// For unsigned DXC builds apply dxil_metal::dxbc::sign_container to the output.
cbuffer Params : register(b1) {
    float4 unused;
    float4 levels;
};
Texture2DArray<float4> source : register(t2);
SamplerState filterState : register(s3);
RWTexture2DArray<float4> target : register(u1);

[numthreads(2, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    // Invocation zero cannot vouch for the other invocation. A zero count
    // skips every sample, including when the unused LOD names the UAV.
    if (i == 0)
        return;
    [loop]
    for (uint j = 0; float(j) < levels.w; ++j) {
        float3 uv = float3(0.25, 0.5, 1 - j);
        target[uint3(0, 0, j)] = source.SampleLevel(filterState, uv, levels.z, int2(1, -1));
    }
}
