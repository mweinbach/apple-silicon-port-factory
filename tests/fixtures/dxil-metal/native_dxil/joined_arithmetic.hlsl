// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo joined_arithmetic.dxil joined_arithmetic.hlsl
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    precise float4 v = asfloat(source.Load4(pos));
    precise float a, b, c, d;
    [branch] if (v.x > v.y) a = v.z - v.y;
    else a = v.z * v.x / max(v.y, 0.5f) - v.x;
    [branch] if (v.y < v.w) b = v.z * v.w / max(v.x, 0.5f) - v.y;
    else b = v.y - v.w;
    // Different final operations cannot be merged.
    [branch] if (v.z < v.x) c = v.y - v.z;
    else c = v.w * v.z + v.x;
    // An extra observable use of the arm must survive.
    [branch] if (v.w > 0.0f) {
        d = v.z - v.w;
        result.Store(pos + 12, asuint(d));
    } else {
        d = v.x * v.w - v.z;
    }
    result.Store3(pos, asuint(float3(a, b, c + d)));
}
