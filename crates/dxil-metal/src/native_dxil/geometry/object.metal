// Slot 5 uses RuntimeDrawInfo offsets for topology, width, GS count and index
// address. Native draws also need the index view length and restart state.
struct PFDrawInfo {
    ushort indexType;
    uchar topology, vertices;
    uint indexBytes;
    ushort meshStride, gsInstances, patches, controlPoints;
    const device uchar* indices;
    device uint4* tiles;
    uint cut, prepare;
};
static_assert(sizeof(PFDrawInfo) == 40, "draw info ABI");

inline uint pf_index(constant PFDrawInfo& info, ulong index) {
    uint bytes = info.indexType == 1 ? 2u : 4u;
    // Indirect arguments are GPU data. Never wrap StartIndexLocation or
    // dereference outside the bound index view.
    if (index >= info.indexBytes / bytes) return 0u;
    uint result = 0u;
    for (uint j = 0; j < bytes; ++j)
        result |= uint(info.indices[index * bytes + j]) << (8u * j);
    return result;
}

inline uint pf_count(uint length, uint width, bool strip) {
    return strip ? (length < width ? 0u : length - width + 1u) : length / width;
}

inline uint pf_in_bounds(constant PFDrawInfo& info, uint count, uint first) {
    uint n = info.indexBytes / (info.indexType == 1 ? 2u : 4u);
    return min(count, n - min(n, first));
}

// The prefix records the first index after the last cut and the number of
// primitives in all *finished* runs. Walking a cut adds that run exactly once,
// including the case where the run started in an earlier tile.
inline void pf_cuts(thread uint2& prefix, uint base, uint mask, uint width, bool strip) {
    while (mask) {
        uint cut = base + ctz(mask);
        prefix.y += pf_count(cut - prefix.x, width, strip);
        prefix.x = cut + 1u;
        mask &= mask - 1u;
    }
}

// One object group scans the index view once for all instances. Each 64-index
// tile needs only the incoming prefix and two cut masks. This bounds indirect
// scratch by the view size even though the CPU cannot see the draw arguments.
inline void pf_assemble(constant PFDrawInfo& info, uint count, uint first, bool strip,
                        uint lane, threadgroup uint* bits) {
    uint n = pf_in_bounds(info, count, first);
    uint2 prefix = 0u;
    for (uint base = 0u; base < n; base += 64u) {
        bool cut = base + lane < n && pf_index(info, ulong(first) + base + lane) == info.cut;
        bits[lane] = uint(cut) << (lane & 31u);
        for (uint delta = 16u; delta; delta >>= 1u) {
            threadgroup_barrier(mem_flags::mem_threadgroup);
            if ((lane & 31u) < delta) bits[lane] |= bits[lane + delta];
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (lane == 0u) {
            info.tiles[base / 64u] = uint4(prefix, bits[0], bits[32]);
            pf_cuts(prefix, base, bits[0], info.vertices, strip);
            pf_cuts(prefix, base + 32u, bits[32], info.vertices, strip);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
    // Out-of-view indices read as zero and cannot introduce a cut.
    if (lane == 0u) info.tiles[(n + 63u) / 64u] = uint4(prefix, 0u, 0u);
}

// With restart, each group names a potential last index. Suppress incomplete
// primitives and derive the dense ID and local strip parity from the prefix.
inline bool pf_restart(constant PFDrawInfo& info, uint count, uint first, bool strip,
                       uint index, thread uint& start, thread uint& parity, thread uint& id) {
    if (index >= count) return false;
    uint n = pf_in_bounds(info, count, first);
    uint tile = min(index / 64u, (n + 63u) / 64u);
    uint4 t = info.tiles[tile];
    uint2 prefix = t.xy;
    uint lane = index & 63u;
    uint through = 0xffffffffu >> (31u - (lane & 31u));
    uint width = info.vertices;
    pf_cuts(prefix, tile * 64u, lane < 32u ? t.z & through : t.z, width, strip);
    if (lane >= 32u)
        pf_cuts(prefix, tile * 64u + 32u, t.w & through, width, strip);
    uint length = index + 1u - prefix.x;
    if (length < width || (!strip && length % width)) return false;
    start = index + 1u - width;
    parity = (length - width) & 1u;
    id = prefix.y + pf_count(length, width, strip) - 1u;
    return true;
}

[[object, max_total_threads_per_threadgroup(64), host_name("PF_OBJECT_ENTRY")]]
void pf_object_main(object_data PFGeometryPayload& payload [[payload]],
                    mesh_grid_properties grid, uint3 group [[threadgroup_position_in_grid]],
                    uint laneID [[thread_index_in_threadgroup]],
                    constant uint* root [[buffer(2)]], constant uint* draw [[buffer(4)]],
                    constant PFDrawInfo& info [[buffer(5)]], constant PFVertexInputs& ia [[buffer(6)]]) {
    threadgroup uint bits[64];
    bool strip = info.topology == 2 || info.topology == 4 || info.topology == 7;
    if (info.prepare) {
        if (draw[1]) pf_assemble(info, draw[0], draw[2], strip, laneID, bits);
        if (laneID == 0u) grid.set_threadgroups_per_grid(uint3(0));
        return;
    }
    // One thread per candidate primitive per draw instance. The indirect grid
    // rounds up and can include trailing vertices of an incomplete primitive.
    bool indexed = info.indexType != 0;
    uint baseVertex = indexed ? draw[3] : draw[2];
    uint firstInstance = indexed ? draw[4] : draw[3];
    uint primitiveID = group.x;
    uint start = strip ? group.x : group.x * uint(info.vertices);
    uint parity = group.x & 1u;
    bool complete = info.tiles != nullptr
        ? pf_restart(info, draw[0], draw[2], strip, group.x, start, parity, primitiveID)
        : group.x < pf_count(draw[0], info.vertices, strip);
    if (!complete) {
        grid.set_threadgroups_per_grid(uint3(0));
        return;
    }
    for (uint i = 0; i < info.vertices; ++i) {
        // Preserve the leading vertex when reversing odd triangle winding.
        uint lane = info.topology == 4 && parity && i != 0u ? 3u - i : i;
        uint id = start + lane;
        if (indexed) id = pf_index(info, ulong(draw[2]) + id);
        PFRegisters v = pf_run_vertex(root, ia, id, group.y, baseVertex, firstInstance);
        for (uint r = 0; r < 32; ++r) payload.vertices[i].row[r] = v.row[r];
    }
    payload.primitiveID = primitiveID;
    grid.set_threadgroups_per_grid(uint3(info.gsInstances, 1, 1));
}
