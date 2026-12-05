// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo single_slice.cs.dxil single_slice_cs.hlsl
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
Texture2DArray<float4> layers : register(t0);
Texture2D<float4> image : register(t1);
SamplerState pointFilter : register(s0);
RWByteAddressBuffer report : register(u0);

[numthreads(3, 1, 1)]
void main(uint x : SV_DispatchThreadID) {
    int layer = int(x) - 1;
    uint w, h, n, levels;
    layers.GetDimensions(0, w, h, n, levels);
    uint address = x * 64;
    report.Store4(address, uint4(w, h, n, levels));
    report.Store4(address + 16, asuint(layers.SampleLevel(pointFilter, float3(.25, .25, layer), 0)));
    report.Store4(address + 32, asuint(layers.Load(int4(0, 0, layer, 0))));
    report.Store4(address + 48, asuint(image.Load(int3(0, 0, 0))));
}
