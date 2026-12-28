// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo ordered_clamps.dxil ordered_clamps.hlsl
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    float x = asfloat(source.Load(pos));
    // NaN must reach 1 through the inner minimum and 0 through the
    // inner maximum. Keep both intermediate values independently observable.
    precise float upper = min(1.0f, x);
    precise float lower = max(0.0f, x);
    precise float high = max(0.0f, upper);
    precise float low = min(1.0f, lower);
    result.Store4(pos, asuint(float4(high, low, upper, lower)));
}
