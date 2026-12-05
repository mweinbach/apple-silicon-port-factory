// Offscreen Win64 guest, included after the common Vulkan definitions and
// compute controls. All SPIR-V comes from the host test before PE compilation.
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
static VkQueue queue;
static VkCommandBuffer cmd;
static VkFence fence;

static void begin_commands(void) {
    DEVICE(vkResetCommandBuffer); DEVICE(vkBeginCommandBuffer);
    CHECK_VK(p_vkResetCommandBuffer(cmd,0));
    VkCommandBufferBeginInfo b = {42,NULL,1,NULL};
    CHECK_VK(p_vkBeginCommandBuffer(cmd,&b));
}
static void finish_commands(void) {
    DEVICE(vkEndCommandBuffer); DEVICE(vkQueueSubmit); DEVICE(vkWaitForFences); DEVICE(vkResetFences);
    CHECK_VK(p_vkEndCommandBuffer(cmd));
    VkSubmitInfo submit = {4,NULL,0,NULL,NULL,1,&cmd,0,NULL};
    CHECK_VK(p_vkQueueSubmit(queue,1,&submit,fence));
    CHECK_VK(p_vkWaitForFences(device,1,&fence,1,~0ull));
    CHECK_VK(p_vkResetFences(device,1,&fence));
}

typedef struct { VkBuffer buffer; VkDeviceMemory memory; uint8_t* bytes; } Host;
static Host host_buffer(uint32_t size, VkFlags usage) {
    DEVICE(vkCreateBuffer); DEVICE(vkGetBufferMemoryRequirements); DEVICE(vkAllocateMemory);
    DEVICE(vkBindBufferMemory); DEVICE(vkMapMemory);
    Host b;
    VkBufferCreateInfo ci = {12,NULL,0,size,usage};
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
static Image image(uint32_t n, VkFlags usage) {
    DEVICE(vkCreateImage); DEVICE(vkGetImageMemoryRequirements); DEVICE(vkAllocateMemory);
    DEVICE(vkBindImageMemory); DEVICE(vkCreateImageView);
    Image im;
    ImageInfo ci = {14,NULL,0,1,37,{n,n,1},1,1,1,0,usage};
    CHECK_VK(p_vkCreateImage(device,&ci,NULL,&im.image));
    VkMemoryRequirements req;
    p_vkGetImageMemoryRequirements(device,im.image,&req);
    VkMemoryAllocateInfo alloc = {5,NULL,req.size,find_memory_type(&props,req.memoryTypeBits,0)};
    CHECK_VK(p_vkAllocateMemory(device,&alloc,NULL,&im.memory));
    CHECK_VK(p_vkBindImageMemory(device,im.image,im.memory,0));
    VkImageViewCreateInfo vi = {15,NULL,0,im.image,1,37,{0},{1,0,1,0,1}};
    CHECK_VK(p_vkCreateImageView(device,&vi,NULL,&im.view));
    return im;
}
static void drop_image(Image im) {
    DEVICE(vkDestroyImageView); DEVICE(vkDestroyImage); DEVICE(vkFreeMemory);
    p_vkDestroyImageView(device,im.view,NULL);
    p_vkDestroyImage(device,im.image,NULL);
    p_vkFreeMemory(device,im.memory,NULL);
}
static void transition(Image im, uint32_t from, uint32_t to, VkFlags src, VkFlags dst,
                       VkFlags before, VkFlags after) {
    DEVICE(vkCmdPipelineBarrier);
    VkImageMemoryBarrier barrier = {45,NULL,src,dst,from,to,~0u,~0u,im.image,{1,0,1,0,1}};
    p_vkCmdPipelineBarrier(cmd,before,after,0,0,NULL,0,NULL,1,&barrier);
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

// A length query is observable even for an empty runtime array. The shader
// writes only the fixed prefix. Its invocation order is checked across a
// workgroup barrier and the rest of the buffer must remain untouched.
static void lengths(void) {
    DEVICE(vkUpdateDescriptorSets);
    DEVICE(vkCmdBindPipeline); DEVICE(vkCmdBindDescriptorSets); DEVICE(vkCmdDispatch);
    DEVICE(vkCmdPipelineBarrier);
    Host b = host_buffer(368,0x20);
    Binding bindings[] = {{9,7,1,32},{1,7,1,32}};
    SetInfo set = {32,NULL,0,2,bindings};
    Layout l = make_layout(1,&set,NULL);
    VkShaderModule m = MODULE(LENGTH);
    ComputeInfo ci = {29,NULL,0,{18,NULL,0,32,m,"main",NULL},l.layout,0,-1};
    VkPipeline p;
    CHECK_VK(vkCreateComputePipelines(device,0,1,&ci,NULL,&p));
    vkDestroyShaderModule(device,m,NULL);
    // Switch to a pipeline that first needs sizes without rebinding the
    // compatible descriptor set. Check that both dispatches really ran.
    VkPipeline first;
    ci.stage.module = MODULE(PREFIX);
    CHECK_VK(vkCreateComputePipelines(device,0,1,&ci,NULL,&first));
    vkDestroyShaderModule(device,ci.stage.module,NULL);
    BufferInfo mark = {b.buffer,0,4};
    Write prefix = {35,NULL,l.sets[0],1,0,1,7,NULL,&mark,NULL};
    p_vkUpdateDescriptorSets(device,1,&prefix,0,NULL);
    // offset 256, 16-byte fixed prefix, 16-byte array stride, final range
    // covers 112 bytes through the logical end of the VkBuffer.
    VkDeviceSize ranges[] = {16,28,32,76,~0ull};
    uint32_t counts[] = {0,0,1,3,6};
    for (unsigned t=0; t<5; ++t) {
        BufferInfo buffer = {b.buffer,256,ranges[t]};
        Write w = {35,NULL,l.sets[0],9,0,1,7,NULL,&buffer,NULL};
        p_vkUpdateDescriptorSets(device,1,&w,0,NULL);
        memset(b.bytes,0xcd,368);
        begin_commands();
        p_vkCmdBindPipeline(cmd,1,first);
        p_vkCmdBindDescriptorSets(cmd,1,l.layout,0,1,l.sets,0,NULL);
        p_vkCmdDispatch(cmd,1,1,1);
#ifndef KEEP_SET_BOUND
        // Stock 1.4.0 misses the newly needed implicit binding on this
        // switch. Give the unmodified driver a fresh encoder and rebind.
        finish_commands();
        begin_commands();
        p_vkCmdBindDescriptorSets(cmd,1,l.layout,0,1,l.sets,0,NULL);
#endif
        p_vkCmdBindPipeline(cmd,1,p);
        p_vkCmdDispatch(cmd,1,1,1);
        struct { uint32_t type; const void* next; VkFlags src,dst; } host = {46,NULL,0x40,0x2000};
        p_vkCmdPipelineBarrier(cmd,0x800,0x4000,0,1,&host,0,NULL,0,NULL);
        finish_commands();
        uint32_t expected[92];
        memset(expected,0xcd,sizeof(expected));
        expected[0] = 0x13579bdf;
        for (unsigned i=0; i<4; ++i) expected[64+i] = counts[t] + 3-i;
        printf("LENGTH %u got=%u,%u,%u,%u\n",t,((uint32_t*)b.bytes)[64],((uint32_t*)b.bytes)[65],
               ((uint32_t*)b.bytes)[66],((uint32_t*)b.bytes)[67]);
        CHECK_COND(!memcmp(expected,b.bytes,sizeof(expected)),"array length, shared lanes and guards");
    }
    vkDestroyPipeline(device,first,NULL);
    vkDestroyPipeline(device,p,NULL);
    drop_layout(l);
    drop_host(b);
}


// Exercise both namespaces, descriptor-set offsets and native image writes.
// Change the dynamic offsets without changing either descriptor or pipeline.
static void dynamic_image(void) {
    DEVICE(vkUpdateDescriptorSets); DEVICE(vkCmdBindPipeline); DEVICE(vkCmdBindDescriptorSets);
    DEVICE(vkCmdDispatch); DEVICE(vkCmdPipelineBarrier); DEVICE(vkCmdCopyImageToBuffer);
    Host b = host_buffer(8192,0x32);
    Image im = image(2,9);
    Binding first[] = {{6,8,1,32},{1,3,1,32}}, second = {5,9,1,32};
    SetInfo sets[] = {{32,NULL,0,2,first},{32,NULL,0,1,&second}};
    Layout l = make_layout(2,sets,NULL);
    BufferInfo u = {b.buffer,0,16}, s = {b.buffer,256,16};
    ImageBinding ib = {0,im.view,1};
    Write writes[] = {{35,NULL,l.sets[0],6,0,1,8,NULL,&u,NULL},
                      {35,NULL,l.sets[0],1,0,1,3,&ib,NULL,NULL},
                      {35,NULL,l.sets[1],5,0,1,9,NULL,&s,NULL}};
    p_vkUpdateDescriptorSets(device,3,writes,0,NULL);
    VkShaderModule m = MODULE(DYNAMIC);
    ComputeInfo ci = {29,NULL,0,{18,NULL,0,32,m,"main",NULL},l.layout,0,-1};
    VkPipeline pipeline;
    CHECK_VK(vkCreateComputePipelines(device,0,1,&ci,NULL,&pipeline));
    vkDestroyShaderModule(device,m,NULL);

    uint8_t expected[8192];
    memset(expected,0xcd,sizeof(expected));
    begin_commands();
    p_vkCmdBindPipeline(cmd,1,pipeline);
    for (uint32_t t=0; t<2; ++t) {
        uint32_t offsets[] = {256*(1+t),1024+512*t};
        uint32_t rgba[] = {32+20*t,120-10*t,200,255};
        memcpy(b.bytes+offsets[0],rgba,16);
        memcpy(expected+offsets[0],rgba,16);
        transition(im,t ? 6:0,1,t ? 0x800:0,0x40,t ? 0x1000:1,0x800);
        p_vkCmdBindDescriptorSets(cmd,1,l.layout,0,2,l.sets,2,offsets);
        p_vkCmdDispatch(cmd,1,1,1);
        transition(im,1,6,0x40,0x800,0x800,0x1000);
        VkBufferImageCopy copy = {4096+t*256,0,0,{1,0,0,1},{0,0,0},{2,2,1}};
        p_vkCmdCopyImageToBuffer(cmd,im.image,6,b.buffer,1,&copy);
        for (unsigned i=0; i<4; ++i) {
            uint32_t value = 4+rgba[i];
            memcpy(expected+256+offsets[1]+4*i,&value,4);
            uint8_t pixel[] = {rgba[0]+i%2,rgba[1]+i/2,rgba[2],rgba[3]};
            memcpy(expected+copy.bufferOffset+4*i,pixel,4);
        }
    }
    MemoryBarrierInfo host = {46,NULL,0x1040,0x2000};
    p_vkCmdPipelineBarrier(cmd,0x1800,0x4000,0,1,&host,0,NULL,0,NULL);
    finish_commands();
    for (unsigned i=0; i<sizeof(expected); ++i) {
        if (b.bytes[i] != expected[i]) {
            fprintf(stderr,"FAIL: dynamic byte %u got %u expected %u\n",i,b.bytes[i],expected[i]);
            ExitProcess(1);
        }
    }
    printf("DYNAMIC_IMAGE_PASS bytes=8192\n");
    vkDestroyPipeline(device,pipeline,NULL);
    drop_layout(l);
    drop_image(im);
    drop_host(b);
}

// Original tiled particle force shader. All lanes participate in both
// barriers. The specialized exponent is one, so the CPU oracle needs only
// division. No position is written by this dispatch.
static void forces(void) {
    DEVICE(vkUpdateDescriptorSets);
    Host b = host_buffer(768,0x30);
    Binding bindings[] = {{0,7,1,32},{1,6,1,32}};
    SetInfo set = {32,NULL,0,2,bindings};
    Layout l = make_layout(1,&set,NULL);
    BufferInfo descriptors[] = {{b.buffer,0,256},{b.buffer,512,16}};
    Write writes[] = {{35,NULL,l.sets[0],0,0,1,7,NULL,&descriptors[0],NULL},
                      {35,NULL,l.sets[0],1,0,1,6,NULL,&descriptors[1],NULL}};
    p_vkUpdateDescriptorSets(device,2,writes,0,NULL);
    struct Params { uint32_t lanes, tile; float gravity,power,soften; } params = {4,4,.25f,1,1};
    SpecEntry entries[] = {{4,16,4},{2,8,4},{3,12,4},{0,0,4},{1,4,4}};
    Specialization spec = {5,entries,sizeof(params),&params};
    VkShaderModule m = MODULE(FORCES);
    ComputeInfo ci = {29,NULL,0,{18,NULL,0,32,m,"main",&spec},l.layout,0,-1};
    VkPipeline p;
    CHECK_VK(vkCreateComputePipelines(device,0,1,&ci,NULL,&p));
    vkDestroyShaderModule(device,m,NULL);

    typedef struct { float pos[4],vel[4]; } Particle;
    Particle expected[8];
    for (unsigned i=0; i<8; ++i) {
        expected[i] = (Particle){{i,i%3,i%2,1+i%4},{.25f,-.125f,.75f,i%2 ? .98f:.125f}};
    }
    memcpy(b.bytes,expected,256);
    struct { float dt; int count; } ubo = {10,8};
    memcpy(b.bytes+512,&ubo,sizeof(ubo));
    uint8_t guard[512];
    memcpy(guard,b.bytes+256,sizeof(guard));
    for (unsigned i=0; i<8; ++i) {
        float acc[3] = {0};
        for (unsigned j=0; j<8; ++j) {
            float squared = 1;
            for (unsigned k=0; k<3; ++k) {
                float d = expected[j].pos[k] - expected[i].pos[k];
                squared += d*d;
            }
            for (unsigned k=0; k<3; ++k)
                acc[k] += .25f * (expected[j].pos[k]-expected[i].pos[k]) * expected[j].pos[3] / squared;
        }
        for (unsigned k=0; k<3; ++k) expected[i].vel[k] += .5f * acc[k];
        expected[i].vel[3] += .05f;
        if (expected[i].vel[3]>1) expected[i].vel[3] -= 1;
    }
    dispatch_compute(device,queue,cmd,fence,p,l.layout,l.sets[0],NULL,2,1);
    CHECK_COND(!memcmp(guard,b.bytes+256,sizeof(guard)),"particle force guards");
    for (unsigned i=0; i<8; ++i) {
        Particle actual;
        memcpy(&actual,b.bytes+i*sizeof(actual),sizeof(actual));
        CHECK_COND(!memcmp(actual.pos,expected[i].pos,16),"particle position preserved");
        for (unsigned k=0; k<4; ++k) {
            float diff = actual.vel[k] - expected[i].vel[k];
            CHECK_COND(diff >= -1e-5f && diff <= 1e-5f,"specialized particle force");
        }
    }
    printf("FORCES_PASS particles=8\n");
    vkDestroyPipeline(device,p,NULL);
    drop_layout(l);
    drop_host(b);
}

typedef struct { uint32_t type; const void* next; uint32_t view_mask,count; const uint32_t* formats;
                 uint32_t depth, stencil; } PipelineRendering;
typedef struct { uint32_t type; const void* next; VkImageView view; uint32_t layout,resolve_mode;
                 VkImageView resolve; uint32_t resolve_layout,load,store; VkClearValue clear; } RenderAttachment;
typedef struct { uint32_t type; const void* next; VkFlags flags; VkRect2D area; uint32_t layers,view_mask,count;
                 const RenderAttachment* colors; const void* depth; const void* stencil; } Rendering;
typedef void (*PFN_vkCmdBeginRendering)(VkCommandBuffer,const Rendering*);
typedef void (*PFN_vkCmdEndRendering)(VkCommandBuffer);

// Vulkan 1.2 render pass creation uses different bridge code from vkCreateRenderPass.
typedef struct { uint32_t type; const void* next; VkAttachmentDescription desc; } Attachment2;
typedef struct { uint32_t type; const void* next; VkAttachmentReference ref; VkFlags aspect; } Reference2;
typedef struct {
    uint32_t type; const void* next; VkFlags flags; uint32_t bind, mask, inputs;
    const Reference2* input; uint32_t colors; const Reference2* color;
    const Reference2* resolve; const Reference2* depth; uint32_t preserves; const uint32_t* preserve;
} Subpass2;
typedef struct {
    uint32_t type; const void* next; VkFlags flags; uint32_t attachments; const Attachment2* attachment;
    uint32_t subpasses; const Subpass2* subpass; uint32_t dependencies; const void* dependency;
    uint32_t correlations; const uint32_t* correlation;
} PassInfo2;
typedef VkResult (*PFN_vkCreateRenderPass2)(VkDevice,const PassInfo2*,const void*,VkRenderPass*);

enum { TRIANGLE, UI, SEPARATE, RASTER };
static void draw(unsigned which, VkShaderModule vs, VkShaderModule fs) {
    DEVICE(vkCreateSampler); DEVICE(vkDestroySampler); DEVICE(vkUpdateDescriptorSets);
    DEVICE(vkCreateRenderPass); DEVICE(vkDestroyRenderPass);
    DEVICE(vkCreateFramebuffer); DEVICE(vkDestroyFramebuffer);
    DEVICE(vkCmdBeginRenderPass); DEVICE(vkCmdEndRenderPass); DEVICE(vkCmdBindPipeline);
    DEVICE(vkCmdBindVertexBuffers); DEVICE(vkCmdBindDescriptorSets); DEVICE(vkCmdPushConstants);
    DEVICE(vkCmdDraw); DEVICE(vkCmdCopyBufferToImage); DEVICE(vkCmdCopyImageToBuffer);
    DEVICE(vkCmdPipelineBarrier);
    const unsigned n = 32;
    Host b = host_buffer(12288,0xb3); // transfer, uniform, storage and vertex
    Image color = image(n,0x11), texture = image(2,6);
    Image extra = {0};
    if (which == RASTER) extra = image(n,0x11);
    uint64_t sampler;
    SamplerInfo si = {31,NULL,0,0,0,0,2,2,2};
    CHECK_VK(p_vkCreateSampler(device,&si,NULL,&sampler));

    VkAttachmentDescription desc = {0,37,1,1,0,2,1,0,2};
    VkAttachmentReference ref = {0,2};
    VkSubpassDescription sub = {0,0,0,NULL,1,&ref};
    VkRenderPassCreateInfo rp = {38,NULL,0,1,&desc,1,&sub};
    VkRenderPass pass;
    if (which == SEPARATE) {
        DEVICE(vkCreateRenderPass2);
        Attachment2 attachment = {1000109000,NULL,desc};
        Reference2 reference = {1000109001,NULL,ref,1};
        Subpass2 subpass = {1000109002,NULL,0,0,0,0,NULL,1,&reference};
        PassInfo2 info = {1000109004,NULL,0,1,&attachment,1,&subpass};
        CHECK_VK(p_vkCreateRenderPass2(device,&info,NULL,&pass));
    } else {
        CHECK_VK(p_vkCreateRenderPass(device,&rp,NULL,&pass));
    }
    VkFramebufferCreateInfo fb = {37,NULL,0,pass,1,&color.view,n,n,1};
    VkFramebuffer frame;
    CHECK_VK(p_vkCreateFramebuffer(device,&fb,NULL,&frame));

    // Distinct corners, ordered by increasing framebuffer x then y.
    const uint32_t texels[] = {0xff1020ff,0xff30ff40,0xffff5060,0xff8070a0};
    memcpy(b.bytes,texels,sizeof(texels));
    const float vertices[][8] = {
        {-2,-2,0,0,0,0,0,1}, {6,-2,0,2,0,0,0,1}, {-2,6,0,0,2,0,0,1}
    };
    memcpy(b.bytes+256,vertices,sizeof(vertices));
    // Binding 6 is per-instance. Instance zero would mask every channel.
    const uint32_t colors[] = {0,0xff8040ff};
    memcpy(b.bytes+512,colors,sizeof(colors));
    const float matrices[] = {
        .25,0,0,0, 0,.5,0,0, 0,0,1,0, 0,0,0,1,
        2,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1, 0,0,0,1
    };
    const float transform[] = {.5,0,0,0, 0,.5,0,0, 0,0,1,0, 0,0,0,1};
    memcpy(b.bytes+768,matrices,sizeof(matrices));

    Binding ui[] = {{0,1,1,16}};
    Binding separate[] = {{1,2,1,16},{0,6,1,1}}, sam = {0,0,1,16};
    SetInfo sets[] = {{32,NULL,0,which == UI ? 1u:2u,which == UI ? ui:separate},{32,NULL,0,1,&sam}};
    Push push = {1,0,64};
    Binding raster = {5,7,1,17};
    if (which == RASTER) sets[0] = (SetInfo){32,NULL,0,1,&raster};
    Layout l = make_layout(which == SEPARATE ? 2 : which != TRIANGLE, sets, which == UI ? &push:NULL);
    ImageBinding ib = {sampler,texture.view,5};
    BufferInfo ub = {b.buffer,768,sizeof(matrices)};
    if (which == RASTER) {
        const uint32_t values[] = {7,11,13};
        memcpy(b.bytes+1024,values,sizeof(values));
        BufferInfo range = {b.buffer,1024,sizeof(values)};
        Write w = {35,NULL,l.sets[0],5,0,1,7,NULL,&range,NULL};
        p_vkUpdateDescriptorSets(device,1,&w,0,NULL);
    } else if (which == UI) {
        Write w = {35,NULL,l.sets[0],0,0,1,1,&ib,NULL,NULL};
        p_vkUpdateDescriptorSets(device,1,&w,0,NULL);
    } else if (which == SEPARATE) {
        Write w[] = {{35,NULL,l.sets[0],1,0,1,2,&ib,NULL,NULL},
                     {35,NULL,l.sets[0],0,0,1,6,NULL,&ub,NULL},
                     {35,NULL,l.sets[1],0,0,1,0,&ib,NULL,NULL}};
        p_vkUpdateDescriptorSets(device,3,w,0,NULL);
    }

    // Sparse streams and locations in a different order from the inputs.
    // Location 7 is unused and aliases a valid field of the first stream.
    uint32_t bindings[][3] = {{3,32,0},{6,4,1}};
    uint32_t attrs[][4] = {{1,3,which == RASTER ? 106u:103u,12},{0,3,which == SEPARATE ? 106u:103u,0},
                           {2,which == UI ? 6u:3u,which == UI ? 37u:106u,which == UI ? 0u:20u},
                           {7,3,100,0}};
    VkPipelineVertexInputStateCreateInfo vi = {19,NULL,0,which == UI ? 2u:which != TRIANGLE,
        bindings,which == TRIANGLE ? 0u:which == RASTER ? 2u:4u,attrs};
    VkPipelineInputAssemblyStateCreateInfo ia = {20,NULL,0,3,0};
    VkViewport viewport = {0,0,n,n,0,1};
    VkRect2D scissor = {{0,0},{n,n}};
    VkPipelineViewportStateCreateInfo vp = {22,NULL,0,1,&viewport,1,&scissor};
    VkPipelineRasterizationStateCreateInfo rs = {23,NULL,0,0,0,0,0,0,0,0,0,0,1};
    VkPipelineMultisampleStateCreateInfo ms = {24,NULL,0,1};
    VkPipelineColorBlendAttachmentState ba = {0};
    ba.colorWriteMask = 15;
    VkPipelineColorBlendStateCreateInfo blend = {26,NULL,0,0,0,1,&ba};
    VkPipelineShaderStageCreateInfo stages[] = {{18,NULL,0,16,fs,"main",NULL},{18,NULL,0,1,vs,"main",NULL}};
    VkGraphicsPipelineCreateInfo ci = {28,NULL,0,2,stages,&vi,&ia,NULL,&vp,&rs,&ms,NULL,&blend,NULL,l.layout,pass,0,0,-1};
    uint32_t formats[] = {37,37};
    PipelineRendering rendering = {1000044002,NULL,0,2,formats};
    VkPipelineColorBlendAttachmentState both[] = {ba,ba};
    uint32_t states[] = {1000267000,1000267001};
    VkPipelineDynamicStateCreateInfo dynamic = {27,NULL,0,2,states};
    uint32_t sample_mask = 1;
    if (which == RASTER) {
        ci.pNext = &rendering;
        ci.renderPass = 0;
        ci.pDynamicState = &dynamic;
        rs.cullMode = 3; // ignored, would cull both faces
        rs.frontFace = 1;
        ms.pSampleMask = &sample_mask;
        blend.attachmentCount = 2;
        blend.pAttachments = both;
    }
    VkPipeline pipeline = ~0ull;
    VkResult result = vkCreateGraphicsPipelines(device,0,1,&ci,NULL,&pipeline);
    if (result == -13) {
        CHECK_COND(!pipeline,"required graphics rejection clears output");
        printf("DIRECT_DRAW_REJECTED %u\n",which);
        fflush(stdout);
    }
    CHECK_VK(result);
    CHECK_COND(pipeline && stages[0].module == fs && stages[1].module == vs,"guest graphics handles");
    vkDestroyShaderModule(device,vs,NULL);
    vkDestroyShaderModule(device,fs,NULL);

    begin_commands();
    VkBufferImageCopy upload = {0,0,0,{1,0,0,1},{0,0,0},{2,2,1}};
    transition(texture,0,7,0,0x1000,1,0x1000);
    p_vkCmdCopyBufferToImage(cmd,b.buffer,texture.image,7,1,&upload);
    transition(texture,7,5,0x1000,0x20,0x1000,0x80);
    VkClearValue clear = {0};
    VkRenderPassBeginInfo begin = {43,NULL,pass,frame,scissor,1,&clear};
    if (which == RASTER) {
        DEVICE(vkCmdBeginRendering);
        transition(color,0,2,0,0x100,1,0x400);
        transition(extra,0,2,0,0x100,1,0x400);
        RenderAttachment attachments[] = {{1000044001,NULL,color.view,2,0,0,0,1,0},
                                          {1000044001,NULL,extra.view,2,0,0,0,1,0}};
        Rendering r = {1000044000,NULL,0,scissor,1,0,2,attachments,NULL,NULL};
        p_vkCmdBeginRendering(cmd,&r);
    } else p_vkCmdBeginRenderPass(cmd,&begin,0);
    p_vkCmdBindPipeline(cmd,0,pipeline);
    if (which == RASTER) {
        DEVICE(vkCmdSetCullMode); DEVICE(vkCmdSetFrontFace);
        p_vkCmdSetCullMode(cmd,0);
        p_vkCmdSetFrontFace(cmd,0);
    }
    if (which != TRIANGLE) {
        VkDeviceSize offset = 256;
        p_vkCmdBindVertexBuffers(cmd,3,1,&b.buffer,&offset);
        if (which == UI) {
            offset = 512;
            p_vkCmdBindVertexBuffers(cmd,6,1,&b.buffer,&offset);
            p_vkCmdPushConstants(cmd,l.layout,1,0,64,transform);
        }
        p_vkCmdBindDescriptorSets(cmd,0,l.layout,0,l.count,l.sets,0,NULL);
    }
    p_vkCmdDraw(cmd,3,1,0,1);
    if (which == RASTER) {
        DEVICE(vkCmdEndRendering);
        p_vkCmdEndRendering(cmd);
        transition(extra,2,6,0x100,0x800,0x400,0x1000);
        VkBufferImageCopy second = {8192,0,0,{1,0,0,1},{0,0,0},{n,n,1}};
        p_vkCmdCopyImageToBuffer(cmd,extra.image,6,b.buffer,1,&second);
    } else p_vkCmdEndRenderPass(cmd);
    transition(color,2,6,0x100,0x800,0x400,0x1000);
    VkBufferImageCopy copy = {4096,0,0,{1,0,0,1},{0,0,0},{n,n,1}};
    p_vkCmdCopyImageToBuffer(cmd,color.image,6,b.buffer,1,&copy);
    MemoryBarrierInfo host = {46,NULL,0x1000,0x2000};
    p_vkCmdPipelineBarrier(cmd,0x1000,0x4000,0,1,&host,0,NULL,0,NULL);
    finish_commands();

    // Give the host every pixel for both the CPU oracle and comparison to
    // the unmodified driver conversion. Do not reduce this to a center probe.
    for (unsigned a=0; a<(which == RASTER ? 2u:1u); ++a) for (unsigned y=0; y<n; ++y) {
        char row[257];
        for (unsigned x=0; x<n; ++x)
            sprintf(row+8*x,"%08x",((uint32_t*)(b.bytes+4096+4096*a))[n*y+x]);
        printf("PIXELS %u %u %s\n",which+a,y,row);
    }
    fflush(stdout);
    vkDestroyPipeline(device,pipeline,NULL);
    drop_layout(l);
    p_vkDestroyFramebuffer(device,frame,NULL);
    p_vkDestroyRenderPass(device,pass,NULL);
    p_vkDestroySampler(device,sampler,NULL);
    if (which == RASTER) drop_image(extra);
    drop_image(texture);
    drop_image(color);
    drop_host(b);
}

int main(void) {
    VkApplicationInfo app = {0,NULL,"direct",1,NULL,1,VK_MAKE_API_VERSION(0,1,3,0)};
    VkInstanceCreateInfo ci = {1,NULL,0,&app};
    VkInstance instance;
    CHECK_VK(vkCreateInstance(&ci,NULL,&instance));
    INSTANCE(vkEnumeratePhysicalDevices); INSTANCE(vkGetPhysicalDeviceMemoryProperties);
    INSTANCE(vkGetPhysicalDeviceQueueFamilyProperties); INSTANCE(vkCreateDevice);
    uint32_t count = 16;
    VkPhysicalDevice gpus[16];
    CHECK_VK(p_vkEnumeratePhysicalDevices(instance,&count,gpus));
    CHECK_COND(count,"physical device");
    p_vkGetPhysicalDeviceMemoryProperties(gpus[0],&props);
    VkQueueFamilyProperties families[16];
    count = 16;
    p_vkGetPhysicalDeviceQueueFamilyProperties(gpus[0],&count,families);
    uint32_t family = 0;
    while (family < count && (families[family].queueFlags & 3) != 3) ++family;
    CHECK_COND(family < count,"graphics and compute queue");
    float priority = 1;
    VkDeviceQueueCreateInfo qci = {2,NULL,0,family,1,&priority};
    struct { uint32_t type; const void* next; uint32_t dynamic; } features = {1000044003,NULL,1};
    VkDeviceCreateInfo dci = {3,&features,0,1,&qci};
    CHECK_VK(p_vkCreateDevice(gpus[0],&dci,NULL,&device));
    DEVICE(vkDestroyDevice); DEVICE(vkGetDeviceQueue);
    DEVICE(vkCreateCommandPool); DEVICE(vkDestroyCommandPool); DEVICE(vkAllocateCommandBuffers);
    DEVICE(vkCreateFence); DEVICE(vkDestroyFence);
    p_vkGetDeviceQueue(device,family,0,&queue);
    VkCommandPool pool;
    VkCommandPoolCreateInfo pci = {39,NULL,2,family};
    CHECK_VK(p_vkCreateCommandPool(device,&pci,NULL,&pool));
    VkCommandBufferAllocateInfo ai = {40,NULL,pool,0,1};
    CHECK_VK(p_vkAllocateCommandBuffers(device,&ai,&cmd));
    VkFenceCreateInfo fi = {8,NULL,0};
    CHECK_VK(p_vkCreateFence(device,&fi,NULL,&fence));
    draw(TRIANGLE,MODULE(TRI_V),MODULE(TRI_F));
    draw(UI,MODULE(UI_V),MODULE(UI_F));
    draw(SEPARATE,MODULE(SEP_V),MODULE(SEP_F));
    draw(RASTER,MODULE(RASTER_V),MODULE(RASTER_F));
    compute_readback(instance,device,queue,cmd,fence,&props,NULL);
    lengths();
    dynamic_image();
    forces();
    p_vkDestroyFence(device,fence,NULL);
    p_vkDestroyCommandPool(device,pool,NULL);
    p_vkDestroyDevice(device,NULL);
    vkDestroyInstance(instance,NULL);
    printf("DIRECT_PROGRAMS_PASS\n");
    fflush(stdout);
    ExitProcess(0);
}
