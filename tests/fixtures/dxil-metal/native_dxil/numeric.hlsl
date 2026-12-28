// dxc -T cs_6_5 -E Numeric -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo numeric.dxil numeric.hlsl
cbuffer Settings : register(b0) { uint count; uint stride; uint spare; }
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(64, 1, 1)]
void Numeric(uint lane : SV_DispatchThreadID)
{
    if (lane >= count) return;
    uint2 pair = src.Load2(lane * 8);
    float x = asfloat(pair.x);
    uint at = lane * stride;
    uint packed = f32tof16(x);
    float unpacked = f16tof32(pair.y);
    dst.Store4(at, uint4(packed, asuint(unpacked), f32tof16(unpacked), asuint(f16tof32(packed))));
    uint flags = (isnan(x) ? 1u : 0u) | (isinf(x) ? 2u : 0u) | (isfinite(x) ? 4u : 0u)
        | (x != 0.0f ? 8u : 0u) | (x >= 0.0f ? 16u : 0u);
    dst.Store4(at + 16, uint4(flags, asuint(min(x, 2.0f)), asuint(max(x, -3.0f)), asuint(saturate(x))));
    uint n;
    switch (pair.y & 7u) {
        case 0: n = reversebits(pair.x); break;
        case 1: n = firstbithigh(asint(pair.x)); break;
        case 2: n = firstbitlow(pair.x); break;
        case 3: n = countbits(pair.x); break;
        default: n = (pair.x * 341u + pair.y) ^ 0x8cfc2af1u; break;
    }
    dst.Store4(at + 32, uint4(n, asuint(round(x)), uint(x), asuint(int(x))));
}
