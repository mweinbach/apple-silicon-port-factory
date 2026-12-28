// Authored Vulkan 1.0 fixture. Run the same readbacks natively and as a
// Windows x64 PE through vulkan-1.dll. No application shaders are needed.
#include <vulkan/vulkan.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static VkInstance instance;
static VkDevice device;
static VkPhysicalDeviceMemoryProperties memory;

#define REQUIRE(x) do { if (!(x)) { fprintf(stderr, "failed line %d: %s\n", __LINE__, #x); exit(1); } } while (0)
#define OK(x) do { VkResult r_ = (x); if (r_) { fprintf(stderr, "line %d: %s returned %d\n", __LINE__, #x, r_); exit(1); } } while (0)

static PFN_vkVoidFunction checked(PFN_vkVoidFunction fn, const char* name) {
    if (!fn) { fprintf(stderr, "missing %s\n", name); exit(1); }
    return fn;
}

#define I(fn) ((PFN_##fn)checked(vkGetInstanceProcAddr(instance, #fn), #fn))
#define D(fn) ((PFN_##fn)checked(vkGetDeviceProcAddr(device, #fn), #fn))

static VkDeviceMemory allocate(VkMemoryRequirements req, VkMemoryPropertyFlags flags) {
    for (unsigned i = 0; i < memory.memoryTypeCount; ++i) {
        if (!(req.memoryTypeBits & (1u << i)) || (memory.memoryTypes[i].propertyFlags & flags) != flags) continue;
        VkMemoryAllocateInfo info = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            .allocationSize = req.size, .memoryTypeIndex = i};
        VkDeviceMemory mem;
        OK(D(vkAllocateMemory)(device, &info, NULL, &mem));
        return mem;
    }
    fprintf(stderr, "no compatible memory type\n");
    exit(1);
}

// Nine render attachments, one mirrored nearest blit of each, and one
// additional linear blit of the half-float attachment.
enum { depth = 8, blit = 9, linear = 18, images = 19, bytes = 20480, fill = 12288, words = 1027 };
static const VkFormat formats[blit] = {
    VK_FORMAT_R32_SFLOAT, VK_FORMAT_R8_SINT, VK_FORMAT_R16_UINT, VK_FORMAT_R32_SINT,
    VK_FORMAT_R32_UINT, VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R16_SFLOAT,
    VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_D32_SFLOAT,
};
static const unsigned widths[blit] = {4, 1, 2, 4, 4, 4, 2, 4, 4};

static unsigned slot(unsigned i) { return i == linear ? 6 : i % blit; }

static VkClearValue value(unsigned i, int initial) {
    VkClearValue v = {0};
    if (i == depth) v.depthStencil.depth = initial ? 0.75f : 0.25f;
    else if (i == 1 || i == 3) v.color.int32[0] = initial ? 1 : i == 1 ? -17 : -70001;
    else if (i == 2 || i == 4) v.color.uint32[0] = initial ? 1 : i == 2 ? 50000 : 3000001;
    else if (i == 0 || i == 6) v.color.float32[0] = initial ? 1.f : i == 0 ? -0.5f : 0.5f;
    else for (unsigned c = 0; c < 4; ++c) v.color.float32[c] = initial || !(c & 1);
    return v;
}

static void verify(const unsigned char* mapped, unsigned layers) {
    // Little-endian IEEE float/half, integer and RGBA8 encodings. Slot 5
    // stays bound with writes disabled. Only the last layer is cleared.
    const uint32_t before[blit] = {0x3f800000, 1, 1, 1, 1, ~0u, 0x3c00, ~0u, 0x3f400000};
    const uint32_t after[blit] = {0xbf000000, 239, 50000, (uint32_t)-70001, 3000001,
                                  ~0u, 0x3800, 0x00ff00ff, 0x3e800000};
    for (unsigned i = 0; i < images; ++i) {
        unsigned s = slot(i), n = i >= blit ? 8 : 4;
        for (unsigned z = 0; z < layers; ++z) {
            for (unsigned y = 0; y < n; ++y) for (unsigned x = 0; x < n; ++x) {
                // Mirrored 2x nearest blit samples strictly inside the source
                // texels. No tie on a nearest-filter boundary is asserted.
                unsigned sx = i >= blit ? 3 - x / 2 : x, sy = i >= blit ? y / 2 : y;
                int changed = z == layers - 1 && (s == depth ? sx == 3 && sy == 0 : sx < 2 && (sy == 1 || sy == 2));
                uint32_t want = changed ? after[s] : before[s], got = 0;
                if (i == linear && z == layers - 1) {
                    // Fraction of the filter footprint over the 0.5 rectangle,
                    // in quarters on each axis. Every result is exactly
                    // representable between half(1) and half(0.5).
                    const unsigned wx[] = {0, 0, 0, 1, 3, 4, 4, 4}, wy[] = {0, 1, 3, 4, 4, 3, 1, 0};
                    want = 0x3c00 - 64 * wx[x] * wy[y];
                }
                memcpy(&got, mapped + i * 512 + ((z * n + y) * n + x) * widths[s], widths[s]);
                if (got != want) {
                    fprintf(stderr, "image %u (%u,%u,%u) got %08x expected %08x\n", i, x, y, z, got, want);
                    exit(1);
                }
            }
        }
    }
    for (unsigned i = 0; i < words + 2; ++i) {
        uint32_t got;
        memcpy(&got, mapped + fill + 4 * i, 4);
        REQUIRE(got == (i && i <= words ? 0xc1234567u : 0xa5a5a5a5u));
    }
    printf("verified layers=%u texels=%u fill=%u guards=2\n", layers, layers * (blit * 16 + (images - blit) * 64), words);
}

static void transfers(unsigned family, unsigned layers) {
    VkImage image[images];
    VkDeviceMemory mem[images];
    VkImageView views[blit];
    VkAttachmentDescription desc[blit];
    VkAttachmentReference ref[blit];
    VkClearValue initial[blit];
    VkMemoryRequirements req;
    for (unsigned i = 0; i < images; ++i) {
        int isDepth = slot(i) == depth;
        unsigned n = i >= blit ? 8 : 4;
        VkImageUsageFlags attachment = isDepth ? VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT : VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
        VkImageCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
            .imageType = VK_IMAGE_TYPE_2D, .format = formats[slot(i)], .extent = {n, n, 1},
            .mipLevels = 1, .arrayLayers = layers, .samples = VK_SAMPLE_COUNT_1_BIT,
            .usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | (i >= blit ? VK_IMAGE_USAGE_TRANSFER_DST_BIT : attachment)};
        OK(D(vkCreateImage)(device, &ci, NULL, &image[i]));
        D(vkGetImageMemoryRequirements)(device, image[i], &req);
        mem[i] = allocate(req, 0);
        OK(D(vkBindImageMemory)(device, image[i], mem[i], 0));
        if (i >= blit) continue;
        VkImageViewCreateInfo vi = {.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image[i],
            .viewType = layers == 1 ? VK_IMAGE_VIEW_TYPE_2D : VK_IMAGE_VIEW_TYPE_2D_ARRAY, .format = formats[i],
            .subresourceRange = {isDepth ? VK_IMAGE_ASPECT_DEPTH_BIT : VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, layers}};
        OK(D(vkCreateImageView)(device, &vi, NULL, &views[i]));
        desc[i] = (VkAttachmentDescription){.format = formats[i], .samples = VK_SAMPLE_COUNT_1_BIT,
            .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
            .stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE, .stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE,
            .finalLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL};
        ref[i] = (VkAttachmentReference){i, isDepth ? VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL
                                                   : VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
        initial[i] = value(i, 1);
    }
    VkSubpassDescription sub = {.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS,
        .colorAttachmentCount = depth, .pColorAttachments = ref, .pDepthStencilAttachment = &ref[depth]};
    VkSubpassDependency dep = {.srcSubpass = 0, .dstSubpass = VK_SUBPASS_EXTERNAL,
        .srcStageMask = VK_PIPELINE_STAGE_ALL_GRAPHICS_BIT, .dstStageMask = VK_PIPELINE_STAGE_TRANSFER_BIT,
        .srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT};
    VkRenderPassCreateInfo ri = {.sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
        .attachmentCount = blit, .pAttachments = desc, .subpassCount = 1, .pSubpasses = &sub,
        .dependencyCount = 1, .pDependencies = &dep};
    VkRenderPass pass;
    OK(D(vkCreateRenderPass)(device, &ri, NULL, &pass));
    VkFramebufferCreateInfo fi = {.sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO, .renderPass = pass,
        .attachmentCount = blit, .pAttachments = views, .width = 4, .height = 4, .layers = layers};
    VkFramebuffer fb;
    OK(D(vkCreateFramebuffer)(device, &fi, NULL, &fb));
    VkBufferCreateInfo bi = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = bytes, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
    VkBuffer buffer;
    OK(D(vkCreateBuffer)(device, &bi, NULL, &buffer));
    D(vkGetBufferMemoryRequirements)(device, buffer, &req);
    VkDeviceMemory host = allocate(req, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    OK(D(vkBindBufferMemory)(device, buffer, host, 0));
    void* mapped;
    OK(D(vkMapMemory)(device, host, 0, bytes, 0, &mapped));
    memset(mapped, 0xa5, bytes);

    VkCommandPoolCreateInfo pi = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family};
    VkCommandPool pool;
    OK(D(vkCreateCommandPool)(device, &pi, NULL, &pool));
    VkCommandBufferAllocateInfo ai = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
    VkCommandBuffer cmd;
    OK(D(vkAllocateCommandBuffers)(device, &ai, &cmd));
    VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    OK(D(vkBeginCommandBuffer)(cmd, &begin));
    D(vkCmdFillBuffer)(cmd, buffer, fill + 4, words * 4, 0xc1234567u);
    VkRenderPassBeginInfo render = {.sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
        .renderPass = pass, .framebuffer = fb, .renderArea = {{0, 0}, {4, 4}},
        .clearValueCount = blit, .pClearValues = initial};
    D(vkCmdBeginRenderPass)(cmd, &render, VK_SUBPASS_CONTENTS_INLINE);
    VkClearAttachment colors[depth];
    unsigned count = 0;
    for (unsigned i = 0; i < depth; ++i) {
        if (i != 5) colors[count++] = (VkClearAttachment){VK_IMAGE_ASPECT_COLOR_BIT, i, value(i, 0)};
    }
    VkClearRect rect = {{{0, 1}, {2, 2}}, layers - 1, 1};
    D(vkCmdClearAttachments)(cmd, count, colors, 1, &rect);
    VkClearAttachment z = {VK_IMAGE_ASPECT_DEPTH_BIT, 0, value(depth, 0)};
    rect.rect = (VkRect2D){{3, 0}, {1, 1}};
    D(vkCmdClearAttachments)(cmd, 1, &z, 1, &rect);
    D(vkCmdEndRenderPass)(cmd);

    for (unsigned i = 0; i < images; ++i) {
        unsigned n = i >= blit ? 8 : 4;
        VkImageAspectFlags aspect = slot(i) == depth ? VK_IMAGE_ASPECT_DEPTH_BIT : VK_IMAGE_ASPECT_COLOR_BIT;
        VkImageSubresourceLayers all = {aspect, 0, 0, layers};
        if (i >= blit) {
            VkImageMemoryBarrier change = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
                .image = image[i], .subresourceRange = {aspect, 0, 1, 0, layers}};
            D(vkCmdPipelineBarrier)(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
                                    0, 0, NULL, 0, NULL, 1, &change);
            VkImageBlit region = {all, {{4, 0, 0}, {0, 4, 1}}, all, {{0, 0, 0}, {8, 8, 1}}};
            D(vkCmdBlitImage)(cmd, image[slot(i)], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, image[i],
                              VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &region,
                              i == linear ? VK_FILTER_LINEAR : VK_FILTER_NEAREST);
            change.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
            change.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
            change.oldLayout = change.newLayout;
            change.newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
            D(vkCmdPipelineBarrier)(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
                                    0, 0, NULL, 0, NULL, 1, &change);
        }
        VkBufferImageCopy copy = {.bufferOffset = i * 512, .imageSubresource = all, .imageExtent = {n, n, 1}};
        D(vkCmdCopyImageToBuffer)(cmd, image[i], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, buffer, 1, &copy);
    }
    VkMemoryBarrier read = {.sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
    D(vkCmdPipelineBarrier)(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                            0, 1, &read, 0, NULL, 0, NULL);
    OK(D(vkEndCommandBuffer)(cmd));
    VkQueue queue;
    D(vkGetDeviceQueue)(device, family, 0, &queue);
    VkSubmitInfo submit = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd};
    OK(D(vkQueueSubmit)(queue, 1, &submit, VK_NULL_HANDLE));
    OK(D(vkQueueWaitIdle)(queue));
    verify(mapped, layers);
    D(vkUnmapMemory)(device, host);
    D(vkDestroyCommandPool)(device, pool, NULL);
    D(vkDestroyBuffer)(device, buffer, NULL);
    D(vkFreeMemory)(device, host, NULL);
    D(vkDestroyFramebuffer)(device, fb, NULL);
    D(vkDestroyRenderPass)(device, pass, NULL);
    for (unsigned i = 0; i < images; ++i) {
        if (i < blit) D(vkDestroyImageView)(device, views[i], NULL);
        D(vkDestroyImage)(device, image[i], NULL);
        D(vkFreeMemory)(device, mem[i], NULL);
    }
}

int main(int argc, char** argv) {
    const char* mode = argc > 1 ? argv[1] : "commands";
    VkInstanceCreateInfo ii = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    OK(vkCreateInstance(&ii, NULL, &instance));
    uint32_t n = 1;
    VkPhysicalDevice gpu;
    OK(I(vkEnumeratePhysicalDevices)(instance, &n, &gpu));
    REQUIRE(n == 1);
    I(vkGetPhysicalDeviceMemoryProperties)(gpu, &memory);
    VkQueueFamilyProperties family;
    I(vkGetPhysicalDeviceQueueFamilyProperties)(gpu, &n, &family);
    REQUIRE(n == 1 && (family.queueFlags & VK_QUEUE_GRAPHICS_BIT));
    float priority = 1;
    VkDeviceQueueCreateInfo qi = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueCount = 1, .pQueuePriorities = &priority};
    const char* ext = "VK_KHR_portability_subset";
    VkDeviceCreateInfo di = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &qi, .enabledExtensionCount = 1, .ppEnabledExtensionNames = &ext};
    VkResult created = I(vkCreateDevice)(gpu, &di, NULL, &device);
    if (!strcmp(mode, "reject-device")) {
        REQUIRE(created == VK_ERROR_INITIALIZATION_FAILED && !device);
    } else {
        OK(created);
        if (!strcmp(mode, "commands")) {
            for (unsigned i = 0; i < blit; ++i) {
                VkFormatProperties p;
                I(vkGetPhysicalDeviceFormatProperties)(gpu, formats[i], &p);
                VkFormatFeatureFlags needed = VK_FORMAT_FEATURE_BLIT_SRC_BIT | VK_FORMAT_FEATURE_BLIT_DST_BIT;
                if (i == slot(linear)) needed |= VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT;
                REQUIRE((p.optimalTilingFeatures & needed) == needed);
            }
            transfers(0, 1);
            transfers(0, 2);
        } else if (!strcmp(mode, "source") || !strcmp(mode, "reject-source")) {
            // MoltenVK 1.4.0 mvk_private_api.h direct MSL envelope.
            const struct { uint32_t magic; char text[96]; } code = {
                0x19960412, "#include <metal_stdlib>\nkernel void probe() {}\n"};
            VkShaderModuleCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                .codeSize = sizeof(code), .pCode = &code.magic};
            VkShaderModule module = VK_NULL_HANDLE;
            VkResult result = D(vkCreateShaderModule)(device, &ci, NULL, &module);
            if (!strcmp(mode, "reject-source")) REQUIRE(result == VK_ERROR_INITIALIZATION_FAILED && !module);
            else { OK(result); REQUIRE(module); D(vkDestroyShaderModule)(device, module, NULL); }
        } else REQUIRE(!strcmp(mode, "startup"));
        D(vkDestroyDevice)(device, NULL);
    }
    I(vkDestroyInstance)(instance, NULL);
    printf("PF_COMMANDS passed %s\n", mode);
    return 0;
}
