// Deduplicated triangle-mesh tessellation emitter for compact compat layouts.
// Consecutive primitives emitted by `pf_triangles` walk contiguous strip rings
// (at most `pfPerGroup + 3` unique 16.16 `(u, v)` coordinates per group), so
// resolving unique coordinates in threadgroup memory cuts `pf_domain` calls
// nearly 3x while preserving exact D3D11.3 winding, provoking-vertex order,
// and bit-identical domain-shader outputs (domain bodies have no side effects).
[[mesh, max_total_threads_per_threadgroup(pfPerGroup)]]
void PF_ENTRY(object_data const PFTessPayload& payload [[payload]],
              uint3 group [[threadgroup_position_in_grid]], uint lane [[thread_index_in_threadgroup]],
              PF_HEAPS, constant uint* root [[buffer(2)]]PF_DRAW,
              metal::mesh<PF_VERTEX, PF_ROUTE, PF_MAX_VERTS, pfPerGroup, topology::PF_TOPOLOGY> output) {
    threadgroup atomic_uint pf_ht[PF_HT_SIZE];
    threadgroup atomic_uint pf_vcount;
    threadgroup uint2 pf_uv[pfPerGroup * 3u];
    threadgroup ushort pf_owner[pfPerGroup * 3u];
    threadgroup uchar pf_vid[pfPerGroup * 3u];
    threadgroup uint2 pf_uniq[PF_MAX_VERTS];

    uint first = group.x * pfPerGroup;
    uint count = min(pfPerGroup, payload.pattern.count - first);
    if (lane == 0u) {
        output.set_primitive_count(count);
        atomic_store_explicit(&pf_vcount, 0u, memory_order_relaxed);
    }
    for (uint s = lane; s < PF_HT_SIZE; s += pfPerGroup) {
        atomic_store_explicit(&pf_ht[s], 0u, memory_order_relaxed);
    }
    PFPrimitive p = {};
    bool active = lane < count;
    if (active) {
        p = pf_primitive(&payload.pattern, first + lane, false);
        pf_uv[lane * 3u + 0u] = p.v[0];
        pf_uv[lane * 3u + 1u] = p.v[1];
        pf_uv[lane * 3u + 2u] = p.v[2];
        PF_ROUTE route;
        PF_LEADING
        output.set_primitive(lane, route);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (active) {
        for (uint i = 0u; i < 3u; ++i) {
            uint cid = lane * 3u + i;
            uint2 uv = p.v[i];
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
