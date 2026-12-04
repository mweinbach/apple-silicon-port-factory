// Original DXR 1.1 conformance input. Each invocation owns 32 uint4 records.
// gpu_rayquery/state.rs checks the defined results and untouched records.
#define RS "DescriptorTable(SRV(t3, space=2, offset=2)), SRV(t4, space=2), SRV(t5), UAV(u0), RootConstants(num32BitConstants=1, b0)"
RaytracingAccelerationStructure TableScene : register(t3, space2);
RaytracingAccelerationStructure RootScene : register(t4, space2);

struct Input {
    float3 origin;
    float tMin;
    float3 direction;
    float tMax;
    uint flags, mask, action;
};
StructuredBuffer<Input> Rays : register(t5);
RWStructuredBuffer<uint4> Out : register(u0);
cbuffer Params : register(b0) { uint count; }

[RootSignature(RS)]
[numthreads(8, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= count) return;
    uint b = tid.x * 32;
    Input r = Rays[tid.x];
    RayDesc ray;
    ray.Origin = r.origin;
    ray.Direction = r.direction;
    ray.TMin = r.tMin;
    ray.TMax = r.tMax;

    // A dead Proceed result still advances this independent query.
    RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> other;
    other.TraceRayInline(RootScene, 0, 0x80, ray);
    other.Proceed();

    RayQuery<RAY_FLAG_SKIP_CLOSEST_HIT_SHADER> q;
    q.TraceRayInline(TableScene, r.flags, r.mask, ray);
    Out[b] = uint4(q.RayFlags(), q.CommittedStatus(), asuint(q.RayTMin()), asuint(q.CommittedRayT()));
    Out[b+1] = uint4(asuint(q.WorldRayOrigin()), 0);
    Out[b+2] = uint4(asuint(q.WorldRayDirection()), 0);

    uint visits = 0;
    if (r.action == 4) q.Abort();
    while (q.Proceed()) {
        visits++;
        Out[b+3] = uint4(q.CandidateType(), q.CandidateInstanceIndex(), q.CandidateInstanceID(),
                         q.CandidateInstanceContributionToHitGroupIndex());
        Out[b+4] = uint4(q.CandidateGeometryIndex(), q.CandidatePrimitiveIndex(),
                         q.CommittedStatus(), asuint(q.CommittedRayT()));
        if (q.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE)
            Out[b+5] = uint4(q.CandidateTriangleFrontFace(), asuint(q.CandidateTriangleRayT()),
                             asuint(q.CandidateTriangleBarycentrics()));
        else
            Out[b+5] = uint4(q.CandidateProceduralPrimitiveNonOpaque(), 0, 0, 0);
        Out[b+6] = uint4(asuint(q.CandidateObjectRayOrigin()), 0);
        Out[b+7] = uint4(asuint(q.CandidateObjectRayDirection()), 0);
        [unroll] for (uint i = 0; i < 3; ++i) {
            Out[b+8+i] = asuint(q.CandidateObjectToWorld3x4()[i]);
            Out[b+11+i] = asuint(q.CandidateWorldToObject3x4()[i]);
        }

        if (r.action == 1 || (r.action == 5 && q.CandidateInstanceIndex() == 0)) continue;
        if (r.action == 2) { q.Abort(); continue; }
        if (q.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE) {
            q.CommitNonOpaqueTriangleHit();
            q.CommitNonOpaqueTriangleHit(); // idempotent for this candidate
        } else if (r.action == 6) {
            q.CommitProceduralPrimitiveHit(r.tMin);
        } else if (r.action == 7) {
            q.CommitProceduralPrimitiveHit(r.tMax);
        } else {
            // The two procedural intersections are inside the test box.
            q.CommitProceduralPrimitiveHit(2.75);
            q.CommitProceduralPrimitiveHit(2.25);
        }
        Out[b+14] = uint4(q.CommittedStatus(), asuint(q.CommittedRayT()), q.CommittedInstanceID(), 0);
        if (r.action == 3) q.Abort();
    }
    bool again = q.Proceed();
    Out[b+15] = uint4(visits, again, q.CommittedStatus(), asuint(q.CommittedRayT()));
    if (q.CommittedStatus() != COMMITTED_NOTHING) {
        Out[b+16] = uint4(q.CommittedInstanceIndex(), q.CommittedInstanceID(),
                          q.CommittedInstanceContributionToHitGroupIndex(), q.CommittedGeometryIndex());
        Out[b+17] = uint4(q.CommittedPrimitiveIndex(), 0, 0, 0);
        if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
            Out[b+18] = uint4(q.CommittedTriangleFrontFace(), asuint(q.CommittedTriangleBarycentrics()), 0);
        Out[b+19] = uint4(asuint(q.CommittedObjectRayOrigin()), 0);
        Out[b+20] = uint4(asuint(q.CommittedObjectRayDirection()), 0);
        [unroll] for (uint j = 0; j < 3; ++j) {
            Out[b+21+j] = asuint(q.CommittedObjectToWorld3x4()[j]);
            Out[b+24+j] = asuint(q.CommittedWorldToObject3x4()[j]);
        }
    }

    uint status = other.CommittedStatus();
    uint distance = asuint(other.CommittedRayT());
    bool againOther = other.Proceed();
    Out[b+27] = uint4(status, distance, other.RayFlags(), againOther);

    // Reusing a query must reset the world ray, flags, committed hit and scene.
    ray.TMin = 0.125;
    ray.TMax = 7;
    q.TraceRayInline(RootScene, RAY_FLAG_FORCE_OPAQUE, 4, ray);
    Out[b+28] = uint4(q.RayFlags(), q.CommittedStatus(), asuint(q.CommittedRayT()), asuint(q.RayTMin()));
    bool candidate = q.Proceed();
    Out[b+29] = uint4(candidate, q.CommittedStatus(), asuint(q.CommittedRayT()), 0);
    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
        Out[b+30] = uint4(q.CommittedInstanceIndex(), q.CommittedInstanceID(),
                          q.CommittedInstanceContributionToHitGroupIndex(), 0);
}
