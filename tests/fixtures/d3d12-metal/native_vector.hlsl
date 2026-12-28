// dxc -T lib_6_9 -validator-version 1.9 -disable-payload-qualifiers -Qstrip_debug -Qstrip_reflect -Fo native_vector.dxil native_vector.hlsl
// Link Distance to the independent hit and miss stages in native_distance.
RaytracingAccelerationStructure scene : register(t0);
struct Row {
    float2 xy;
    vector<uint, 9> a;
    vector<uint, 16> b;
};
StructuredBuffer<Row> origins : register(t1);
RWByteAddressBuffer outputWords : register(u0);
struct DistancePayload { float t; };

[shader("raygeneration")]
void Distance() {
    uint i = DispatchRaysIndex().x;
    Row row = origins[i];
    float2 xy = row.xy;
    RayDesc ray;
    ray.Origin = float3(xy, -1);
    ray.Direction = float3(0, 0, 1);
    ray.TMin = 0.125;
    ray.TMax = 16;
    DistancePayload p;
    p.t = -17;
    TraceRay(scene, RAY_FLAG_FORCE_OPAQUE, 255, 0, 0, 0, ray, p);

    float2 edge = max(abs(xy - 0.5), float2(0.25, 0.125));
    uint bits = (all(xy > 0.3) ? 1 : 0) | (any(xy < 0.0) ? 2 : 0);
    uint sum = 0;
    [unroll] for (uint j = 0; j < 9; ++j) sum += (1 + j) * row.a[j];
    [unroll] for (uint k = 0; k < 16; ++k) sum += (21 + k) * row.b[k];
    bits |= sum << 2;
    // Exactly three dwords at a four-dword stride. Preserve every guard.
    outputWords.Store3(16 * i, uint3(asuint(p.t), asuint(dot(edge.yx, float2(2, 4))), bits));
    if (i == 0) outputWords.Store<vector<uint, 9> >(128, row.a);
}

// Legal controls. The first observes residency, the second has a dynamic
// byte address which cannot in general be advanced in i32 without wrapping.
[shader("raygeneration")]
void Residency() {
    uint status;
    float2 xy = origins.Load(DispatchRaysIndex().x, status).xy;
    outputWords.Store(0, CheckAccessFullyMapped(status) ? asuint(xy.x) : 0);
}

[shader("raygeneration")]
void Wide() {
    vector<uint, 8> x = outputWords.Load<vector<uint, 8> >(32 * DispatchRaysIndex().x);
    outputWords.Store(0, x[0] + x[7]);
}
