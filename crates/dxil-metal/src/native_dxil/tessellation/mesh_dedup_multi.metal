// Multi-patch deduplicated triangle-mesh tessellation emitter for compact
// compat layouts. Resolves the owning patch via `payload_buf.prefix`, stages
// its `PFPattern` once into threadgroup memory, and deduplicates 16.16 `(u, v)`
// domain coordinates before evaluating `pf_domain`.
[[mesh, max_total_threads_per_threadgroup(pfPerGroup)]]
void PF_ENTRY(object_data const PFTessPayload& payload_buf [[payload]],
              uint3 group [[threadgroup_position_in_grid]], uint lane [[thread_index_in_threadgroup]],
              PF_HEAPS, constant uint* root [[buffer(2)]]PF_DRAW,
              metal::mesh<PF_VERTEX, PF_ROUTE, PF_MAX_VERTS, pfPerGroup, topology::PF_TOPOLOGY> output) {
    threadgroup PFPattern pf_pat;
    threadgroup atomic_uint pf_ht[PF_HT_SIZE];
    threadgroup atomic_uint pf_vcount;
    threadgroup uint2 pf_uv[pfPerGroup * 3u];
    threadgroup ushort pf_owner[pfPerGroup * 3u];
    threadgroup uchar pf_vid[pfPerGroup * 3u];
    threadgroup uint2 pf_uniq[PF_MAX_VERTS];

    uint pf_p = 0u;
    while (pf_p + 1u < pfPatches && group.x >= payload_buf.prefix[pf_p + 1u]) {
        ++pf_p;
    }
    object_data const PFTessPatch& payload = payload_buf.patch[pf_p];
    uint first = (group.x - payload_buf.prefix[pf_p]) * pfPerGroup;
    if (lane == 0u) {
        pf_pat = payload.pattern;
        atomic_store_explicit(&pf_vcount, 0u, memory_order_relaxed);
    }
    for (uint s = lane; s < PF_HT_SIZE; s += pfPerGroup) {
        atomic_store_explicit(&pf_ht[s], 0u, memory_order_relaxed);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    uint count = min(pfPerGroup, pf_pat.count - first);
    if (lane == 0u) {
        output.set_primitive_count(count);
    }
    PFPrimitive prim = {};
    bool active = lane < count;
    if (active) {
        prim = pf_primitive(&pf_pat, first + lane, false);
        pf_uv[lane * 3u + 0u] = prim.v[0];
        pf_uv[lane * 3u + 1u] = prim.v[1];
        pf_uv[lane * 3u + 2u] = prim.v[2];
        PF_ROUTE route;
        PF_LEADING
        output.set_primitive(lane, route);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (active) {
        for (uint i = 0u; i < 3u; ++i) {
            uint cid = lane * 3u + i;
            uint2 uv = prim.v[i];
            uint h = (uv.x * 2654435761u ^ uv.y * 2246822519u) & (PF_HT_SIZE - 1u);
            uint owner = cid;
            for (uint probe = 0u; probe < PF_HT_SIZE * 2u; ++probe) {
                uint cur = atomic_load_explicit(&pf_ht[h], memory_order_relaxed);
                if (cur != 0u) {
                    if (all(pf_uv[cur - 1u] == uv)) {
                        owner = cur - 1u;
                        break;
                    }
                } else {
                    uint expected = 0u;
                    if (atomic_compare_exchange_weak_explicit(
                            &pf_ht[h], &expected, cid + 1u,
                            memory_order_relaxed, memory_order_relaxed)) {
                        owner = cid;
                        break;
                    }
                    if (expected == 0u) {
                        continue;
                    }
                    if (all(pf_uv[expected - 1u] == uv)) {
                        owner = expected - 1u;
                        break;
                    }
                }
                h = (h + 1u) & (PF_HT_SIZE - 1u);
            }
            pf_owner[cid] = ushort(owner);
            if (owner == cid) {
                uint vid = atomic_fetch_add_explicit(&pf_vcount, 1u, memory_order_relaxed);
                uint clamped = min(vid, PF_MAX_VERTS - 1u);
                pf_vid[cid] = uchar(clamped);
                pf_uniq[clamped] = uv;
            }
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (active) {
        for (uint i = 0u; i < 3u; ++i) {
            uint cid = lane * 3u + i;
            output.set_index(cid, uint(pf_vid[pf_owner[cid]]));
        }
    }
    uint nv = min(atomic_load_explicit(&pf_vcount, memory_order_relaxed), PF_MAX_VERTS);
    for (uint vi = lane; vi < nv; vi += pfPerGroup) {
        PFRegisters result = pf_domain(root, pf_resources, pf_samplers, payload, pf_uniq[vi]);
        PF_VERTEX v;
        PF_UNPACK
        output.set_vertex(vi, v);
    }
}
