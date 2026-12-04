// Both entry points trace a different descriptor per lane. The table starts
// before the array's first register and includes a leading descriptor offset.
RaytracingAccelerationStructure Scenes[3] : register(t3, space2);
RWStructuredBuffer<uint4> Result : register(u0);

void trace(RaytracingAccelerationStructure scene, uint id) {
    RayDesc ray;
    ray.Origin = float3(0.25, 0.25, -1);
    ray.Direction = float3(0, 0, 1);
    ray.TMin = 0;
    ray.TMax = 8;
    RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> q;
    q.TraceRayInline(scene, 0, 1, ray);
    q.Proceed();
    uint4 record = uint4(q.CommittedStatus(), 0, 0, asuint(q.CommittedRayT()));
    if (record.x == COMMITTED_TRIANGLE_HIT) {
        record.y = q.CommittedInstanceID();
        record.z = q.CommittedInstanceContributionToHitGroupIndex();
    }
    Result[id] = record;
}

[RootSignature("UAV(u0), DescriptorTable(SRV(t2, numDescriptors=4, space=2, offset=1))")]
[numthreads(8,1,1)]
void table_main(uint id : SV_DispatchThreadID) {
    trace(Scenes[NonUniformResourceIndex(id % 3)], id);
}

[RootSignature("RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), UAV(u0)")]
[numthreads(8,1,1)]
void heap_main(uint id : SV_DispatchThreadID) {
    RaytracingAccelerationStructure scene =
        ResourceDescriptorHeap[NonUniformResourceIndex(5 + id % 3)];
    trace(scene, id);
}
