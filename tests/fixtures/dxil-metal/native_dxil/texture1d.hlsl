// dxc -T cs_6_6 -E Lines -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo texture1d.dxil texture1d.hlsl
Texture1D<float4> sourceLine : register(t0);
Texture1DArray<float4> layers : register(t1);
SamplerState filterLine : register(s0);
RWTexture1D<int> dst : register(u0);
RWTexture1DArray<uint> dstLayers : register(u1);
RWStructuredBuffer<uint4> report : register(u2);

[numthreads(8, 1, 1)]
void Lines(uint i : SV_DispatchThreadID)
{
    uint mip = i < 4 ? i : i == 4 ? 256 : i == 5 ? ~0u : 0;
    uint slice = i == 6 ? 65536 : i == 7 ? ~0u : i;
    uint w, m, aw, count, am, dw, daw, dc;
    sourceLine.GetDimensions(mip, w, m);
    layers.GetDimensions(mip, aw, count, am);
    dst.GetDimensions(dw);
    dstLayers.GetDimensions(daw, dc);
    uint base = 7 * i;
    report[base] = uint4(w, m, aw, count);
    report[base + 1] = uint4(am, dw, daw, dc);
    report[base + 2] = asuint(sourceLine.Load(int2(i - 1, mip), 1));
    report[base + 3] = asuint(layers.Load(int3(1, slice, 0), -1));

    float u = (float(i) + 0.5) / 4.0;
    float2 uv = float2(u, float(i) - 1.5);
    report[base + 4] = asuint(float4(
        sourceLine.SampleLevel(filterLine, u, 0.5).x,
        layers.SampleLevel(filterLine, uv, 0, -1).x,
        sourceLine.SampleGrad(filterLine, u, 0.5, 0).x,
        layers.SampleGrad(filterLine, uv, 0, 0.5, 1).x));

    // Each lane owns a distinct destination, including out-of-range cases.
    dst[i] = -int(10 + i);
    dstLayers[uint2(1, slice)] = 20 + i;
    report[base + 5] = uint4(asuint(dst[i]), dstLayers[uint2(1, slice)],
                             asuint(sourceLine.Load(int2(0, mip)).x), 123);
    report[base + 6] = asuint(layers.Load(int3(i == 0 ? 65536 : i, 0, mip)));
}
