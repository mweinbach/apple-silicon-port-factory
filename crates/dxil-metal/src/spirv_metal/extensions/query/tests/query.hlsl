// Test-only input to DXC's Vulkan producer. Read only fields defined for the
// current type and traversal point. Cold output records retain a host canary.
[[vk::binding(3, 2)]] RaytracingAccelerationStructure scene;
[[vk::binding(4, 2)]] RaytracingAccelerationStructure other;
[[vk::binding(7, 1)]] cbuffer Params {
    float4 originMin;
    float4 directionMax;
    uint flags;
    uint mask;
    uint action;
    uint tag;
    float4 reports;
};
[[vk::binding(2, 1)]] RWStructuredBuffer<uint4> records;
groupshared uint sharedResult[2];

[numthreads(2, 1, 1)]
void main(uint lane : SV_GroupIndex) {
    uint b = lane * 32;
    RayDesc ray;
    ray.Origin = originMin.xyz;
    ray.TMin = originMin.w;
    ray.Direction = directionMax.xyz;
    ray.TMax = directionMax.w;
    RayQuery<RAY_FLAG_NONE> q;
    RayQuery<RAY_FLAG_FORCE_OPAQUE> independent;
    independent.TraceRayInline(other, 0, 1, ray);
    independent.Proceed();
    q.TraceRayInline(scene, flags, mask, ray);
    records[b] = uint4(q.RayFlags(), asuint(q.RayTMin()), q.CommittedStatus(), tag);
    records[b+1] = uint4(asuint(q.WorldRayOrigin()), lane);
    records[b+2] = uint4(asuint(q.WorldRayDirection()), lane);
    uint visits = 0;
    while (q.Proceed()) {
        ++visits;
        uint type = q.CandidateType();
        records[b+3] = uint4(type, q.CandidateInstanceIndex(), q.CandidateInstanceID(),
                            q.CandidateInstanceContributionToHitGroupIndex());
        records[b+4] = uint4(q.CandidateGeometryIndex(), q.CandidatePrimitiveIndex(), q.CommittedStatus(), visits);
        records[b+5] = uint4(asuint(q.CandidateObjectRayOrigin()), 0);
        records[b+6] = uint4(asuint(q.CandidateObjectRayDirection()), 0);
        [unroll] for (uint i = 0; i < 4; ++i) {
            records[b+7+i] = uint4(asuint(q.CandidateObjectToWorld4x3()[i]), 0);
            records[b+11+i] = uint4(asuint(q.CandidateWorldToObject4x3()[i]), 0);
        }
        if (type == CANDIDATE_NON_OPAQUE_TRIANGLE)
            records[b+15] = uint4(q.CandidateTriangleFrontFace(), asuint(q.CandidateTriangleRayT()),
                                 asuint(q.CandidateTriangleBarycentrics()));
        else
            records[b+15] = uint4(!q.CandidateProceduralPrimitiveNonOpaque(), 0, 0, 0);

        if (action == 1) continue;
        if (action == 2) { q.Abort(); continue; }
        if (type == CANDIDATE_NON_OPAQUE_TRIANGLE) {
            q.CommitNonOpaqueTriangleHit();
        } else {
            q.CommitProceduralPrimitiveHit(reports.x);
            if (action == 4) {
                q.CommitProceduralPrimitiveHit(reports.y);
                q.CommitProceduralPrimitiveHit(reports.z);
            }
        }
        if (q.CommittedStatus() != COMMITTED_NOTHING)
            records[b+16] = uint4(q.CommittedStatus(), asuint(q.CommittedRayT()), q.CommittedInstanceID(), type);
        if (action == 3) q.Abort();
    }
    uint status = q.CommittedStatus();
    uint independentStatus = independent.CommittedStatus();
    sharedResult[lane] = tag + status + lane;
    GroupMemoryBarrierWithGroupSync();
    records[b+17] = uint4(visits, status, independentStatus, sharedResult[1-lane]);
    if (status != COMMITTED_NOTHING) {
        records[b+18] = uint4(q.CommittedInstanceIndex(), q.CommittedInstanceID(),
                             q.CommittedInstanceContributionToHitGroupIndex(), asuint(q.CommittedRayT()));
        records[b+19] = uint4(q.CommittedGeometryIndex(), q.CommittedPrimitiveIndex(), 0, 0);
        records[b+20] = uint4(asuint(q.CommittedObjectRayOrigin()), 0);
        records[b+21] = uint4(asuint(q.CommittedObjectRayDirection()), 0);
        [unroll] for (uint j = 0; j < 4; ++j) {
            records[b+22+j] = uint4(asuint(q.CommittedObjectToWorld4x3()[j]), 0);
            records[b+26+j] = uint4(asuint(q.CommittedWorldToObject4x3()[j]), 0);
        }
        if (status == COMMITTED_TRIANGLE_HIT)
            records[b+30] = uint4(q.CommittedTriangleFrontFace(), asuint(q.CommittedTriangleBarycentrics()), 0);
    }
    // Reinitializing a live object loses its previous committed intersection.
    q.TraceRayInline(other, RAY_FLAG_FORCE_OPAQUE, 0, ray);
    uint before = q.CommittedStatus();
    bool candidate = q.Proceed();
    records[b+31] = uint4(before, candidate, q.CommittedStatus(), q.RayFlags());
}

struct Raster {
    float4 position : SV_Position;
    [[vk::location(0)]] float4 color : COLOR0;
};

Raster vertexQuery(uint vertex : SV_VertexID) {
    RayDesc ray;
    ray.Origin = float3(0, 0, 0);
    ray.Direction = float3(0, 0, 1);
    ray.TMin = 0;
    ray.TMax = 10;
    RayQuery<RAY_FLAG_FORCE_OPAQUE> q;
    q.TraceRayInline(scene, 0, 255, ray);
    q.Proceed();
    Raster o;
    o.position = float4(vertex == 1 ? 3 : -1, vertex == 2 ? 3 : -1, 0, 1);
    o.color = float4(q.CommittedStatus(), 0, 0, 1);
    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
        o.color.yz = float2(q.CommittedRayT(), q.CommittedInstanceID());
    return o;
}

// Two distinct instances contain the same box. They both intersect at t=2.
// Record the order selected by traversal so the host can check a tie without
// requiring a particular instance to be visited first. Lanes diverge.
[numthreads(2,1,1)]
void overlapping(uint lane : SV_GroupIndex) {
    RayQuery<RAY_FLAG_NONE> q;
    RayDesc ray;
    ray.Origin = float3(0.25,0.375,0);
    ray.Direction = float3(0,0,1);
    ray.TMin = 0;
    ray.TMax = 20;
    q.TraceRayInline(scene,lane ? RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH : 0,255,ray);
    uint seen = 0, first = ~0u, count = 0, error = 0;
    while (q.Proceed()) {
        if (q.CandidateType() != CANDIDATE_PROCEDURAL_PRIMITIVE) {
            error |= 1;
            continue;
        }
        uint ordinal = q.CandidateInstanceIndex();
        if (q.CommittedStatus() != (count == 0 ? COMMITTED_NOTHING : COMMITTED_PROCEDURAL_PRIMITIVE_HIT))
            error |= 2;
        if (count == 0) first = ordinal;
        ++count;
        seen |= 1u << ordinal;
        q.CommitProceduralPrimitiveHit(2);
        if (q.CommittedStatus() != COMMITTED_PROCEDURAL_PRIMITIVE_HIT)
            error |= 4;
        else if (q.CommittedInstanceIndex() != first || q.CommittedRayT() != 2)
            error |= 8;
    }
    if (q.CommittedStatus() != COMMITTED_PROCEDURAL_PRIMITIVE_HIT)
        error |= 16;
    else if (q.CommittedInstanceIndex() != first || q.CommittedRayT() != 2)
        error |= 32;
    records[lane] = uint4(seen,first,count,error);
}

// Ignoring a candidate must continue even with TerminateOnFirstHit. The
// other lane confirms every candidate and must finish at the nearer hit.
[numthreads(2,1,1)]
void continuedTriangles(uint lane : SV_GroupIndex) {
    RayQuery<RAY_FLAG_NONE> q;
    RayDesc ray;
    ray.Origin = float3(0,0,0);
    ray.Direction = float3(0,0,1);
    ray.TMin = 0;
    ray.TMax = 10;
    q.TraceRayInline(scene,lane ? RAY_FLAG_SKIP_CLOSEST_HIT_SHADER :
                     RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH,255,ray);
    uint first = ~0u, count = 0;
    while (q.Proceed()) {
        if (q.CandidateType() != CANDIDATE_NON_OPAQUE_TRIANGLE) continue;
        if (count == 0) first = q.CandidateInstanceIndex();
        ++count;
        if (lane || count != 1) q.CommitNonOpaqueTriangleHit();
    }
    uint4 result = uint4(first,count,~0u,~0u);
    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
        result.zw = uint2(q.CommittedInstanceIndex(),asuint(q.CommittedRayT()));
    records[lane] = result;
}
