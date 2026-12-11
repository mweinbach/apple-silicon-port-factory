// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo observed_extrema.dxil observed_extrema.hlsl
// Add -D STORE_BITS=1 and -Fo observed_extrema.words.dxil for the integer join.
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    precise float4 v = asfloat(source.Load4(pos));
    precise float a = v.x + v.y;
    precise float b = v.z - v.w;
    precise float c = max(a, b);
    precise float d = min(v.x - v.z, c);
    precise float e = min(d, v.y + v.w);
    precise float f = saturate(e * 0.5f);
    precise float r = 0.0f;
    [branch] if (a > 0.0f) r = sqrt(a);
    // The last minimum escapes as bits. Keep its tie and NaN choices.
#if STORE_BITS
    // An integer phi with a bitcast on one edge must not be treated as
    // a simple guarded square root.
    result.Store4(pos, uint4(asuint(f), e <= 0.0f ? 1u : 2u, asuint(r), asuint(min(a, b))));
#else
    result.Store<float4>(pos, float4(f, e <= 0.0f ? 1.0f : 2.0f, r, min(a, b)));
#endif
}
