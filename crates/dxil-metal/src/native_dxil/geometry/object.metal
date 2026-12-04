// The first 24 bytes follow RuntimeDrawInfo. Native draws append the optional
// restart map, selected cut value and a flag for the assembly pass.
struct PFDrawInfo {
    ushort indexType;
    uchar topology, vertices;
    ushort maxPrimitives, objectStride, meshStride, gsInstances, patches, controlPoints;
    const device uchar* indices;
    device uint2* assembled;
    uint cut, prepare;
};
static_assert(sizeof(PFDrawInfo) == 40, "draw info ABI");

inline uint pf_index(const device uchar* p, uint index, ushort type) {
    uint bytes = type == 1 ? 2u : 4u;
    uint result = 0u;
    for (uint j = 0; j < bytes; ++j)
        result |= uint(p[index * bytes + j]) << (8u * j);
    return result;
}

// One object group scans the GPU index buffer once for all instances. Prefix
// maxima locate the latest restart. Prefix sums number the complete primitives
// densely in draw order. No CPU read or assumption about SIMD width is needed.
inline uint pf_scan(threadgroup uint* tile, uint lane, uint value, bool maximum) {
    threadgroup_barrier(mem_flags::mem_threadgroup);
    tile[lane] = value;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint delta = 1u; delta < 64u; delta *= 2u) {
        uint prev = lane >= delta ? tile[lane - delta] : 0u;
        threadgroup_barrier(mem_flags::mem_threadgroup);
        value = maximum ? max(value, prev) : value + prev;
        tile[lane] = value;
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
    return value;
}

inline void pf_assemble(constant PFDrawInfo& info, uint count, uint firstIndex,
                        bool strip, uint lane, threadgroup uint* tile) {
    uint width = info.vertices;
    uint previousCut = 0u, primitives = 0u;
    for (uint base = 0u; base < count; base += 64u) {
        uint end = base + lane + 1u;
        bool cut = end <= count && pf_index(info.indices, firstIndex + end - 1u, info.indexType) == info.cut;
        uint last = pf_scan(tile, lane, cut ? end : previousCut, true);
        previousCut = tile[63];
        uint length = end - last;
        bool complete = end <= count && length >= width && (strip || length % width == 0u);
        uint rank = pf_scan(tile, lane, uint(complete), false);
        if (complete)
            info.assembled[primitives + rank - 1u] = uint2(end - width, (length - width) & 1u);
        primitives += tile[63];
    }
    uint capacity = strip ? count - width + 1u : count / width;
    for (uint i = primitives + lane; i < capacity; i += 64u)
        info.assembled[i] = uint2(0xffffffffu, 0u);
}

[[object, max_total_threads_per_threadgroup(64), host_name("PF_OBJECT_ENTRY")]]
void pf_object_main(object_data PFGeometryPayload& payload [[payload]],
                    mesh_grid_properties grid, uint3 group [[threadgroup_position_in_grid]],
                    uint laneID [[thread_index_in_threadgroup]],
                    constant uint* root [[buffer(2)]], constant uint* draw [[buffer(4)]],
                    constant PFDrawInfo& info [[buffer(5)]], constant PFVertexInputs& ia [[buffer(6)]]) {
    threadgroup uint tile[64];
    bool strip = info.topology == 2 || info.topology == 4 || info.topology == 7;
    if (info.prepare) {
        pf_assemble(info, draw[0], draw[2], strip, laneID, tile);
        if (laneID == 0u) grid.set_threadgroups_per_grid(uint3(0));
        return;
    }
    // One thread per complete input primitive per draw instance. The number
    // of mesh groups comes from the GS declaration, independent of draw count.
    bool indexed = info.indexType != 0;
    uint baseVertex = indexed ? draw[3] : draw[2];
    uint firstInstance = indexed ? draw[4] : draw[3];
    uint start = strip ? group.x : group.x * uint(info.vertices);
    uint parity = group.x & 1u;
    if (info.assembled != nullptr) {
        uint2 entry = info.assembled[group.x];
        if (entry.x == 0xffffffffu) {
            grid.set_threadgroups_per_grid(uint3(0));
            return;
        }
        start = entry.x;
        parity = entry.y;
    }
    for (uint i = 0; i < info.vertices; ++i) {
        // Preserve the leading vertex when reversing odd triangle winding.
        uint lane = info.topology == 4 && parity && i != 0u ? 3u - i : i;
        uint id = start + lane;
        if (indexed) id = pf_index(info.indices, draw[2] + id, info.indexType);
        PFRegisters v = pf_run_vertex(root, ia, id, group.y, baseVertex, firstInstance);
        for (uint r = 0; r < 32; ++r) payload.vertices[i].row[r] = v.row[r];
    }
    payload.primitiveID = group.x;
    grid.set_threadgroups_per_grid(uint3(info.gsInstances, 1, 1));
}
