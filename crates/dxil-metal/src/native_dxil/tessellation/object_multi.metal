// Multi-patch compact tessellation object stage. Packs `pfPatches` consecutive
// patches into a single object threadgroup (`pfPatches * pfTpp <= 32`) for the
// direct domain-to-raster path (`gsInstances == 0`), skipping payload writes
// for culled patches and writing an exclusive mesh-group prefix table.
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
    threadgroup PFInRegs input[pfPatches * pfInputs];
    threadgroup uint4 output[pfPatches * pfOutputRows];
    threadgroup uint pf_groups[pfPatches];
    constant PFDrawInfo& info = table.draw;
    uint instance = group.y;
    uint totalPatches = draw[0] / pfInputs;
    uint basePatch = group.x * pfPatches;
    if (basePatch >= totalPatches || instance >= draw[1]) {
        if (lane == 0u) grid.set_threadgroups_per_grid(uint3(0u, 1u, 1u));
        return;
    }

    uint p = lane / pfTpp;
    uint local = lane % pfTpp;
    uint patchID = basePatch + p;
    bool in_patch = p < pfPatches && patchID < totalPatches;
    uint inBase = p * pfInputs;
    uint outBase = p * pfOutputRows;

    if (in_patch && local < pfInputs) {
        bool indexed = info.indexType != 0;
        uint id = patchID * pfInputs + local;
        if (indexed) {
            ulong index = ulong(draw[2]) + id;
            uint bytes = info.indexType == 1 ? 2u : 4u;
            id = info.indices != nullptr && index < table.indexBytes / bytes
                ? pf_index(info.indices, uint(index), info.indexType) : 0u;
        }
        PFRegisters v = PF_VERTEX_ENTRY(root, pf_resources, pf_samplers, ia, id, instance,
                                       indexed ? draw[3] : draw[2], indexed ? draw[4] : draw[3]);
        for (uint r = 0u; r < pfInputRows; ++r) input[inBase + local].row[r] = v.row[r];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (in_patch && local < pfOutputs) {
        PFRegisters v = pf_hull(root, pf_resources, pf_samplers, &input[inBase], local, patchID);
        for (uint r = 0u; r < pfStride; ++r) {
            output[outBase + local * pfStride + r] = v.row[r];
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (local == 0u && p < pfPatches) {
        if (in_patch) {
            PFRegisters constants = pf_patch(root, pf_resources, pf_samplers,
                                             &input[inBase], &output[outBase], patchID);
            PFPattern pattern = pf_factors(constants);
            uint groups = (pattern.count + pfPerGroup - 1u) / pfPerGroup;
            pf_groups[p] = groups;
            if (groups > 0u) {
                object_data PFTessPatch& dst = payload.patch[p];
                uint outCount = pfOutputs * pfStride;
                for (uint r = 0u; r < outCount; ++r) dst.point[r] = output[outBase + r];
                for (uint r = 0u; r < pfPatchRows; ++r) dst.constants.row[r] = constants.row[r];
                dst.pattern = pattern;
                dst.patchID = patchID;
                dst.stride = pfStride;
                dst.first = 0u;
                dst.instances = 0u;
            }
        } else {
            pf_groups[p] = 0u;
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (lane == 0u) {
        uint total = 0u;
        payload.prefix[0] = 0u;
        for (uint i = 0u; i < pfPatches; ++i) {
            total += pf_groups[i];
            payload.prefix[i + 1u] = total;
        }
        grid.set_threadgroups_per_grid(uint3(min(total, pfGroupsPerObject), 1u, 1u));
    }
}
