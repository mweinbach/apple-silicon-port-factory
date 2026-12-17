[[mesh, max_total_threads_per_threadgroup(pfPerGroup)]]
void PF_ENTRY(object_data const PFTessPayload& payload [[payload]],
              uint3 group [[threadgroup_position_in_grid]], uint lane [[thread_index_in_threadgroup]],
              PF_HEAPS, constant uint* root [[buffer(2)]]PF_DRAW,
              metal::mesh<PF_VERTEX, PF_ROUTE, pfPerGroup * PF_WIDTH, pfPerGroup, topology::PF_TOPOLOGY> output) {
    uint first = group.x * pfPerGroup;
    uint count = min(pfPerGroup, payload.pattern.count - first);
    if (lane == 0) output.set_primitive_count(count);
    if (lane >= count) return;
    PFPrimitive p = pf_primitive(&payload.pattern, first + lane, PF_WIDTH == 1u);
    for (uint i = 0; i < PF_WIDTH; ++i) {
        PFRegisters result = pf_domain(root, pf_resources, pf_samplers, payload, p.v[i]);
        PF_VERTEX v;
        PF_UNPACK
        uint index = lane * PF_WIDTH + i;
        output.set_vertex(index, v);
        output.set_index(index, index);
    }
}
