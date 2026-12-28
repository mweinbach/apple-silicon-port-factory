// Windows WARP reference for buffer_views_warp.exe --defaults
// dxc -T cs_6_0 -E main -Fo buffer_view_defaults.cs.dxil buffer_view_defaults.hlsl
Buffer<float4> floats : register(t0);
Buffer<uint4> uints : register(t1);
Buffer<int4> ints : register(t2);
RWByteAddressBuffer result : register(u0);

[RootSignature("DescriptorTable(SRV(t0, numDescriptors=3, flags=DESCRIPTORS_VOLATILE)), UAV(u0)")]
[numthreads(1, 1, 1)]
void main() {
    // The views contain exactly two elements. Capture the last valid load,
    // the first invalid load, and a negative index interpreted as unsigned.
    result.Store4(0, asuint(floats[1]));
    result.Store4(16, asuint(floats[2]));
    result.Store4(32, asuint(floats[0xffffffff]));
    result.Store4(48, uints[1]);
    result.Store4(64, uints[2]);
    result.Store4(80, uints[0xffffffff]);
    result.Store4(96, asuint(ints[1]));
    result.Store4(112, asuint(ints[2]));
    result.Store4(128, asuint(ints[0xffffffff]));
}
