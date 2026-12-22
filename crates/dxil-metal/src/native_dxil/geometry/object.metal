// Slot 5 uses RuntimeDrawInfo offsets for topology, width, GS count and index
// address. Native draws also need the index view length and restart state.
struct PFDrawInfo {
    ushort indexType;
    uchar topology, vertices;
    uint indexBytes;
    ushort meshStride, gsInstances, layers, viewports;
    const device uchar* indices;
    device uint4* tiles;
    uint cut, prepare;
};
static_assert(sizeof(PFDrawInfo) == 40, "draw info ABI");

inline uint pf_index(constant PFDrawInfo& info, ulong index) {
    uint shift = info.indexType == 1 ? 1u : 2u;
    // Indirect arguments are GPU data. Never wrap StartIndexLocation or
    // dereference outside the bound index view.
    if (index >= (info.indexBytes >> shift)) return 0u;
    const device uchar* p = info.indices + (index << shift);
    uint bytes = 1u << shift;
    if ((ulong(p) & (bytes - 1u)) == 0ul) {
        return shift == 1u ? uint(*reinterpret_cast<const device ushort*>(p))
                           : *reinterpret_cast<const device uint*>(p);
    }
    uint result = 0u;
    for (uint j = 0; j < bytes; ++j)
        result |= uint(p[j]) << (8u * j);
    return result;
}

inline uint pf_count(uint length, uint width, uint step) {
    return length < width ? 0u : (length - width) / step + 1u;
}

inline uint pf_in_bounds(constant PFDrawInfo& info, uint count, uint first) {
    uint n = info.indexBytes / (info.indexType == 1 ? 2u : 4u);
    return min(count, n - min(n, first));
}

// The prefix records the first index after the last cut and the number of
// primitives in all *finished* runs. Walking a cut adds that run exactly once,
// including the case where the run started in an earlier tile.
inline void pf_cuts(thread uint2& prefix, uint base, uint mask, uint width, uint step) {
    while (mask) {
        uint cut = base + ctz(mask);
        prefix.y += pf_count(cut - prefix.x, width, step);
        prefix.x = cut + 1u;
        mask &= mask - 1u;
    }
}

// One object group scans the index view once for all instances. Each 64-index
// tile needs only the incoming prefix and two cut masks. This bounds indirect
// scratch by the view size even though the CPU cannot see the draw arguments.
inline void pf_assemble(constant PFDrawInfo& info, uint count, uint first, uint step,
                        uint lane, threadgroup uint* bits) {
    uint n = pf_in_bounds(info, count, first);
    uint2 prefix = 0u;
    // Ping-pong two 2-word slots inside `bits` (sized for 64 lanes) with `simd_ballot`
    // so each 64-index tile needs 1 barrier instead of a 7-barrier tree reduction.
    for (uint base = 0u; base < n; base += 64u) {
        bool cut = base + lane < n && pf_index(info, ulong(first) + base + lane) == info.cut;
        uint mask = uint(simd_vote::vote_t(simd_ballot(cut)));
        uint slot = ((base >> 6u) & 1u) << 1u;
        if ((lane & 31u) == 0u) bits[slot + (lane >> 5u)] = mask;
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (lane == 0u) {
            uint lo = bits[slot];
            uint hi = bits[slot + 1u];
            info.tiles[base >> 6u] = uint4(prefix, lo, hi);
            pf_cuts(prefix, base, lo, info.vertices, step);
            pf_cuts(prefix, base + 32u, hi, info.vertices, step);
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    // Out-of-view indices read as zero and cannot introduce a cut.
    if (lane == 0u) info.tiles[(n + 63u) >> 6u] = uint4(prefix, 0u, 0u);
}

// With restart, each group names a potential last index. Suppress incomplete
// primitives and derive the dense ID and local strip parity from the prefix.
inline bool pf_restart(constant PFDrawInfo& info, uint count, uint first, uint step,
                       uint index, thread uint& start, thread uint& localID, thread uint& id) {
    if (index >= count) return false;
    uint n = pf_in_bounds(info, count, first);
    uint tile = min(index / 64u, (n + 63u) / 64u);
    uint4 t = info.tiles[tile];
    uint2 prefix = t.xy;
    uint lane = index & 63u;
    uint through = 0xffffffffu >> (31u - (lane & 31u));
    uint width = info.vertices;
    pf_cuts(prefix, tile * 64u, lane < 32u ? t.z & through : t.z, width, step);
    if (lane >= 32u)
        pf_cuts(prefix, tile * 64u + 32u, t.w & through, width, step);
    uint length = index + 1u - prefix.x;
    if (length < width || (length - width) % step != 0u) return false;
    start = index + 1u - width;
    localID = (length - width) / step;
    id = prefix.y + localID;
    return true;
}

// D3D11 functional specification 13.10. The leading vertex always comes
// first. A following triangle supplies the opposite vertex across the shared
// edge. A single dangling index before a cut or the draw end supplies nothing.
inline uint pf_adjacent(uint start, uint localID, bool next, uint lane) {
    bool odd = (localID & 1u) != 0u;
    uint previous = localID == 0u ? start + 1u : start - 2u;
    switch (lane) {
        case 0: return start;
        case 1: return odd ? start + 3u : previous;
        case 2: return start + (odd ? 4u : 2u);
        case 3: return start + (next ? 6u : 5u);
        case 4: return start + (odd ? 2u : 4u);
        default: return odd ? previous : start + 3u;
    }
}

[[object, max_total_threads_per_threadgroup(64), host_name("PF_OBJECT_ENTRY")]]
void pf_object_main(object_data PFGeometryPayload& payload [[payload]],
                    mesh_grid_properties grid, uint3 group [[threadgroup_position_in_grid]],
                    uint laneID [[thread_index_in_threadgroup]],
                    constant uint* root [[buffer(2)]]PF_ENTRY_HEAPS, constant uint* draw [[buffer(4)]],
                    constant PFDrawInfo& info [[buffer(5)]], constant PFVertexInputs& ia [[buffer(6)]]) {
    threadgroup uint bits[64];
    bool adjacentStrip = info.topology == 8;
    bool strip = info.topology == 2 || info.topology == 4 || info.topology == 7;
    uint step = adjacentStrip ? 2u : strip ? 1u : uint(info.vertices);
    if (info.prepare) {
        if (draw[1]) pf_assemble(info, draw[0], draw[2], step, laneID, bits);
        if (laneID == 0u) grid.set_threadgroups_per_grid(uint3(0));
        return;
    }
    // One thread per candidate primitive per draw instance. The indirect grid
    // rounds up and can include trailing vertices of an incomplete primitive.
    bool indexed = info.indexType != 0;
    uint baseVertex = indexed ? draw[3] : draw[2];
    uint firstInstance = indexed ? draw[4] : draw[3];
    uint primitiveID = group.x;
    uint start = group.x * step;
    uint localID = group.x;
    bool complete = info.tiles != nullptr
        ? pf_restart(info, draw[0], draw[2], step, group.x, start, localID, primitiveID)
        : group.x < pf_count(draw[0], info.vertices, step);
    if (!complete) {
        grid.set_threadgroups_per_grid(uint3(0));
        return;
    }
    bool next = adjacentStrip && draw[0] - start >= 8u;
    if (next && info.cut != 0u) {
        ulong ahead = ulong(draw[2]) + start + 6u;
        next = pf_index(info, ahead) != info.cut && pf_index(info, ahead + 1u) != info.cut;
    }
    for (uint i = 0; i < info.vertices; ++i) {
        // Preserve the leading vertex when reversing odd triangle winding.
        uint lane = info.topology == 4 && (localID & 1u) && i != 0u ? 3u - i : i;
        uint id = adjacentStrip ? pf_adjacent(start, localID, next, lane) : start + lane;
        if (indexed) id = pf_index(info, ulong(draw[2]) + id);
        PFRegisters v = pf_run_vertex(root PF_PASS_HEAPS, ia, id, group.y, baseVertex, firstInstance);
        for (uint r = 0; r < 32; ++r) payload.vertices[i].row[r] = v.row[r];
    }
    payload.primitiveID = primitiveID;
    grid.set_threadgroups_per_grid(uint3(info.gsInstances, 1, 1));
}
