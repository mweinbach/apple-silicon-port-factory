// Separate mesh entry in the GS library. The domain function comes from a
// static link. It returns the same packed rows a standalone GS gets from VS.
extern "C" [[visible]] PFRegisters pf_tess_domain(constant uint*, object_data const PFTessPayload&, uint2);
[[mesh, max_total_threads_per_threadgroup(1)]]
void pf_tess_geometry(object_data const PFTessPayload& payload [[payload]],
                      uint3 group [[threadgroup_position_in_grid]],
                      constant uint* root [[buffer(2)]], PFGeometryMesh output) {
    uint invocation = payload.first + group.x;
    PFPrimitive p = pf_primitive(&payload.pattern, invocation / payload.instances);
    PFRegisters input[3];
    for (uint i = 0; i < min(payload.pattern.topology, 3u); ++i)
        input[i] = pf_tess_domain(root, payload, p.v[i]);
    pf_run_geometry(root, &input[0], payload.patchID, invocation % payload.instances, output);
}
