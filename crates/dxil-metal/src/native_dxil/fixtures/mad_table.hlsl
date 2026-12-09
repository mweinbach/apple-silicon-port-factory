// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo mad_table.dxil mad_table.hlsl
// Repeat with -Gis -Fo mad_table.precise.dxil.
ByteAddressBuffer args : register(t0);
RWByteAddressBuffer result : register(u0);
static const float table[4] = {1.0f, -1.0f, 0.5f, -0.5f};

[numthreads(1, 1, 1)]
void main() {
    uint4 p = args.Load4(0);
    float3 v = asfloat(p.xyz);
    float c = table[p.w & 3u];
    result.Store(0, asuint(mad(v.x, v.y, v.z)));
    result.Store(4, asuint(mad(v.x, v.y, c)));
    result.Store(8, asuint(v.x * v.y + c));
    result.Store(12, asuint(c));
}
