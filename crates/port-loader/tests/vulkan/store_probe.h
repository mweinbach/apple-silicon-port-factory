// Driver characterization only. In a passthrough process submit the exact
// compiled stages from the authored capture, without the optional metadata
// proc. Stock MoltenVK must fail to reflect the vertex, but can use each
// compiled fragment with the original Vulkan vertex for the full draw.
VkShaderModuleCreateInfo store_vertex = {
    16, NULL, 0, STORE_VERTEX_BYTES, STORE_VERTEX_WORDS
};
VkShaderModuleCreateInfo store_fragment_a = {
    16, NULL, 0, STORE_FRAGMENT_A_BYTES, STORE_FRAGMENT_A_WORDS
};
VkShaderModuleCreateInfo store_fragment_b = {
    16, NULL, 0, STORE_FRAGMENT_B_BYTES, STORE_FRAGMENT_B_WORDS
};
p_vkDestroyShaderModule(device, frag_mod, NULL);
CHECK_VK(via_instance(device, &store_fragment_a, NULL, &frag_mod));
stages[1].module = frag_mod;
stages[1].pName = STORE_FRAGMENT_A_ENTRY;
VkShaderModule direct;
CHECK_VK(via_instance(device, &store_vertex, NULL, &direct));
VkPipelineShaderStageCreateInfo direct_stages[2] = {stages[0], stages[1]};
direct_stages[0].module = direct;
direct_stages[0].pName = STORE_VERTEX_ENTRY;
VkGraphicsPipelineCreateInfo probe = gpci;
probe.pStages = direct_stages;
VkPipeline rejected = 0;
CHECK_COND(vkCreateGraphicsPipelines(device, 0, 1, &probe, NULL, &rejected) == -3 && !rejected,
           "stock compiled vertex must fail reflection");
p_vkDestroyShaderModule(device, direct, NULL);
printf("STORE_STOCK_VERTEX_REJECTED\n");
