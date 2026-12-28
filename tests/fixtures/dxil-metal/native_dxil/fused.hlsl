// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo fused.dxil fused.hlsl
// Compile again with -Gis -Fo fused.precise.dxil.
ByteAddressBuffer args : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main() {
    float3 a = asfloat(args.Load3(0));
    float3 b = asfloat(args.Load3(12));
    float3 c = asfloat(args.Load3(24));
    float3 d = asfloat(args.Load3(36));
    float p = d.x * d.y;
    result.Store(0, asuint(a.x * a.y + a.z));
    result.Store(4, asuint(b.x * b.y - b.z));
    result.Store(8, asuint(c.z - c.x * c.y));
    result.Store(12, asuint(p));
    result.Store(16, asuint(p + d.z));
}
