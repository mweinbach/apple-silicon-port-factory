// A fullscreen triangle. The red channel checks an automatic vertex hit via
// a root SRV. Green and blue check pixel traversal via a descriptor table.
#define RS "SRV(t0, visibility=SHADER_VISIBILITY_VERTEX), DescriptorTable(SRV(t1), visibility=SHADER_VISIBILITY_PIXEL)"
RaytracingAccelerationStructure VertexScene : register(t0);
RaytracingAccelerationStructure PixelScene : register(t1);

struct Vertex {
    float4 position : SV_Position;
    float hit : TEXCOORD0;
};

RayDesc ray(float2 xy) {
    RayDesc r;
    r.Origin = float3(xy, -1);
    r.Direction = float3(0, 0, 1);
    r.TMin = 0;
    r.TMax = 4;
    return r;
}

[RootSignature(RS)]
Vertex vs(uint id : SV_VertexID) {
    Vertex v;
    v.position = float4(id == 1 ? 3 : -1, id == 2 ? 3 : -1, 0, 1);
    RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> q;
    q.TraceRayInline(VertexScene, 0, 1, ray(float2(0.25, 0.125)));
    q.Proceed();
    v.hit = 0;
    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
        v.hit = q.CommittedInstanceContributionToHitGroupIndex() == 7 ? 1 : 0;
    return v;
}

[RootSignature(RS)]
float4 ps(Vertex v) : SV_Target0 {
    // Offset away from the diagonal edge of the unit right triangle.
    float2 xy = v.position.xy * 0.25 + float2(0, 0.0625);
    RayQuery<RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> q;
    q.TraceRayInline(PixelScene, 0, 1, ray(xy));
    while (q.Proceed())
        q.CommitNonOpaqueTriangleHit();
    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
        return float4(v.hit, 1, q.CommittedInstanceID() == 19 ? 1 : 0, 1);
    return float4(v.hit, 0, 0, 1);
}
