// Win64 host for the original Vulkan-Samples timeline_semaphore stages.
// The Rust test supplies both sets of SPIR-V and checks the raw readbacks.
#include "resources.h"

// Vulkan 1.3, using the same self-contained Win64 ABI as vulkan_e2e.c.
typedef struct { uint32_t type; const void *next; VkBool32 enabled; } FeatureFlag;
typedef struct { uint32_t type; const void *next; uint32_t kind; uint64_t initial; } SemaphoreType;
typedef struct {
    uint32_t type; const void *next; VkFlags flags; uint32_t count;
    const VkSemaphore *semaphores; const uint64_t *values;
} SemaphoreWait;
typedef struct {
    uint32_t type; const void *next; VkSemaphore semaphore;
    uint64_t value, stages; uint32_t index;
} SemaphoreSubmit;
typedef struct {
    uint32_t type; const void *next; VkCommandBuffer cmd; uint32_t mask;
} CommandSubmit;
typedef struct {
    uint32_t type; const void *next; VkFlags flags;
    uint32_t waits; const SemaphoreSubmit *wait;
    uint32_t commands; const CommandSubmit *command;
    uint32_t signals; const SemaphoreSubmit *signal;
} Submit2;
typedef struct {
    uint32_t type; const void *next; uint64_t before, src, after, dst;
} MemoryBarrier2;
typedef struct {
    uint32_t type; const void *next; uint64_t before, src, after, dst;
    uint32_t from, to, src_family, dst_family; VkImage image; VkImageSubresourceRange range;
} ImageBarrier2;
typedef struct {
    uint32_t type; const void *next; VkFlags flags;
    uint32_t memory_count; const MemoryBarrier2 *memory;
    uint32_t buffer_count; const void *buffers;
    uint32_t image_count; const ImageBarrier2 *images;
} Dependency;
typedef void (*PFN_vkCmdPipelineBarrier2)(VkCommandBuffer,const Dependency*);
typedef VkResult (*PFN_vkQueueSubmit2)(VkQueue,uint32_t,const Submit2*,VkFence);
typedef VkResult (*PFN_vkGetSemaphoreCounterValue)(VkDevice,VkSemaphore,uint64_t*);
typedef VkResult (*PFN_vkWaitSemaphores)(VkDevice,const SemaphoreWait*,uint64_t);

enum {
    GENERAL = 1, READ_ONLY = 5, TRANSFER_SRC = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    FRAGMENT = 0x80, COMPUTE = 0x800, HOST = 0x4000, ALL_COMMANDS = 0x10000,
    TRANSFER_READ = 0x800, TRANSFER_WRITE = 0x1000, HOST_READ = 0x2000,
    SAMPLED_IMAGE = 0x04, STORAGE_IMAGE = 0x08, GUARD = 256, VK_TIMEOUT = 2,
    COMBINED_DESCRIPTOR = 1, STORAGE_DESCRIPTOR = 3, VK_SHADER_STAGE_COMPUTE_BIT = 0x20
};
// Exercise the upper half of both synchronization2 masks on the Win64 ABI.
static const uint64_t COPY_STAGE = 0x100000000ull;
static const uint64_t SAMPLED_READ = 0x100000000ull, STORAGE_WRITE = 0x400000000ull;

typedef struct { Layout init, update, mutate[2], draw[2]; } Bindings;
typedef struct { VkPipeline compute[3], graphics; } Programs;

static Bindings make_bindings(void) {
    Binding storage = {0,STORAGE_DESCRIPTOR,1,VK_SHADER_STAGE_COMPUTE_BIT,NULL};
    Binding sampled = {0,COMBINED_DESCRIPTOR,1,VK_SHADER_STAGE_COMPUTE_BIT,NULL};
    Binding fragment = {0,COMBINED_DESCRIPTOR,1,VK_SHADER_STAGE_FRAGMENT_BIT,NULL};
    SetInfo compute[] = {{32,NULL,0,1,&storage},{32,NULL,0,1,&sampled}};
    SetInfo graphics = {32,NULL,0,1,&fragment};
    Push push = {VK_SHADER_STAGE_COMPUTE_BIT,0,4};
    Bindings b;
    b.init = make_layout(1,compute,NULL);
    b.update = make_layout(2,compute,NULL);
    for (unsigned i=0; i<2; ++i) {
        b.mutate[i] = make_layout(2,compute,&push);
        b.draw[i] = make_layout(1,&graphics,NULL);
    }
    return b;
}

static Write image_write(uint64_t set, uint32_t kind, const ImageBinding *image) {
    return (Write){.type=35,.set=set,.count=1,.kind=kind,.images=image};
}

static void bind_images(const Bindings *b, const Image images[2], uint64_t sampler) {
    DEVICE(vkUpdateDescriptorSets);
    // Initialize image 0 and compute a generation into image 1. Each
    // mutation then samples one image and writes the other for display.
    ImageBinding dst[2], src[2];
    for (unsigned i=0; i<2; ++i) {
        dst[i] = (ImageBinding){0,images[i].view,GENERAL};
        src[i] = (ImageBinding){sampler,images[i].view,READ_ONLY};
    }
    Write first[] = {
        image_write(b->init.sets[0],STORAGE_DESCRIPTOR,&dst[0]),
        image_write(b->update.sets[0],STORAGE_DESCRIPTOR,&dst[1]),
        image_write(b->update.sets[1],COMBINED_DESCRIPTOR,&src[0])
    };
    p_vkUpdateDescriptorSets(device,3,first,0,NULL);
    for (unsigned i=0; i<2; ++i) {
        Write writes[] = {
            image_write(b->mutate[i].sets[0],STORAGE_DESCRIPTOR,&dst[i]),
            image_write(b->mutate[i].sets[1],COMBINED_DESCRIPTOR,&src[1-i]),
            image_write(b->draw[i].sets[0],COMBINED_DESCRIPTOR,&src[i])
        };
        p_vkUpdateDescriptorSets(device,3,writes,0,NULL);
    }
}

static Programs link_programs(const Bindings *b, VkRenderPass pass, const VkShaderModule modules[5]) {
    Programs p;
    VkPipelineLayout layouts[] = {b->init.layout,b->update.layout,b->mutate[0].layout};
    ComputeInfo cs[3];
    for (unsigned i=0; i<3; ++i)
        cs[i] = (ComputeInfo){29,NULL,0,{18,NULL,0,VK_SHADER_STAGE_COMPUTE_BIT,modules[i],"main",NULL},layouts[i],0,-1};
    CHECK_VK(vkCreateComputePipelines(device,0,3,cs,NULL,p.compute));

    VkPipelineShaderStageCreateInfo stages[] = {
        {18,NULL,0,VK_SHADER_STAGE_VERTEX_BIT,modules[3],"main",NULL},
        {18,NULL,0,VK_SHADER_STAGE_FRAGMENT_BIT,modules[4],"main",NULL}
    };
    VkPipelineVertexInputStateCreateInfo vi = {.sType=19};
    VkPipelineInputAssemblyStateCreateInfo ia = {.sType=20,.topology=3};
    VkPipelineViewportStateCreateInfo vp = {22,NULL,0,1,NULL,1,NULL};
    VkPipelineRasterizationStateCreateInfo rs = {.sType=23,.lineWidth=1};
    VkPipelineMultisampleStateCreateInfo ms = {.sType=24,.rasterizationSamples=1};
    VkPipelineColorBlendAttachmentState color = {.colorWriteMask=15};
    VkPipelineColorBlendStateCreateInfo blend = {.sType=26,.attachmentCount=1,.pAttachments=&color};
    uint32_t states[] = {VK_DYNAMIC_STATE_VIEWPORT,VK_DYNAMIC_STATE_SCISSOR};
    VkPipelineDynamicStateCreateInfo dyn = {27,NULL,0,2,states};
    VkGraphicsPipelineCreateInfo ci = {
        28,NULL,0,2,stages,&vi,&ia,NULL,&vp,&rs,&ms,NULL,&blend,&dyn,b->draw[0].layout,pass,0,0,-1
    };
    CHECK_VK(vkCreateGraphicsPipelines(device,0,1,&ci,NULL,&p.graphics));
    for (unsigned i=0; i<5; ++i) vkDestroyShaderModule(device,modules[i],NULL);
    return p;
}

static void barrier(VkCommandBuffer cmd, VkImage image, uint32_t from, uint32_t to,
                    uint64_t before, uint64_t src, uint64_t after, uint64_t dst) {
    DEVICE(vkCmdPipelineBarrier2);
    ImageBarrier2 b = {1000314002,NULL,before,src,after,dst,from,to,~0u,~0u,image,{1,0,1,0,1}};
    Dependency d = {.type=1000314003,.image_count=1,.images=&b};
    p_vkCmdPipelineBarrier2(cmd,&d);
}

static void copy_plane(VkCommandBuffer cmd, VkImage image, VkExtent2D size, VkBuffer dst, uint32_t offset) {
    DEVICE(vkCmdCopyImageToBuffer);
    VkBufferImageCopy copy = {offset,0,0,{1,0,0,1},{0,0,0},{size.width,size.height,1}};
    p_vkCmdCopyImageToBuffer(cmd,image,TRANSFER_SRC,dst,1,&copy);
}

static void begin_recording(VkCommandBuffer cmd) {
    DEVICE(vkResetCommandBuffer); DEVICE(vkBeginCommandBuffer);
    CHECK_VK(p_vkResetCommandBuffer(cmd,0));
    VkCommandBufferBeginInfo b = {42,NULL,1,NULL};
    CHECK_VK(p_vkBeginCommandBuffer(cmd,&b));
}

static void step(VkCommandBuffer cmd, VkPipeline pipeline, Layout layout, const float *counter,
                 VkImage dst, int first_use, VkExtent2D board, VkBuffer out, uint32_t offset) {
    DEVICE(vkCmdBindPipeline); DEVICE(vkCmdBindDescriptorSets);
    DEVICE(vkCmdPushConstants); DEVICE(vkCmdDispatch);
    barrier(cmd,dst,first_use ? VK_IMAGE_LAYOUT_UNDEFINED : READ_ONLY,GENERAL,
            first_use ? 0 : COMPUTE|FRAGMENT,first_use ? 0 : SAMPLED_READ,COMPUTE,STORAGE_WRITE);
    p_vkCmdBindPipeline(cmd,1,pipeline);
    p_vkCmdBindDescriptorSets(cmd,1,layout.layout,0,layout.count,layout.sets,0,NULL);
    if (counter) p_vkCmdPushConstants(cmd,layout.layout,VK_SHADER_STAGE_COMPUTE_BIT,0,4,counter);
    p_vkCmdDispatch(cmd,board.width/8,board.height/8,1);
    barrier(cmd,dst,GENERAL,TRANSFER_SRC,COMPUTE,STORAGE_WRITE,COPY_STAGE,TRANSFER_READ);
    copy_plane(cmd,dst,board,out,offset);
    barrier(cmd,dst,TRANSFER_SRC,READ_ONLY,COMPUTE|COPY_STAGE,STORAGE_WRITE|TRANSFER_READ,
            COMPUTE|FRAGMENT,SAMPLED_READ);
}

static void render(VkCommandBuffer cmd, VkPipeline pipeline, Layout layout, VkRenderPass pass,
                   const SwapBundle *sw, uint32_t index, VkBuffer out, uint32_t offset) {
    DEVICE(vkCmdBeginRenderPass); DEVICE(vkCmdEndRenderPass); DEVICE(vkCmdBindPipeline);
    DEVICE(vkCmdBindDescriptorSets); DEVICE(vkCmdSetViewport); DEVICE(vkCmdSetScissor);
    DEVICE(vkCmdDraw); DEVICE(vkCmdPipelineBarrier2);
    VkRect2D area = {{0,0},sw->extent};
    VkClearValue clear = {.color.float32={1,0,1,0}};
    VkRenderPassBeginInfo begin = {43,NULL,pass,sw->fbs[index],area,1,&clear};
    p_vkCmdBeginRenderPass(cmd,&begin,0);
    p_vkCmdBindPipeline(cmd,0,pipeline);
    p_vkCmdBindDescriptorSets(cmd,0,layout.layout,0,1,layout.sets,0,NULL);
    VkViewport vp = {0,0,area.extent.width,area.extent.height,0,1};
    p_vkCmdSetViewport(cmd,0,1,&vp);
    p_vkCmdSetScissor(cmd,0,1,&area);
    p_vkCmdDraw(cmd,3,1,0,0);
    p_vkCmdEndRenderPass(cmd);
    VkImage image = sw->images[index];
    barrier(cmd,image,VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,TRANSFER_SRC,
            VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
            COPY_STAGE,TRANSFER_READ);
    copy_plane(cmd,image,sw->extent,out,offset);
    barrier(cmd,image,TRANSFER_SRC,VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,COPY_STAGE,TRANSFER_READ,0,0);
    MemoryBarrier2 host = {1000314000,NULL,COPY_STAGE,TRANSFER_WRITE,HOST,HOST_READ};
    Dependency d = {.type=1000314003,.memory_count=1,.memory=&host};
    p_vkCmdPipelineBarrier2(cmd,&d);
}

static void save_bytes(HANDLE file, const void *data, DWORD size) {
    DWORD written = 0;
    CHECK_COND(WriteFile(file,data,size,&written,NULL) && written == size,"write readback");
}

static void present_board(VkQueue queue, const VkCommandBuffer cmds[2], VkFence fence,
                          VkSemaphore timeline, uint64_t *value, VkRenderPass pass,
                          const SwapBundle *sw, uint32_t format, const Bindings *b,
                          const Programs programs[2], uint64_t sampler, VkExtent2D board, HANDLE file) {
    DEVICE(vkCreateSemaphore); DEVICE(vkDestroySemaphore); DEVICE(vkAcquireNextImageKHR);
    DEVICE(vkEndCommandBuffer); DEVICE(vkQueueSubmit2); DEVICE(vkQueuePresentKHR);
    DEVICE(vkWaitSemaphores); DEVICE(vkGetSemaphoreCounterValue);
    DEVICE(vkWaitForFences); DEVICE(vkResetFences); DEVICE(vkDeviceWaitIdle);
    VkFlags usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | SAMPLED_IMAGE | STORAGE_IMAGE;
    Image images[] = {image_2d(board.width,board.height,usage),image_2d(board.width,board.height,usage)};
    bind_images(b,images,sampler);
    CHECK_COND(sw->extent.width <= 4096 && sw->extent.height <= 4096,"bounded swapchain readback");
    uint32_t plane = 4*board.width*board.height, frame = 4*sw->extent.width*sw->extent.height;
    Host out = host_buffer(2*GUARD + 3*plane + frame,VK_BUFFER_USAGE_TRANSFER_DST_BIT);
    VkSemaphoreCreateInfo binary = {.sType=9};
    VkSemaphore acquired, finished[16];
    CHECK_VK(p_vkCreateSemaphore(device,&binary,NULL,&acquired));
    // A submit fence need not cover presentation. Reuse a present semaphore
    // only when its own swapchain image has been acquired again.
    for (unsigned i=0; i<sw->image_count; ++i)
        CHECK_VK(p_vkCreateSemaphore(device,&binary,NULL,&finished[i]));
    // The lower third value must preserve the alpha from the previous dispatch.
    const float counters[] = {0.2f,1.0f/3.0f,0.0f,0.6f};
    for (unsigned lang=0; lang<2; ++lang) for (unsigned f=0; f<4; ++f) {
        pump_messages();
        uint64_t future = *value+1;
        SemaphoreWait pending = {1000207004,NULL,0,1,&timeline,&future};
        CHECK_COND(p_vkWaitSemaphores(device,&pending,0) == VK_TIMEOUT,"unsignaled timeline");
        uint32_t index;
        VkResult result = p_vkAcquireNextImageKHR(device,sw->swapchain,10000000000ull,acquired,0,&index);
        CHECK_COND((result == VK_SUCCESS || result == VK_SUBOPTIMAL_KHR) && index < sw->image_count,"acquire");
        memset(out.bytes,0xcd,2*GUARD+3*plane+frame);
        uint32_t offset = GUARD, dst = f%2;
        const Programs *p = &programs[lang];
        begin_recording(cmds[0]);
        if (f == 0) {
            step(cmds[0],p->compute[0],b->init,NULL,images[0].image,lang==0,board,out.buffer,offset);
            offset += plane;
            step(cmds[0],p->compute[1],b->update,NULL,images[1].image,lang==0,board,out.buffer,offset);
            offset += plane;
        }
        step(cmds[0],p->compute[2],b->mutate[dst],&counters[f],images[dst].image,0,board,out.buffer,offset);
        offset += plane;
        CHECK_VK(p_vkEndCommandBuffer(cmds[0]));
        begin_recording(cmds[1]);
        render(cmds[1],p->graphics,b->draw[dst],pass,sw,index,out.buffer,offset);
        CHECK_VK(p_vkEndCommandBuffer(cmds[1]));

        // No host wait between dispatch and draw. Cross 2^32 on the first
        // frame. A truncated Win64 timeline value must never pass this check.
        CommandSubmit compute = {1000314006,NULL,cmds[0],1}, draw = {1000314006,NULL,cmds[1],1};
        SemaphoreSubmit previous = {1000314005,NULL,timeline,*value,ALL_COMMANDS,0};
        SemaphoreSubmit ready = {1000314005,NULL,timeline,*value+1,ALL_COMMANDS,0};
        SemaphoreSubmit waits[] = {ready,{1000314005,NULL,acquired,0,VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,0}};
        *value += 2;
        SemaphoreSubmit signals[] = {{1000314005,NULL,timeline,*value,ALL_COMMANDS,0},
                                     {1000314005,NULL,finished[index],0,ALL_COMMANDS,0}};
        Submit2 submits[] = {
            {1000314004,NULL,0,1,&previous,1,&compute,1,&ready},
            {1000314004,NULL,0,2,waits,1,&draw,2,signals}
        };
        CHECK_VK(p_vkQueueSubmit2(queue,1,&submits[0],0));
        CHECK_VK(p_vkQueueSubmit2(queue,1,&submits[1],fence));
        VkPresentInfoKHR present = {1000001001,NULL,1,&finished[index],1,&sw->swapchain,&index,NULL};
        result = p_vkQueuePresentKHR(queue,&present);
        CHECK_COND(result == VK_SUCCESS || result == VK_SUBOPTIMAL_KHR,"present");
        SemaphoreWait wait = {1000207004,NULL,0,1,&timeline,value};
        CHECK_VK(p_vkWaitSemaphores(device,&wait,10000000000ull));
        CHECK_VK(p_vkWaitForFences(device,1,&fence,VK_TRUE,10000000000ull));
        CHECK_VK(p_vkResetFences(device,1,&fence));
        uint64_t reached = 0;
        CHECK_VK(p_vkGetSemaphoreCounterValue(device,timeline,&reached));
        CHECK_COND(reached == *value,"timeline completion value");
        for (unsigned i=0; i<GUARD; ++i)
            CHECK_COND(out.bytes[i]==0xcd && out.bytes[offset+frame+i]==0xcd,"readback guards");

        uint32_t header[] = {lang,f,board.width,board.height,sw->extent.width,sw->extent.height,format};
        save_bytes(file,header,sizeof(header));
        save_bytes(file,out.bytes+GUARD,offset+frame-GUARD);
        printf("LIFE_PRESENT lang=%u frame=%u board=%ux%u swap=%ux%u timeline=%llu\n",
               lang,f,board.width,board.height,sw->extent.width,sw->extent.height,(unsigned long long)reached);
        fflush(stdout);
    }
    CHECK_VK(p_vkDeviceWaitIdle(device));
    for (unsigned i=0; i<sw->image_count; ++i) p_vkDestroySemaphore(device,finished[i],NULL);
    p_vkDestroySemaphore(device,acquired,NULL);
    drop_host(out);
    drop_image(images[1]);
    drop_image(images[0]);
}

static void timeline_frames(VkInstance instance, VkPhysicalDevice phys, VkDevice dev, VkQueue queue,
                            uint32_t family, HWND hwnd, VkSurfaceKHR surface, VkRenderPass pass,
                            VkSurfaceFormatKHR format, uint32_t mode,
                            PFN_vkGetPhysicalDeviceSurfaceCapabilities2KHR capabilities2) {
    device = dev;
    INSTANCE(vkGetPhysicalDeviceMemoryProperties); INSTANCE(vkGetPhysicalDeviceSurfaceCapabilitiesKHR);
    DEVICE(vkCreateSwapchainKHR); DEVICE(vkGetSwapchainImagesKHR); DEVICE(vkDestroySwapchainKHR);
    DEVICE(vkCreateImageView); DEVICE(vkDestroyImageView); DEVICE(vkCreateFramebuffer); DEVICE(vkDestroyFramebuffer);
    DEVICE(vkCreateCommandPool); DEVICE(vkAllocateCommandBuffers); DEVICE(vkDestroyCommandPool);
    DEVICE(vkCreateSampler); DEVICE(vkDestroySampler); DEVICE(vkCreateSemaphore); DEVICE(vkDestroySemaphore);
    DEVICE(vkCreateFence); DEVICE(vkDestroyFence);
    p_vkGetPhysicalDeviceMemoryProperties(phys,&props);
    CHECK_COND(format.format == VK_FORMAT_R8G8B8A8_UNORM || format.format == VK_FORMAT_B8G8R8A8_UNORM,
               "linear 8-bit swapchain");
    Bindings b = make_bindings();
    VkShaderModule glsl[] = {MODULE(G_INIT),MODULE(G_UPDATE),MODULE(G_MUTATE),MODULE(G_VERT),MODULE(G_FRAG)};
    VkShaderModule slang[] = {MODULE(S_INIT),MODULE(S_UPDATE),MODULE(S_MUTATE),MODULE(S_VERT),MODULE(S_FRAG)};
    Programs programs[] = {link_programs(&b,pass,glsl),link_programs(&b,pass,slang)};
    VkCommandPool pool;
    VkCommandPoolCreateInfo pci = {39,NULL,2,family};
    CHECK_VK(p_vkCreateCommandPool(device,&pci,NULL,&pool));
    VkCommandBuffer cmds[2];
    VkCommandBufferAllocateInfo ai = {40,NULL,pool,0,2};
    CHECK_VK(p_vkAllocateCommandBuffers(device,&ai,cmds));
    uint64_t sampler;
    SamplerInfo si = {.type=31}; // normalized nearest, repeat on both axes
    CHECK_VK(p_vkCreateSampler(device,&si,NULL,&sampler));
    VkFence fence;
    VkFenceCreateInfo fi = {.sType=8};
    CHECK_VK(p_vkCreateFence(device,&fi,NULL,&fence));
    VkSemaphore timeline;
    uint64_t value = 0xfffffffeull;
    SemaphoreType type = {1000207002,NULL,1,value};
    VkSemaphoreCreateInfo sci = {9,&type,0};
    CHECK_VK(p_vkCreateSemaphore(device,&sci,NULL,&timeline));
    HANDLE file = CreateFileA("C:\\vulkan-life.rgba",GENERIC_WRITE,0,NULL,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,NULL);
    CHECK_COND(file != INVALID_HANDLE_VALUE,"create fresh readback file");
    SwapBundle sw = {0};
    for (unsigned i=0; i<2; ++i) {
        SwapBundle old = sw;
        if (i) {
            RECT size = {0,0,384,256};
            AdjustWindowRectEx(&size,WS_OVERLAPPEDWINDOW,FALSE,0);
            CHECK_COND(SetWindowPos(hwnd,NULL,0,0,size.right-size.left,size.bottom-size.top,
                                   SWP_NOMOVE|SWP_NOZORDER|SWP_NOACTIVATE),"resize window");
            pump_messages();
        }
        VkFlags usage;
        create_swap_bundle(phys,device,surface,pass,format,mode,old.swapchain,&sw,&usage,
            p_vkGetPhysicalDeviceSurfaceCapabilitiesKHR,p_vkCreateSwapchainKHR,p_vkGetSwapchainImagesKHR,
            p_vkCreateImageView,p_vkCreateFramebuffer);
        CHECK_COND(usage & VK_IMAGE_USAGE_TRANSFER_SRC_BIT,"swapchain transfer source");
        if (capabilities2) {
            VkPhysicalDeviceSurfaceInfo2KHR info = {1000119000,NULL,surface};
            VkSurfaceCapabilities2KHR caps = {.sType=1000119001};
            CHECK_VK(capabilities2(phys,&info,&caps));
            VkExtent2D extent = caps.surfaceCapabilities.currentExtent;
            CHECK_COND(extent.width == sw.extent.width && extent.height == sw.extent.height,
                       "surface capabilities agree on extent");
            printf("LIFE_CAPS2 %ux%u\n",extent.width,extent.height);
        }
        if (i) {
            CHECK_COND(sw.extent.width > old.extent.width && sw.extent.height > old.extent.height,"swapchain grew");
            destroy_swap_views_fbs(device,&old,p_vkDestroyFramebuffer,p_vkDestroyImageView);
            p_vkDestroySwapchainKHR(device,old.swapchain,NULL);
        }
        VkExtent2D board = {32u<<i,16u<<i};
        present_board(queue,cmds,fence,timeline,&value,pass,&sw,format.format,&b,programs,sampler,board,file);
    }
    CHECK_COND(CloseHandle(file),"close readback");
    destroy_swap_views_fbs(device,&sw,p_vkDestroyFramebuffer,p_vkDestroyImageView);
    p_vkDestroySwapchainKHR(device,sw.swapchain,NULL);
    p_vkDestroySemaphore(device,timeline,NULL);
    p_vkDestroyFence(device,fence,NULL);
    p_vkDestroyCommandPool(device,pool,NULL);
    p_vkDestroySampler(device,sampler,NULL);
    for (unsigned i=0; i<2; ++i) {
        for (unsigned j=0; j<3; ++j) vkDestroyPipeline(device,programs[i].compute[j],NULL);
        vkDestroyPipeline(device,programs[i].graphics,NULL);
        drop_layout(b.mutate[i]);
        drop_layout(b.draw[i]);
    }
    drop_layout(b.init);
    drop_layout(b.update);
    printf("LIFE_FINISHED\n");
}
