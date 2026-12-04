// RuntimeDrawInfo and RuntimeDrawParams use the same binding points as the
// reference path. The native encoder dispatches one group per complete input
// primitive per draw instance. Its gsInstances comes from GS reflection.
struct PFDrawInfo {
    ushort indexType;
    uchar topology, vertices;
    ushort maxPrimitives, objectStride, meshStride, gsInstances, patches, controlPoints;
    const device uchar* indices;
};
static_assert(sizeof(PFDrawInfo) == 24, "draw info ABI");

inline uint pf_index(const device uchar* p, uint index, ushort type) {
    uint bytes = type == 1 ? 2u : 4u;
    uint result = 0u;
    for (uint j = 0; j < bytes; ++j)
        result |= uint(p[index * bytes + j]) << (8u * j);
    return result;
}

[[object, max_total_threads_per_threadgroup(1), host_name("PF_OBJECT_ENTRY")]]
void pf_object_main(object_data PFGeometryPayload& payload [[payload]],
                    mesh_grid_properties grid, uint3 group [[threadgroup_position_in_grid]],
                    constant uint* root [[buffer(2)]], constant uint* draw [[buffer(4)]],
                    constant PFDrawInfo& info [[buffer(5)]], constant PFVertexInputs& ia [[buffer(6)]]) {
    bool indexed = info.indexType != 0;
    uint baseVertex = indexed ? draw[3] : draw[2];
    uint firstInstance = indexed ? draw[4] : draw[3];
    bool strip = info.topology == 2 || info.topology == 4 || info.topology == 7;
    uint start = strip ? group.x : group.x * uint(info.vertices);
    for (uint i = 0; i < info.vertices; ++i) {
        // Preserve the leading vertex when reversing odd triangle winding.
        uint lane = info.topology == 4 && (group.x & 1u) && i != 0u ? 3u - i : i;
        uint id = start + lane;
        if (indexed) id = pf_index(info.indices, draw[2] + id, info.indexType);
        PFRegisters v = pf_run_vertex(root, ia, id, group.y, baseVertex, firstInstance);
        for (uint r = 0; r < 32; ++r) payload.vertices[i].row[r] = v.row[r];
    }
    payload.primitiveID = group.x;
    grid.set_threadgroups_per_grid(uint3(info.gsInstances, 1, 1));
}
