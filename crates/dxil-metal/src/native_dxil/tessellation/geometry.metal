// Linked mesh entry in the GS library. The domain function comes from a
// static link. It returns the same packed rows a standalone GS gets from VS.
extern "C" [[visible]] PFRegisters PF_DOMAIN(constant uint*, constant ulong*, constant ulong*, object_data const PFTessPayload&, uint2);
[[mesh, max_total_threads_per_threadgroup(1)]]
void PF_GEOMETRY(object_data const PFTessPayload& payload [[payload]],
                      uint3 group [[threadgroup_position_in_grid]],
                      PF_HEAPS, constant uint* root [[buffer(2)]]PF_DRAW, PFGeometryMesh output) {
    uint invocation = payload.first + group.x;
    PFPrimitive p = pf_primitive(&payload.pattern, invocation / payload.instances);
    PFRegisters input[3];
    for (uint i = 0; i < min(payload.pattern.topology, 3u); ++i)
        input[i] = PF_DOMAIN(root, pf_resources, pf_samplers, payload, p.v[i]);
    pf_run_geometry(PF_ARGS, &input[0], payload.patchID, invocation % payload.instances, output PF_LIMITS);
}
