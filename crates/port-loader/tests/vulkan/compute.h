// Included by the generated Windows guest. No Vulkan SDK or shader tools
// are needed on the test machine. The harness supplies SPIR-V, including any optional sample.

typedef struct { uint32_t id, offset; size_t size; } SpecEntry;
typedef struct { uint32_t count; const SpecEntry* entries; size_t size; const void* data; } Specialization;
typedef struct { uint32_t type; const void* next; VkFlags flags; VkPipelineShaderStageCreateInfo stage; VkPipelineLayout layout; VkPipeline base; int32_t index; } ComputeInfo;
typedef struct { uint32_t binding, kind, count, stages; const void* samplers; } Binding;
typedef struct { uint32_t type; const void* next; VkFlags flags; uint32_t count; const Binding* bindings; } SetInfo;
typedef struct { uint32_t stages, offset, size; } Push;
typedef struct { uint32_t kind, count; } PoolSize;
typedef struct { uint32_t type; const void* next; VkFlags flags; uint32_t max_sets, count; const PoolSize* sizes; } PoolInfo;
typedef struct { uint32_t type; const void* next; uint64_t pool; uint32_t count; const uint64_t* layouts; } AllocateInfo;
typedef struct { VkBuffer buffer; VkDeviceSize offset, range; } BufferInfo;
typedef struct { uint32_t type; const void* next; uint64_t set; uint32_t binding, element, count, kind; const void* images; const BufferInfo* buffers; const void* views; } Write;
typedef struct { uint32_t type; const void* next; VkFlags flags; size_t size; const void* data; } CacheInfo;
typedef struct { uint32_t type; const void* next; VkFlags src, dst; } MemoryBarrierInfo;

__declspec(dllimport) VkResult vkCreateShaderModule(VkDevice, const VkShaderModuleCreateInfo*, const void*, VkShaderModule*);
__declspec(dllimport) void vkDestroyShaderModule(VkDevice, VkShaderModule, const void*);
__declspec(dllimport) VkResult vkCreateDescriptorSetLayout(VkDevice, const SetInfo*, const void*, uint64_t*);
__declspec(dllimport) void vkDestroyDescriptorSetLayout(VkDevice, uint64_t, const void*);
__declspec(dllimport) VkResult vkCreatePipelineLayout(VkDevice, const VkPipelineLayoutCreateInfo*, const void*, VkPipelineLayout*);
__declspec(dllimport) void vkDestroyPipelineLayout(VkDevice, VkPipelineLayout, const void*);
__declspec(dllimport) VkResult vkCreateComputePipelines(VkDevice, VkPipelineCache, uint32_t, const ComputeInfo*, const void*, VkPipeline*);
__declspec(dllimport) VkResult vkCreateGraphicsPipelines(VkDevice, VkPipelineCache, uint32_t, const VkGraphicsPipelineCreateInfo*, const void*, VkPipeline*);
__declspec(dllimport) void vkDestroyPipeline(VkDevice, VkPipeline, const void*);

typedef VkResult (*PFN_vkCreateComputePipelines)(VkDevice, VkPipelineCache, uint32_t, const ComputeInfo*, const void*, VkPipeline*);
typedef VkResult (*PFN_vkCreateDescriptorPool)(VkDevice, const PoolInfo*, const void*, uint64_t*);
typedef void (*PFN_vkDestroyDescriptorPool)(VkDevice, uint64_t, const void*);
typedef VkResult (*PFN_vkAllocateDescriptorSets)(VkDevice, const AllocateInfo*, uint64_t*);
typedef void (*PFN_vkUpdateDescriptorSets)(VkDevice, uint32_t, const Write*, uint32_t, const void*);
typedef void (*PFN_vkCmdBindDescriptorSets)(VkCommandBuffer, uint32_t, VkPipelineLayout, uint32_t, uint32_t, const uint64_t*, uint32_t, const uint32_t*);
typedef void (*PFN_vkCmdPushConstants)(VkCommandBuffer, VkPipelineLayout, VkFlags, uint32_t, uint32_t, const void*);
typedef void (*PFN_vkCmdDispatch)(VkCommandBuffer, uint32_t, uint32_t, uint32_t);
typedef VkResult (*PFN_vkCreatePipelineCache)(VkDevice, const CacheInfo*, const void*, VkPipelineCache*);
typedef void (*PFN_vkDestroyPipelineCache)(VkDevice, VkPipelineCache, const void*);

// The timeline guest shares the ABI declarations above and records its own dispatches.
#ifndef TIMELINE_PROGRAMS
#define GET(name) PFN_##name p_##name = (PFN_##name)vkGetDeviceProcAddr(device, #name); CHECK_COND(p_##name, #name)

static void dispatch_compute(VkDevice device, VkQueue queue, VkCommandBuffer cmd, VkFence fence,
                             VkPipeline pipeline, VkPipelineLayout layout, uint64_t set,
                             const uint32_t* salt, uint32_t x, uint32_t y) {
    GET(vkBeginCommandBuffer); GET(vkResetCommandBuffer); GET(vkEndCommandBuffer);
    GET(vkCmdBindPipeline); GET(vkCmdBindDescriptorSets); GET(vkCmdPushConstants);
    GET(vkCmdDispatch); GET(vkCmdPipelineBarrier);
    GET(vkQueueSubmit); GET(vkWaitForFences); GET(vkResetFences);
    CHECK_VK(p_vkResetCommandBuffer(cmd, 0));
    VkCommandBufferBeginInfo begin = {42, NULL, 1, NULL};
    CHECK_VK(p_vkBeginCommandBuffer(cmd, &begin));
    p_vkCmdBindPipeline(cmd, 1, pipeline);
    p_vkCmdBindDescriptorSets(cmd, 1, layout, 0, 1, &set, 0, NULL);
    if (salt) p_vkCmdPushConstants(cmd, layout, 32, 0, 4, salt);
#ifdef STORE_VOLUME
    p_vkCmdDispatch(cmd, x, 1, y);
#else
    p_vkCmdDispatch(cmd, x, y, 1);
#endif
    MemoryBarrierInfo barrier = {46, NULL, 0x40, 0x2000}; // shader write -> host read
    p_vkCmdPipelineBarrier(cmd, 0x800, 0x4000, 0, 1, &barrier, 0, NULL, 0, NULL);
    CHECK_VK(p_vkEndCommandBuffer(cmd));
    VkSubmitInfo submit = {4, NULL, 0, NULL, NULL, 1, &cmd, 0, NULL};
    CHECK_VK(p_vkQueueSubmit(queue, 1, &submit, fence));
    CHECK_VK(p_vkWaitForFences(device, 1, &fence, VK_TRUE, ~0ull));
    CHECK_VK(p_vkResetFences(device, 1, &fence));
}

static void compute_readback(VkInstance instance, VkDevice device, VkQueue queue,
                             VkCommandBuffer cmd, VkFence fence,
                             const VkPhysicalDeviceMemoryProperties* props,
                             const VkAllocationCallbacks* allocator) {
    GET(vkCreateComputePipelines);
    GET(vkCreatePipelineCache); GET(vkDestroyPipelineCache);
    GET(vkCreateDescriptorPool); GET(vkDestroyDescriptorPool);
    GET(vkAllocateDescriptorSets); GET(vkUpdateDescriptorSets);
    GET(vkCreateBuffer); GET(vkGetBufferMemoryRequirements); GET(vkAllocateMemory);
    GET(vkBindBufferMemory); GET(vkMapMemory); GET(vkUnmapMemory);
    GET(vkDestroyBuffer); GET(vkFreeMemory);
#undef GET
    PFN_vkCreateComputePipelines via_instance = (PFN_vkCreateComputePipelines)
        vkGetInstanceProcAddr(instance, "vkCreateComputePipelines");
    CHECK_COND(via_instance, "instance compute lookup");

    // Two input regions and an output region, each 256-byte aligned.
    VkBuffer buffer;
    VkBufferCreateInfo bci = {12, NULL, 0, 768, 0x30};
    CHECK_VK(p_vkCreateBuffer(device, &bci, NULL, &buffer));
    VkMemoryRequirements req;
    p_vkGetBufferMemoryRequirements(device, buffer, &req);
    VkMemoryAllocateInfo mai = {5, NULL, req.size, find_memory_type(props, req.memoryTypeBits, 6)};
    VkDeviceMemory memory;
    CHECK_VK(p_vkAllocateMemory(device, &mai, NULL, &memory));
    CHECK_VK(p_vkBindBufferMemory(device, buffer, memory, 0));
    uint32_t* data;
    CHECK_VK(p_vkMapMemory(device, memory, 0, 768, 0, (void**)&data));

    // The original guest allocation can disappear before pipeline creation.
    uint32_t* code = malloc(sizeof(COMPUTE_SPV));
    memcpy(code, COMPUTE_SPV, sizeof(COMPUTE_SPV));
#ifdef STORE_CHANGED_SOURCE
    code[2] ^= 1; // Same program, different SPIR-V generator word.
#endif
    VkShaderModuleCreateInfo sm = {16, NULL, 0, sizeof(COMPUTE_SPV), code};
    VkShaderModule module;
    CHECK_VK(vkCreateShaderModule(device, &sm, allocator, &module));
    memset(code, 0, sizeof(COMPUTE_SPV));
    free(code);
    CacheInfo cache_info = {17};
    VkPipelineCache cache;
    CHECK_VK(p_vkCreatePipelineCache(device, &cache_info, NULL, &cache));

    for (uint32_t variant = 0; variant < 2; ++variant) {
        // Reverse declaration order. An extra unused low binding in the
        // second layout shifts both Metal slots. Destroy the set layout early.
        Binding bindings[] = {{7, 7, 1, 32}, {3, 7, 1, 32}, {1, 7, 1, 32}};
#ifdef STORE_CHANGED_LAYOUT
        bindings[0].stages |= 1; // Also visible to vertex. Compute slots stay the same.
#endif
        SetInfo set_info = {32, NULL, 0, 2 + variant, bindings};
        uint64_t sl, pool, set;
        CHECK_VK(vkCreateDescriptorSetLayout(device, &set_info, NULL, &sl));
        Push push = {32, 0, 4};
        VkPipelineLayoutCreateInfo layout_info = {30, NULL, 0, 1, &sl, 1, &push};
        VkPipelineLayout layout;
        CHECK_VK(vkCreatePipelineLayout(device, &layout_info, NULL, &layout));
        PoolSize size = {7, 3};
        PoolInfo pool_info = {33, NULL, 0, 1, 1, &size};
        CHECK_VK(p_vkCreateDescriptorPool(device, &pool_info, NULL, &pool));
        AllocateInfo ai = {34, NULL, pool, 1, &sl};
        CHECK_VK(p_vkAllocateDescriptorSets(device, &ai, &set));
        vkDestroyDescriptorSetLayout(device, sl, NULL);

        // One module, default and overridden SpecId 11 in the same driver
        // batch. The override has an intentionally odd byte offset.
        uint32_t bias = 0x80000123u + variant;
#ifdef STORE_CHANGED_SECOND
        bias ^= 0x80; // Only the second member of the batch should miss.
#endif
        uint8_t bytes[5] = {0};
        memcpy(bytes + 1, &bias, 4);
        SpecEntry map = {11, 1, 4};
        Specialization spec = {1, &map, sizeof(bytes), bytes};
        ComputeInfo ci[2] = {
            {29, NULL, 2, {18, NULL, 0, 32, module, "main", NULL}, layout, 0, -1},
            {29, NULL, 4, {18, NULL, 0, 32, module, "main", &spec}, layout, 0, 0}
        };
#ifdef STORE_PARTIAL_CAPTURE
        ci[1].flags |= 1; // Valid Vulkan, unsupported by required processing.
#endif
        VkPipeline pipelines[] = {~0ull, ~0ull};
        VkResult result = variant
            ? p_vkCreateComputePipelines(device, cache, 2, ci, allocator, pipelines)
            : vkCreateComputePipelines(device, cache, 2, ci, allocator, pipelines);
        CHECK_COND(ci[0].stage.module == module && ci[1].stage.module == module &&
                   ci[1].stage.pSpecializationInfo == &spec, "guest stages unchanged");
        if (result == -13) {
            CHECK_COND(!pipelines[0] && !pipelines[1], "required rejection clears entire batch");
            printf("COMPUTE_REJECTED_BOTH_NULL\n");
            p_vkDestroyDescriptorPool(device, pool, NULL);
            vkDestroyPipelineLayout(device, layout, NULL);
            break;
        }
        CHECK_VK(result);
        CHECK_COND(pipelines[0] && pipelines[1], "both compute handles");

        // A valid request that explicitly disables optimization must take
        // passthrough in compatibility mode or fail closed in required mode.
        ComputeInfo control = ci[0];
        control.flags = 1;
        VkPipeline sentinel = ~0ull;
        result = via_instance(device, cache, 1, &control, allocator, &sentinel);
        if (result == -13) {
            CHECK_COND(!sentinel, "required rejection clears output");
            printf("DISABLE_OPTIMIZATION_REJECTED\n");
        } else {
            CHECK_VK(result);
            CHECK_COND(sentinel, "compatibility control handle");
            vkDestroyPipeline(device, sentinel, allocator);
            printf("DISABLE_OPTIMIZATION_FORWARDED\n");
        }

        for (uint32_t j = 0; j < 2; ++j) {
            uint32_t expected[192];
            for (uint32_t i = 0; i < 128; ++i) expected[i] = 0xf0000007u ^ (i * 0x9e3779b9u);
            for (uint32_t i = 128; i < 192; ++i) expected[i] = 0xdeadbeefu;
            memcpy(data, expected, sizeof(expected));
            uint32_t salt = 0xff101007u + 17 * variant + j;
            for (uint32_t i = 0; i < 32; ++i) {
                uint32_t x = expected[64 * j + i];
                expected[128 + i] = (x / 8u) ^ (x % 16u) ^ (i * 4u) ^ (salt + (j ? bias : 7u));
#ifdef STORE_VOLUME
                expected[128 + i] ^= 2 - j; // OpArrayLength in 256-byte elements.
#endif
            }
            // Leave the unused low binding uninitialized. Its slot still counts.
            BufferInfo buffers[] = {{buffer, 512, 256}, {buffer, 256 * j, 256}};
#ifdef STORE_VOLUME
            // The descriptor stops at the output region, before the end of the allocation.
            buffers[1].range = (2 - j) * 256;
#endif
            Write writes[2];
            for (int i = 0; i < 2; ++i) {
                writes[i] = (Write){35, NULL, set, bindings[i].binding, 0, 1, 7, NULL, &buffers[i], NULL};
            }
            p_vkUpdateDescriptorSets(device, 2, writes, 0, NULL);
            dispatch_compute(device, queue, cmd, fence, pipelines[j], layout, set, &salt, 2, 2);
            for (uint32_t i = 0; i < 192; ++i) {
                if (data[i] != expected[i]) {
                    fprintf(stderr, "FAIL: compute layout=%u spec=%u word=%u got=%x expected=%x\n",
                            variant, j, i, data[i], expected[i]);
                    ExitProcess(1);
                }
            }
            printf("COMPUTE_READBACK layout=%u spec=%u words=192\n", variant, j);
            fflush(stdout);
#ifdef STORE_PROBE_WORKGROUP
            if (!variant && !j) {
                // Stock driver characterization only. Submit the exact library for
                // this layout and specialization without vkSetWorkgroupSizeMVK.
                VkShaderModuleCreateInfo raw = {16, NULL, 0, STORE_RAW_BYTES, STORE_RAW_WORDS};
                ComputeInfo one = ci[0];
                one.stage.pName = STORE_RAW_ENTRY;
                CHECK_VK(vkCreateShaderModule(device, &raw, NULL, &one.stage.module));
                // MoltenVK requests one thread, but this kernel declares eight.
                VkPipeline direct = ~0ull;
                VkResult rc = vkCreateComputePipelines(device, 0, 1, &one, NULL, &direct);
                CHECK_COND(rc == -3 && !direct, "expected workgroup initialization failure");
                vkDestroyShaderModule(device, one.stage.module, NULL);
                printf("STORE_HEADER_ONLY_REJECTED\n");
            }
#endif
            vkDestroyPipeline(device, pipelines[j], allocator);
        }
        p_vkDestroyDescriptorPool(device, pool, NULL);
        vkDestroyPipelineLayout(device, layout, NULL);
    }
#ifdef VERIFY_SAMPLES
    // Optional, unmodified Khronos compute_nbody shader. Its specialization
    // sets the local X size, so losing the override leaves 12 records untouched.
    VkShaderModuleCreateInfo particle_info = {16, NULL, 0, sizeof(PARTICLE_SPV), PARTICLE_SPV};
    VkShaderModule particle;
    CHECK_VK(vkCreateShaderModule(device, &particle_info, NULL, &particle));
    Binding bindings[] = {{0, 7, 1, 32}, {1, 6, 1, 32}};
    SetInfo set_info = {32, NULL, 0, 2, bindings};
    uint64_t sl;
    CHECK_VK(vkCreateDescriptorSetLayout(device, &set_info, NULL, &sl));
    VkPipelineLayoutCreateInfo layout_info = {30, NULL, 0, 1, &sl};
    VkPipelineLayout layout;
    CHECK_VK(vkCreatePipelineLayout(device, &layout_info, NULL, &layout));
    uint32_t local_x = 4;
    SpecEntry entry = {0, 0, 4};
    Specialization spec = {1, &entry, 4, &local_x};
    ComputeInfo ci = {29, NULL, 0, {18, NULL, 0, 32, particle, "main", &spec}, layout, 0, -1};
    VkPipeline pipeline = ~0ull;
    VkResult result = via_instance(device, cache, 1, &ci, NULL, &pipeline);
    vkDestroyShaderModule(device, particle, NULL);
    if (result == -13) {
        CHECK_COND(!pipeline, "required particle rejection clears output");
        printf("PARTICLE_REJECTED_NULL\n");
    } else {
        CHECK_VK(result);
        PoolSize sizes[] = {{7, 1}, {6, 1}};
        PoolInfo pool_info = {33, NULL, 0, 1, 2, sizes};
        uint64_t pool, set;
        CHECK_VK(p_vkCreateDescriptorPool(device, &pool_info, NULL, &pool));
        AllocateInfo ai = {34, NULL, pool, 1, &sl};
        CHECK_VK(p_vkAllocateDescriptorSets(device, &ai, &set));
        BufferInfo buffers[] = {{buffer, 0, 512}, {buffer, 512, 256}};
        Write writes[] = {{35, NULL, set, 0, 0, 1, 7, NULL, &buffers[0], NULL},
                          {35, NULL, set, 1, 0, 1, 6, NULL, &buffers[1], NULL}};
        p_vkUpdateDescriptorSets(device, 2, writes, 0, NULL);
        struct {
            struct { float pos[4], vel[4]; } p[16];
            float dt;
            int32_t count;
            uint32_t guard[62];
        } expected = {0};
        // dt * 0.05f rounds to exactly 1. Positions and velocities are
        // small integers. Check every byte, including the untouched uniform.
        _Static_assert(sizeof(expected) == 768, "particle buffer size");
        expected.dt = 20.0f;
        expected.count = 16;
        memset(expected.guard, 0xa5, sizeof(expected.guard));
        for (int i = 0; i < 16; ++i) {
            for (int j = 0; j < 4; ++j) {
                expected.p[i].pos[j] = (float)(8 * i + j);
                expected.p[i].vel[j] = (float)(1 << j);
            }
        }
        memcpy(data, &expected, sizeof(expected));
        for (int i = 0; i < 16; ++i)
            for (int j = 0; j < 4; ++j)
                expected.p[i].pos[j] += expected.p[i].vel[j];
        dispatch_compute(device, queue, cmd, fence, pipeline, layout, set, NULL, 4, 1);
        CHECK_COND(!memcmp(data, &expected, sizeof(expected)), "particle CPU reference");
        printf("PARTICLE_READBACK records=16 bytes=768\n");
        vkDestroyPipeline(device, pipeline, NULL);
        p_vkDestroyDescriptorPool(device, pool, NULL);
    }
    vkDestroyPipelineLayout(device, layout, NULL);
    vkDestroyDescriptorSetLayout(device, sl, NULL);
#endif
    vkDestroyShaderModule(device, module, allocator);
#ifdef STORE_EXPORT_CACHE
    // Private negative-control input. Serialize the actual populated driver
    // cache so a second Windows process can try importing these same bytes.
    typedef VkResult (*GetData)(VkDevice, VkPipelineCache, size_t*, void*);
    GetData get_data = (GetData)vkGetDeviceProcAddr(device, "vkGetPipelineCacheData");
    CHECK_COND(get_data, "pipeline cache query");
    size_t size = 0;
    CHECK_VK(get_data(device, cache, &size, NULL));
    CHECK_COND(size && size < 16 * 1024 * 1024, "fixture cache size");
    uint8_t* blob = malloc(size);
    CHECK_VK(get_data(device, cache, &size, blob));
    char* hex = malloc(2 * size + 1);
    for (size_t i = 0; i < size; ++i) {
        hex[2 * i] = "0123456789abcdef"[blob[i] >> 4];
        hex[2 * i + 1] = "0123456789abcdef"[blob[i] & 15];
    }
    hex[2 * size] = 0;
    printf("STORE_CACHE_DATA %s\n", hex);
    free(hex);
    free(blob);
#endif
    p_vkDestroyPipelineCache(device, cache, NULL);
    p_vkUnmapMemory(device, memory);
    p_vkDestroyBuffer(device, buffer, NULL);
    p_vkFreeMemory(device, memory, NULL);
}
#endif
