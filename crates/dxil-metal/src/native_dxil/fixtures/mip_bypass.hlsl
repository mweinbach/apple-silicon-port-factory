// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo mip_bypass.dxil mip_bypass.hlsl
// For unsigned DXC builds apply dxil_metal::dxbc::sign_container to the output.
// Translation control only. D3D leaves a partially reached group sync undefined.
// The Metal emitter widens the rendezvous to include the bypassing lanes.
Texture2D<float4> source : register(t2);
SamplerState filterState : register(s3);
RWTexture2D<float4> target : register(u1);

[numthreads(2, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    if (i == 0)
        return;
    float4 value = source.SampleLevel(filterState, float2(0.25, 0.5), 1.0);
    GroupMemoryBarrierWithGroupSync();
    target[uint2(i, 0)] = value;
}
