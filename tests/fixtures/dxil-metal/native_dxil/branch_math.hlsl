// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo branch_math.dxil branch_math.hlsl
// Repeat with -Gis -Fo branch_math.precise.dxil.
ByteAddressBuffer args : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint base = lane * 16;
    float4 v = asfloat(args.Load4(base));
    [branch] if (v.w != 0.0f) {
        result.Store(base, asuint(v.x / v.y));
        result.Store(base + 4, asuint(1.0f / v.y));
        result.Store(base + 8, asuint(v.x * v.y + v.z));
    } else {
        result.Store(base + 12, asuint(v.z));
    }
}
