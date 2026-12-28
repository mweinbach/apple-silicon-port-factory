// dxc -HV 2021 -T cs_6_5 -E Observe -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -WX -Fo observed_halves.dxil observed_halves.hlsl
// Only the first conversion is hidden behind the ordered maximum.
// The second conversion also escapes through a raw store.
cbuffer Limits : register(b0) { uint count; uint stride; }
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(64, 1, 1)]
void Observe(uint lane : SV_DispatchThreadID)
{
    if (lane >= count) return;
    uint2 p = src.Load2(lane * 8);
    float clamped = max(f16tof32(p.x) * 2.0f - 0.25f, 0.0f);
    float raw = f16tof32(p.y);
    dst.Store4(lane * stride, uint4(asuint(clamped), asuint(raw),
        asuint(max(raw * -1.0f, 0.0f)), p.x));
}
