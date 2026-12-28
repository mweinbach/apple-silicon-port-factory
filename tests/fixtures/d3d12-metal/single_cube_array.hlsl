// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo single_cube_array.cs.dxil single_cube_array.hlsl
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
TextureCubeArray<float4> inputView : register(t0);
SamplerState linearClamp : register(s0);
RWTexture2DArray<float3> packed : register(u0);
RWByteAddressBuffer report : register(u1);

[numthreads(6, 1, 1)]
void main(uint face : SV_DispatchThreadID) {
    float side = (face & 1) ? -1.0 : 1.0;
    float3 dir = face < 2 ? float3(side, 0, 0) :
                 face < 4 ? float3(0, side, 0) : float3(0, 0, side);
    float layer = face == 1 ? 0.75 : face == 5 ? 1000.0 : float(face) - 2.5;
    float4 pos = float4(dir, layer);
    uint w, h, cubes, levels;
    inputView.GetDimensions(0, w, h, cubes, levels);
    uint offset = face * 48;
    report.Store4(offset, uint4(w, h, cubes, levels));
    report.Store4(offset + 16, asuint(inputView.SampleLevel(linearClamp, pos, -2)));
    report.Store4(offset + 32, asuint(inputView.SampleLevel(linearClamp, pos, 20)));
    packed[uint3(0, 0, face)] = inputView.SampleLevel(linearClamp, pos, 0.5).rgb;
}
