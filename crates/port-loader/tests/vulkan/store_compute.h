// Standalone compute workload for the stock driver, which cannot reflect a
// vertex from direct Metal input. Use the same guest pipeline batches and CPU
// comparisons as the full graphics workload.
{
#ifdef STORE_REJECT_IMPORT
    // A direct source envelope would compile immediately in vkCreateShaderModule.
    // Check static, instance and device paths before any pipeline is involved.
    const char msl[] = "#include <metal_stdlib>\nkernel void test() {}\n";
    uint32_t words[1 + (sizeof(msl) + 3) / 4] = {0x19960412};
    memcpy(words + 1, msl, sizeof(msl));
    VkShaderModuleCreateInfo mci = {16, NULL, 0, sizeof(words), words};
    PFN_vkCreateShaderModule creates[] = {
        vkCreateShaderModule,
        (PFN_vkCreateShaderModule)vkGetInstanceProcAddr(instance, "vkCreateShaderModule"),
        p_vkCreateShaderModule,
    };
    for (int i = 0; i < 3; ++i) {
        VkShaderModule handle = ~0ull;
        CHECK_COND(creates[i] && creates[i](device, &mci, NULL, &handle) == -13 && !handle,
                   "strict playback rejects guest direct source before compilation");
        VkShaderModuleCreateInfo binary = {16, NULL, 0, STORE_BINARY_BYTES, STORE_BINARY_WORDS};
        handle = ~0ull;
        CHECK_COND(creates[i](device, &binary, NULL, &handle) == -13 && !handle,
                   "strict playback rejects even a valid guest direct binary");
    }

#endif
#if defined(STORE_REJECT_IMPORT) || defined(STORE_ACCEPT_IMPORT)
    PFN_vkCreatePipelineCache create = (PFN_vkCreatePipelineCache)p_vkGetDeviceProcAddr(device, "vkCreatePipelineCache");
    CHECK_COND(create, "pipeline cache creation");
    CacheInfo imported = {17, NULL, 0, sizeof(STORE_CACHE_BYTES), STORE_CACHE_BYTES};
    VkPipelineCache dest = ~0ull;
#ifdef STORE_ACCEPT_IMPORT
    PFN_vkDestroyPipelineCache destroy = (PFN_vkDestroyPipelineCache)p_vkGetDeviceProcAddr(device, "vkDestroyPipelineCache");
    CHECK_COND(destroy, "pipeline cache destruction");
    CHECK_VK(create(device, &imported, NULL, &dest));
    CHECK_COND(dest, "populated driver cache loaded");
    destroy(device, dest, NULL);
    printf("STORE_CACHE_IMPORTED\n");
#else
    CHECK_COND(create(device, &imported, NULL, &dest) == -13 && !dest,
               "strict playback rejects populated pipeline cache import");
    printf("STORE_IMPORTS_REJECTED\n");
#endif
#endif
#ifdef STORE_DEVICE_ONLY
    // Measure the driver's own command library before creating a guest module.
    p_vkDestroyDevice(device, NULL);
    p_vkDestroySurfaceKHR(instance, surface, NULL);
    vkDestroyInstance(instance, NULL);
    DestroyWindow(hwnd);
    printf("STORE_DEVICE_ONLY_FINISHED\n");
    fflush(stdout);
    ExitProcess(0);
#endif
    VkCommandPoolCreateInfo pool_info = {39, NULL, 2, gfx_qf};
    VkCommandPool pool;
    CHECK_VK(p_vkCreateCommandPool(device, &pool_info, NULL, &pool));
    VkCommandBufferAllocateInfo ai = {40, NULL, pool, 0, 1};
    VkCommandBuffer command;
    CHECK_VK(p_vkAllocateCommandBuffers(device, &ai, &command));
    VkFenceCreateInfo fi = {8};
    VkFence sync;
    CHECK_VK(p_vkCreateFence(device, &fi, NULL, &sync));
    VkPhysicalDeviceMemoryProperties props;
    p_vkGetPhysicalDeviceMemoryProperties(phys, &props);
    compute_readback(instance, device, queue, command, sync, &props, &guest_alloc);
    CHECK_VK(p_vkDeviceWaitIdle(device));
    p_vkDestroyFence(device, sync, NULL);
    p_vkFreeCommandBuffers(device, pool, 1, &command);
    p_vkDestroyCommandPool(device, pool, NULL);
    p_vkDestroyDevice(device, NULL);
    p_vkDestroySurfaceKHR(instance, surface, NULL);
    vkDestroyInstance(instance, NULL);
    DestroyWindow(hwnd);
    printf("STORE_COMPUTE_FINISHED\n");
    fflush(stdout);
    ExitProcess(0);
}
