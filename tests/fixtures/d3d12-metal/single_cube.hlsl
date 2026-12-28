// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo single_cube.cs.dxil single_cube.hlsl
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
TextureCube<float4> cube : register(t0, space1);
TextureCubeArray<float4> arrayView : register(t1, space1);
SamplerState pointFilter : register(s0);
RWByteAddressBuffer output : register(u0);
cbuffer Params : register(b0) { uint faces; }

[numthreads(6, 1, 1)]
void main(uint2 id : SV_DispatchThreadID) {
    if (id.x >= faces)
        return;
    float side = (id.x & 1) ? -1.0 : 1.0;
    float3 dir = (id.x < 2) ? float3(side, 0, 0) :
                 (id.x < 4) ? float3(0, side, 0) : float3(0, 0, side);
    uint offset = 32 * (id.y * 6 + id.x);
    output.Store4(offset, asuint(cube.SampleLevel(pointFilter, dir, id.y)));
    output.Store4(offset + 16, asuint(arrayView.SampleLevel(pointFilter, float4(dir, 0), id.y)));
}
