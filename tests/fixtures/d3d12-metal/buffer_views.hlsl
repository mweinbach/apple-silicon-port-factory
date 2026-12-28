// Project-owned SM 6.0 fixture. Regenerate with
// dxc -T cs_6_0 -E main -Fo buffer_views.cs.dxil buffer_views.hlsl
// Volatile table descriptors retain bounds checks under root signature 1.1.
Buffer<uint4> src : register(t0);
Buffer<float4> color : register(t1);
RWBuffer<uint> dst : register(u0);
RWBuffer<unorm float4> packedColor : register(u1);
RWByteAddressBuffer observed : register(u2);

[RootSignature("DescriptorTable(SRV(t0, numDescriptors=2, flags=DESCRIPTORS_VOLATILE),"
               "UAV(u0, numDescriptors=2, flags=DESCRIPTORS_VOLATILE)), UAV(u2)")]
[numthreads(1, 1, 1)]
void main() {
    uint n, m, c, p;
    src.GetDimensions(n);
    dst.GetDimensions(m);
    color.GetDimensions(c);
    packedColor.GetDimensions(p);
    observed.Store4(0, uint4(n, m, c, p));
    observed.Store4(16, src[0]);
    observed.Store4(32, src[n - 1]);
    observed.Store4(48, src[n]);
    observed.Store4(64, uint4(src[0x0fffffff].x, src[0x10000000].x, src[0xffffffff].x, dst[m]));
    observed.Store4(80, uint4(dst[0], dst[m - 1], dst[0xffffffff], src[1].x));
    dst[0] = 0x31;
    dst[m - 1] = 0x7c;
    dst[m] = 0xfe;
    dst[0xffffffff] = 0xfd;
    packedColor[p - 1] = color[c - 1];
    packedColor[p] = 1.0;
}
