// Original scalar payload control. The launcher can also link compatible
// independently compiled closest-hit and miss exports from another library.
// dxc -T lib_6_6 -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo native_distance.dxil native_distance.hlsl
RaytracingAccelerationStructure scene : register(t0);
StructuredBuffer<float2> origins : register(t1);
RWStructuredBuffer<uint> distances : register(u0);

struct DistancePayload { float t; };

[shader("raygeneration")]
void Distance() {
    uint i = DispatchRaysIndex().x;
    RayDesc r;
    r.Origin = float3(origins[i], -1.0);
    r.Direction = float3(0.0, 0.0, 1.0);
    r.TMin = 0.125;
    r.TMax = 16.0;
    DistancePayload p;
    p.t = -17.0;
    TraceRay(scene, RAY_FLAG_FORCE_OPAQUE, 255, 0, 0, 0, r, p);
    distances[i] = asuint(p.t);
}

[shader("closesthit")]
void DistanceHit(inout DistancePayload p, in BuiltInTriangleIntersectionAttributes a) {
    // Independently repeat the ray inline inside a closest-hit invocation.
    // A discrepancy also fails the CPU distance comparison.
    RayDesc r;
    r.Origin = WorldRayOrigin();
    r.Direction = WorldRayDirection();
    r.TMin = RayTMin();
    r.TMax = 16.0;
    RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> q;
    q.TraceRayInline(scene, 0, 255, r);
    while (q.Proceed()) {}
    float check = q.CommittedStatus() == COMMITTED_TRIANGLE_HIT ? q.CommittedRayT() : -17.0;
    p.t = check == RayTCurrent() ? RayTCurrent() : -33.0;
}

[shader("miss")]
void DistanceMiss(inout DistancePayload p) {}

// Legal DXIL control that requires a callable nesting bound independent of
// TraceRay depth. Reject this export when it is selected for the pipeline.
[shader("callable")]
void Nested(inout DistancePayload p) {
    CallShader(0, p);
}
