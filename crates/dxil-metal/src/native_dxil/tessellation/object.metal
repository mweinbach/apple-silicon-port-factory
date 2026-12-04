// Each object has exactly one input patch. With GS, adjacent object groups
// process consecutive ranges of up to 1024 (primitive, GS instance) pairs.
// RuntimeDrawInfo.gsInstances is zero for the direct domain-to-raster path.
struct PFTessDrawInfo { PFDrawInfo draw; uint indexBytes; ushort layers, viewports; };
static_assert(sizeof(PFTessDrawInfo) == 32, "tessellation draw ABI");
extern "C" [[visible]] PFRegisters PF_VERTEX_ENTRY(constant uint*, constant ulong*, constant ulong*,
                                                  constant PFVertexInputs&,
                                                  uint, uint, uint, uint);

[[object, max_total_threads_per_threadgroup(32)]]
void PF_OBJECT_ENTRY(object_data PFTessPayload& payload [[payload]], mesh_grid_properties grid,
                    uint3 group [[threadgroup_position_in_grid]], uint lane [[thread_index_in_threadgroup]],
                    PF_HEAPS, constant uint* root [[buffer(2)]], constant uint* draw [[buffer(4)]],
                    constant PFTessDrawInfo& table [[buffer(5)]], constant PFVertexInputs& ia [[buffer(6)]]) {
    threadgroup PFRegisters input[pfInputs];
    threadgroup uint4 output[pfOutputRows];
    constant PFDrawInfo& info = table.draw;
    bool gs = info.gsInstances != 0;
    uint patchID = gs ? group.y : group.x;
    uint instance = gs ? group.z : group.y;
    if (patchID >= draw[0] / pfInputs || instance >= draw[1]) {
        if (lane == 0) grid.set_threadgroups_per_grid(uint3(0, 1, 1));
        return;
    }

    if (lane < pfInputs) {
        bool indexed = info.indexType != 0;
        uint id = patchID * pfInputs + lane;
        if (indexed) {
            ulong index = ulong(draw[2]) + id;
            uint bytes = info.indexType == 1 ? 2u : 4u;
            id = info.indices != nullptr && index < table.indexBytes / bytes
                ? pf_index(info.indices, uint(index), info.indexType) : 0u;
        }
        PFRegisters v = PF_VERTEX_ENTRY(root, pf_resources, pf_samplers, ia, id, instance,
                                       indexed ? draw[3] : draw[2], indexed ? draw[4] : draw[3]);
        for (uint r = 0; r < pfInputRows; ++r) input[lane].row[r] = v.row[r];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (lane < pfOutputs) {
        PFRegisters v = pf_hull(root, pf_resources, pf_samplers, input, lane, patchID);
        for (uint r = 0; r < pfStride; ++r) {
            uint index = lane * pfStride + r;
            output[index] = v.row[r];
            payload.point[index] = v.row[r];
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (lane == 0) {
        PFRegisters constants = pf_patch(root, pf_resources, pf_samplers, input, output, patchID);
        for (uint r = 0; r < pfPatchRows; ++r) payload.constants.row[r] = constants.row[r];
        PFPattern pattern = pf_factors(constants);
        uint first = gs ? group.x * pfGroupsPerObject : 0u;
        uint groups = gs ? pattern.count * info.gsInstances
                         : (pattern.count + pfPerGroup - 1) / pfPerGroup;
        payload.pattern = pattern;
        payload.patchID = patchID;
        payload.stride = pfStride;
        payload.first = first;
        payload.instances = info.gsInstances;
        grid.set_threadgroups_per_grid(uint3(min(groups - min(first, groups), pfGroupsPerObject), 1, 1));
    }
}
