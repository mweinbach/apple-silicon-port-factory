// Resource helpers shared by the generated Windows Vulkan guests.
typedef struct {
    uint32_t type; const void* next; VkFlags flags;
    uint32_t image_type, format; VkExtent3D extent;
    uint32_t levels, layers, samples, tiling, usage, sharing, count;
    const uint32_t* families; uint32_t layout;
} ImageInfo;
typedef struct {
    uint32_t type; const void* next; VkFlags flags;
    uint32_t mag, min, mip, u, v, w; float bias; uint32_t anisotropic;
    float max_anisotropy; uint32_t compare, op; float min_lod, max_lod;
    uint32_t border, unnormalized;
} SamplerInfo;
typedef struct { uint64_t sampler; VkImageView view; uint32_t layout; } ImageBinding;
typedef VkResult (*PFN_vkCreateImage)(VkDevice,const ImageInfo*,const void*,VkImage*);
typedef void (*PFN_vkGetImageMemoryRequirements)(VkDevice,VkImage,VkMemoryRequirements*);
typedef VkResult (*PFN_vkBindImageMemory)(VkDevice,VkImage,VkDeviceMemory,VkDeviceSize);
typedef void (*PFN_vkDestroyImage)(VkDevice,VkImage,const void*);
typedef VkResult (*PFN_vkCreateSampler)(VkDevice,const SamplerInfo*,const void*,uint64_t*);
typedef void (*PFN_vkDestroySampler)(VkDevice,uint64_t,const void*);
typedef void (*PFN_vkCmdCopyBufferToImage)(VkCommandBuffer,VkBuffer,VkImage,uint32_t,uint32_t,const VkBufferImageCopy*);
typedef void (*PFN_vkCmdBindVertexBuffers)(VkCommandBuffer,uint32_t,uint32_t,const VkBuffer*,const VkDeviceSize*);
typedef void (*PFN_vkCmdSetFrontFace)(VkCommandBuffer,uint32_t);
typedef void (*PFN_vkCmdSetCullMode)(VkCommandBuffer,VkFlags);

#define DEVICE(fn) PFN_##fn p_##fn = (PFN_##fn)vkGetDeviceProcAddr(device,#fn); CHECK_COND(p_##fn,#fn)
#define INSTANCE(fn) PFN_##fn p_##fn = (PFN_##fn)vkGetInstanceProcAddr(instance,#fn); CHECK_COND(p_##fn,#fn)

static VkDevice device;
static VkPhysicalDeviceMemoryProperties props;

typedef struct { VkBuffer buffer; VkDeviceMemory memory; uint8_t* bytes; } Host;
static Host host_buffer(uint32_t size, VkFlags usage) {
    DEVICE(vkCreateBuffer); DEVICE(vkGetBufferMemoryRequirements); DEVICE(vkAllocateMemory);
    DEVICE(vkBindBufferMemory); DEVICE(vkMapMemory);
    Host b;
    VkBufferCreateInfo ci = {.sType=12,.size=size,.usage=usage};
    CHECK_VK(p_vkCreateBuffer(device,&ci,NULL,&b.buffer));
    VkMemoryRequirements req;
    p_vkGetBufferMemoryRequirements(device,b.buffer,&req);
    // Keep a real nonzero allocation offset separate from descriptor offsets.
    VkDeviceSize base = req.alignment * 4;
    VkMemoryAllocateInfo alloc = {5,NULL,base + req.size,find_memory_type(&props,req.memoryTypeBits,6)};
    CHECK_VK(p_vkAllocateMemory(device,&alloc,NULL,&b.memory));
    CHECK_VK(p_vkBindBufferMemory(device,b.buffer,b.memory,base));
    CHECK_VK(p_vkMapMemory(device,b.memory,base,size,0,(void**)&b.bytes));
    memset(b.bytes,0xcd,size);
    return b;
}
static void drop_host(Host b) {
    DEVICE(vkUnmapMemory); DEVICE(vkDestroyBuffer); DEVICE(vkFreeMemory);
    p_vkUnmapMemory(device,b.memory);
    p_vkDestroyBuffer(device,b.buffer,NULL);
    p_vkFreeMemory(device,b.memory,NULL);
}

typedef struct { VkImage image; VkImageView view; VkDeviceMemory memory; } Image;
static Image image_2d(uint32_t width, uint32_t height, VkFlags usage) {
    DEVICE(vkCreateImage); DEVICE(vkGetImageMemoryRequirements); DEVICE(vkAllocateMemory);
    DEVICE(vkBindImageMemory); DEVICE(vkCreateImageView);
    Image im;
    ImageInfo ci = {.type=14,.image_type=1,.format=VK_FORMAT_R8G8B8A8_UNORM,
                    .extent={width,height,1},.levels=1,.layers=1,.samples=1,.usage=usage};
    CHECK_VK(p_vkCreateImage(device,&ci,NULL,&im.image));
    VkMemoryRequirements req;
    p_vkGetImageMemoryRequirements(device,im.image,&req);
    VkMemoryAllocateInfo alloc = {5,NULL,req.size,find_memory_type(&props,req.memoryTypeBits,0)};
    CHECK_VK(p_vkAllocateMemory(device,&alloc,NULL,&im.memory));
    CHECK_VK(p_vkBindImageMemory(device,im.image,im.memory,0));
    VkImageViewCreateInfo vi = {15,NULL,0,im.image,1,ci.format,{0},{1,0,1,0,1}};
    CHECK_VK(p_vkCreateImageView(device,&vi,NULL,&im.view));
    return im;
}
static void drop_image(Image im) {
    DEVICE(vkDestroyImageView); DEVICE(vkDestroyImage); DEVICE(vkFreeMemory);
    p_vkDestroyImageView(device,im.view,NULL);
    p_vkDestroyImage(device,im.image,NULL);
    p_vkFreeMemory(device,im.memory,NULL);
}

static VkShaderModule module(const uint32_t* words, size_t size) {
    VkShaderModuleCreateInfo ci = {16,NULL,0,size,words};
    VkShaderModule m;
    CHECK_VK(vkCreateShaderModule(device,&ci,NULL,&m));
    return m;
}
#define MODULE(name) module(name##_SPV,sizeof(name##_SPV))

typedef struct { VkPipelineLayout layout; uint64_t pool, sets[2]; uint32_t count; } Layout;
static Layout make_layout(uint32_t count, SetInfo* infos, const Push* push) {
    DEVICE(vkCreateDescriptorPool); DEVICE(vkAllocateDescriptorSets);
    Layout l = {0};
    uint64_t sl[2];
    l.count = count;
    for (unsigned i=0; i<count; ++i) CHECK_VK(vkCreateDescriptorSetLayout(device,&infos[i],NULL,&sl[i]));
    VkPipelineLayoutCreateInfo ci = {30,NULL,0,count,sl,push != NULL,push};
    CHECK_VK(vkCreatePipelineLayout(device,&ci,NULL,&l.layout));
    if (count) {
        PoolSize sizes[] = {{0,2},{1,2},{2,2},{3,2},{6,3},{7,3},{8,1},{9,1}};
        PoolInfo pool = {33,NULL,0,2,8,sizes};
        CHECK_VK(p_vkCreateDescriptorPool(device,&pool,NULL,&l.pool));
        AllocateInfo ai = {34,NULL,l.pool,count,sl};
        CHECK_VK(p_vkAllocateDescriptorSets(device,&ai,l.sets));
        for (unsigned i=0; i<count; ++i) vkDestroyDescriptorSetLayout(device,sl[i],NULL);
    }
    return l;
}
static void drop_layout(Layout l) {
    DEVICE(vkDestroyDescriptorPool);
    if (l.pool) p_vkDestroyDescriptorPool(device,l.pool,NULL);
    vkDestroyPipelineLayout(device,l.layout,NULL);
}
