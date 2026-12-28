// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo guarded_roots.dxil guarded_roots.hlsl
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    precise float4 v = asfloat(source.Load4(pos));
    precise float a = 0.0f, b = 0.0f, c = asfloat(0x80000000u), d = 0.0f;
    [branch] if (v.x > 0.0f) a = sqrt(v.x);
    [branch] if (v.y > 0.0f) b = sqrt(v.y);
    // Negative zero is observable. Keep this choice and the store in the last arm.
    [branch] if (v.z > 0.0f) c = sqrt(v.z);
    [branch] if (v.w > 0.0f) {
        d = sqrt(v.w);
        result.Store<float>(pos + 12, d);
    }
    result.Store<float3>(pos, float3(a, b, c));
}
