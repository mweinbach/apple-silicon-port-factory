// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo adjacent_tests.dxil adjacent_tests.hlsl
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    precise float2 v = asfloat(source.Load2(pos));
    // Both failures skip the store, even for neighboring lanes.
    [branch] if (!any(v < 0.0)) {
        [branch] if (!any(v >= 1.0)) {
            result.Store(pos, source.Load(pos + 8));
        }
    }
    // The second condition controls a different incoming value.
    uint which = 1;
    [branch] if (v.x > 0.0) {
        which = 2;
        [branch] if (v.y > 0.0) which = source.Load(pos + 12);
    }
    result.Store(pos + 4, which);
    // A write before a second test must remain conditional.
    [branch] if (v.x < 1.0) {
        result.Store(pos + 8, 3);
        [branch] if (v.y < 1.0) result.Store(pos + 12, 4);
    }
}
