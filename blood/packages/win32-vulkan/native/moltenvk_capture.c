/* SPDX-License-Identifier: MIT OR Apache-2.0
 * Pre-present swapchain image readback for external Vulkan ICDs (MoltenVK).
 * Uses pure Vulkan transfer commands (vkCmdCopyImageToBuffer into a host-
 * visible, host-coherent VkBuffer) and consumes VkPresentInfoKHR
 * pWaitSemaphores safely before forwarding vkQueuePresentKHR.
 * Zero Metal, Cocoa, or Objective-C imports.
 */
#include "moltenvk_bridge.h"

#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

#define ASPF_VK_SUCCESS                       0
#define ASPF_VK_TRUE                          1u
#define ASPF_VK_ERROR_INITIALIZATION_FAILED  -3

#define ASPF_VK_STYPE_SUBMIT_INFO             4u
#define ASPF_VK_STYPE_MEMORY_ALLOCATE_INFO    5u
#define ASPF_VK_STYPE_FENCE_CREATE_INFO       8u
#define ASPF_VK_STYPE_BUFFER_CREATE_INFO      12u
#define ASPF_VK_STYPE_CMD_POOL_CREATE_INFO    39u
#define ASPF_VK_STYPE_CMD_BUF_ALLOCATE_INFO   40u
#define ASPF_VK_STYPE_CMD_BUF_BEGIN_INFO      42u
#define ASPF_VK_STYPE_IMAGE_MEMORY_BARRIER    45u

#define ASPF_VK_BUFFER_USAGE_TRANSFER_DST_BIT 0x00000002u
#define ASPF_VK_MEM_HOST_VISIBLE_BIT          0x00000002u
#define ASPF_VK_MEM_HOST_COHERENT_BIT         0x00000004u
#define ASPF_VK_CMD_USAGE_ONE_TIME_SUBMIT_BIT 0x00000001u
#define ASPF_VK_IMAGE_ASPECT_COLOR_BIT        0x00000001u
#define ASPF_VK_LAYOUT_TRANSFER_SRC_OPTIMAL   6u
#define ASPF_VK_LAYOUT_PRESENT_SRC_KHR        1000001002u
#define ASPF_VK_ACCESS_TRANSFER_READ_BIT      0x00000800u
#define ASPF_VK_STAGE_TRANSFER_BIT            0x00001000u
#define ASPF_VK_STAGE_BOTTOM_OF_PIPE_BIT      0x00002000u
#define ASPF_VK_QUEUE_FAMILY_IGNORED          0xFFFFFFFFu

#define ASPF_MVK_CAP_MAX_WAIT_SEMS            4096u

typedef struct aspf_vk_buffer_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t pad1;
    uint64_t size;
    uint32_t usage;
    uint32_t sharing_mode;
    uint32_t queue_family_index_count;
    uint32_t pad2;
    const uint32_t *p_queue_family_indices;
} aspf_vk_buffer_ci_t;
_Static_assert(sizeof(aspf_vk_buffer_ci_t) == 56u, "VkBufferCreateInfo size");

typedef struct aspf_vk_mem_reqs {
    uint64_t size;
    uint64_t alignment;
    uint32_t memory_type_bits;
    uint32_t pad0;
} aspf_vk_mem_reqs_t;
_Static_assert(sizeof(aspf_vk_mem_reqs_t) == 24u, "VkMemoryRequirements size");

typedef struct aspf_vk_mem_type {
    uint32_t property_flags;
    uint32_t heap_index;
} aspf_vk_mem_type_t;

typedef struct aspf_vk_mem_heap {
    uint64_t size;
    uint32_t flags;
    uint32_t pad0;
} aspf_vk_mem_heap_t;

typedef struct aspf_vk_pd_mem_props {
    uint32_t memory_type_count;
    aspf_vk_mem_type_t memory_types[32];
    uint32_t memory_heap_count;
    aspf_vk_mem_heap_t memory_heaps[16];
} aspf_vk_pd_mem_props_t;
_Static_assert(sizeof(aspf_vk_pd_mem_props_t) == 520u, "VkPhysicalDeviceMemoryProperties size");

typedef struct aspf_vk_mem_alloc_info {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint64_t allocation_size;
    uint32_t memory_type_index;
    uint32_t pad1;
} aspf_vk_mem_alloc_info_t;
_Static_assert(sizeof(aspf_vk_mem_alloc_info_t) == 32u, "VkMemoryAllocateInfo size");

typedef struct aspf_vk_cmd_pool_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t queue_family_index;
} aspf_vk_cmd_pool_ci_t;
_Static_assert(sizeof(aspf_vk_cmd_pool_ci_t) == 24u, "VkCommandPoolCreateInfo size");

typedef struct aspf_vk_cmd_buf_ai {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint64_t command_pool;
    uint32_t level;
    uint32_t command_buffer_count;
} aspf_vk_cmd_buf_ai_t;
_Static_assert(sizeof(aspf_vk_cmd_buf_ai_t) == 32u, "VkCommandBufferAllocateInfo size");

typedef struct aspf_vk_fence_ci {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t pad1;
} aspf_vk_fence_ci_t;
_Static_assert(sizeof(aspf_vk_fence_ci_t) == 24u, "VkFenceCreateInfo size");

typedef struct aspf_vk_cmd_buf_bi {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t flags;
    uint32_t pad1;
    const void *p_inheritance_info;
} aspf_vk_cmd_buf_bi_t;
_Static_assert(sizeof(aspf_vk_cmd_buf_bi_t) == 32u, "VkCommandBufferBeginInfo size");

typedef struct aspf_vk_img_barrier {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t src_access_mask;
    uint32_t dst_access_mask;
    uint32_t old_layout;
    uint32_t new_layout;
    uint32_t src_queue_family_index;
    uint32_t dst_queue_family_index;
    uint64_t image;
    uint32_t aspect_mask;
    uint32_t base_mip_level;
    uint32_t level_count;
    uint32_t base_array_layer;
    uint32_t layer_count;
    uint32_t pad1;
} aspf_vk_img_barrier_t;
_Static_assert(sizeof(aspf_vk_img_barrier_t) == 72u, "VkImageMemoryBarrier size");

typedef struct aspf_vk_buf_img_copy {
    uint64_t buffer_offset;
    uint32_t buffer_row_length;
    uint32_t buffer_image_height;
    uint32_t aspect_mask;
    uint32_t mip_level;
    uint32_t base_array_layer;
    uint32_t layer_count;
    int32_t offset_x;
    int32_t offset_y;
    int32_t offset_z;
    uint32_t extent_width;
    uint32_t extent_height;
    uint32_t extent_depth;
} aspf_vk_buf_img_copy_t;
_Static_assert(sizeof(aspf_vk_buf_img_copy_t) == 56u, "VkBufferImageCopy size");

typedef struct aspf_vk_submit_info {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t wait_semaphore_count;
    uint32_t pad1;
    const uint64_t *p_wait_semaphores;
    const uint32_t *p_wait_dst_stage_mask;
    uint32_t command_buffer_count;
    uint32_t pad2;
    const uintptr_t *p_command_buffers;
    uint32_t signal_semaphore_count;
    uint32_t pad3;
    const uint64_t *p_signal_semaphores;
} aspf_vk_submit_info_t;
_Static_assert(sizeof(aspf_vk_submit_info_t) == 72u, "VkSubmitInfo size");

typedef struct aspf_vk_present_info {
    uint32_t s_type;
    uint32_t pad0;
    const void *p_next;
    uint32_t wait_semaphore_count;
    uint32_t pad1;
    const uint64_t *p_wait_semaphores;
    uint32_t swapchain_count;
    uint32_t pad2;
    const uint64_t *p_swapchains;
    const uint32_t *p_image_indices;
    int32_t *p_results;
} aspf_vk_present_info_t;
_Static_assert(sizeof(aspf_vk_present_info_t) == 64u, "VkPresentInfoKHR size");
_Static_assert(offsetof(aspf_vk_present_info_t, wait_semaphore_count) == 16u, "present wait_semaphore_count");
_Static_assert(offsetof(aspf_vk_present_info_t, p_wait_semaphores) == 24u, "present p_wait_semaphores");
_Static_assert(offsetof(aspf_vk_present_info_t, swapchain_count) == 32u, "present swapchain_count");

#define LOAD_FN(dst, addr)              \
    do {                                \
        void *raw_ = (void *)(uintptr_t)(addr); \
        memcpy(&(dst), &raw_, sizeof(dst));     \
    } while (0)

typedef void (*pfn_get_mem_props_t)(uint64_t, aspf_vk_pd_mem_props_t *);
typedef int32_t (*pfn_create_buf_t)(uint64_t, const aspf_vk_buffer_ci_t *, const void *, uint64_t *);
typedef void (*pfn_destroy_buf_t)(uint64_t, uint64_t, const void *);
typedef void (*pfn_get_buf_reqs_t)(uint64_t, uint64_t, aspf_vk_mem_reqs_t *);
typedef int32_t (*pfn_alloc_mem_t)(uint64_t, const aspf_vk_mem_alloc_info_t *, const void *, uint64_t *);
typedef void (*pfn_free_mem_t)(uint64_t, uint64_t, const void *);
typedef int32_t (*pfn_bind_buf_mem_t)(uint64_t, uint64_t, uint64_t, uint64_t);
typedef int32_t (*pfn_map_mem_t)(uint64_t, uint64_t, uint64_t, uint64_t, uint32_t, void **);
typedef void (*pfn_unmap_mem_t)(uint64_t, uint64_t);
typedef int32_t (*pfn_create_pool_t)(uint64_t, const aspf_vk_cmd_pool_ci_t *, const void *, uint64_t *);
typedef void (*pfn_destroy_pool_t)(uint64_t, uint64_t, const void *);
typedef int32_t (*pfn_alloc_cmd_t)(uint64_t, const aspf_vk_cmd_buf_ai_t *, uintptr_t *);
typedef int32_t (*pfn_begin_cmd_t)(uintptr_t, const aspf_vk_cmd_buf_bi_t *);
typedef int32_t (*pfn_end_cmd_t)(uintptr_t);
typedef void (*pfn_cmd_barrier_t)(
    uintptr_t, uint32_t, uint32_t, uint32_t,
    uint32_t, const void *, uint32_t, const void *, uint32_t, const aspf_vk_img_barrier_t *);
typedef void (*pfn_cmd_copy_t)(uintptr_t, uint64_t, uint32_t, uint64_t, uint32_t, const aspf_vk_buf_img_copy_t *);
typedef int32_t (*pfn_create_fence_t)(uint64_t, const aspf_vk_fence_ci_t *, const void *, uint64_t *);
typedef void (*pfn_destroy_fence_t)(uint64_t, uint64_t, const void *);
typedef int32_t (*pfn_wait_fences_t)(uint64_t, uint32_t, const uint64_t *, uint32_t, uint64_t);
typedef int32_t (*pfn_queue_submit_t)(uint64_t, uint32_t, const aspf_vk_submit_info_t *, uint64_t);
typedef int32_t (*pfn_get_sc_imgs_t)(uint64_t, uint64_t, uint32_t *, uint64_t *);
typedef int32_t (*pfn_queue_present_t)(uint64_t, const void *);

static int32_t capture_image_before_present(
    const uint64_t *fns,
    uint64_t device,
    uint64_t phys_dev,
    uint64_t queue,
    uint32_t queue_family,
    uint64_t swapchain,
    uint32_t image_index,
    uint64_t image,
    uint32_t width,
    uint32_t height,
    uint64_t byte_len,
    const aspf_vk_present_info_t *info,
    uint8_t *out_pixels,
    bool *out_consumed_sems) {
    *out_consumed_sems = false;
    if (fns == NULL || device == 0u || phys_dev == 0u || queue == 0u
        || width == 0u || height == 0u || byte_len == 0u || out_pixels == NULL) {
        return 0;
    }
    for (uint32_t i = 0u; i < 20u; i++) {
        if (fns[i] == 0u) {
            return 0;
        }
    }
    if (image == 0u) {
        if (swapchain == 0u || fns[20] == 0u) {
            return 0;
        }
        pfn_get_sc_imgs_t get_imgs = NULL;
        LOAD_FN(get_imgs, fns[20]);
        uint32_t n = 0u;
        if (get_imgs(device, swapchain, &n, NULL) != ASPF_VK_SUCCESS || n == 0u || image_index >= n || n > 64u) {
            return 0;
        }
        uint64_t imgs[64];
        memset(imgs, 0, sizeof(imgs));
        if (get_imgs(device, swapchain, &n, imgs) != ASPF_VK_SUCCESS || image_index >= n || imgs[image_index] == 0u) {
            return 0;
        }
        image = imgs[image_index];
    }

    pfn_get_mem_props_t get_mem_props = NULL;
    pfn_create_buf_t create_buf = NULL;
    pfn_destroy_buf_t destroy_buf = NULL;
    pfn_get_buf_reqs_t get_buf_reqs = NULL;
    pfn_alloc_mem_t alloc_mem = NULL;
    pfn_free_mem_t free_mem = NULL;
    pfn_bind_buf_mem_t bind_buf_mem = NULL;
    pfn_map_mem_t map_mem = NULL;
    pfn_unmap_mem_t unmap_mem = NULL;
    pfn_create_pool_t create_pool = NULL;
    pfn_destroy_pool_t destroy_pool = NULL;
    pfn_alloc_cmd_t alloc_cmd = NULL;
    pfn_begin_cmd_t begin_cmd = NULL;
    pfn_end_cmd_t end_cmd = NULL;
    pfn_cmd_barrier_t cmd_barrier = NULL;
    pfn_cmd_copy_t cmd_copy = NULL;
    pfn_create_fence_t create_fence = NULL;
    pfn_destroy_fence_t destroy_fence = NULL;
    pfn_wait_fences_t wait_fences = NULL;
    pfn_queue_submit_t queue_submit = NULL;
    LOAD_FN(get_mem_props, fns[0]);
    LOAD_FN(create_buf, fns[1]);
    LOAD_FN(destroy_buf, fns[2]);
    LOAD_FN(get_buf_reqs, fns[3]);
    LOAD_FN(alloc_mem, fns[4]);
    LOAD_FN(free_mem, fns[5]);
    LOAD_FN(bind_buf_mem, fns[6]);
    LOAD_FN(map_mem, fns[7]);
    LOAD_FN(unmap_mem, fns[8]);
    LOAD_FN(create_pool, fns[9]);
    LOAD_FN(destroy_pool, fns[10]);
    LOAD_FN(alloc_cmd, fns[11]);
    LOAD_FN(begin_cmd, fns[12]);
    LOAD_FN(end_cmd, fns[13]);
    LOAD_FN(cmd_barrier, fns[14]);
    LOAD_FN(cmd_copy, fns[15]);
    LOAD_FN(create_fence, fns[16]);
    LOAD_FN(destroy_fence, fns[17]);
    LOAD_FN(wait_fences, fns[18]);
    LOAD_FN(queue_submit, fns[19]);

    uint64_t buf = 0u;
    uint64_t mem = 0u;
    uint64_t pool = 0u;
    uint64_t fence = 0u;
    uint64_t *wait_sems = NULL;
    uint32_t *wait_stages = NULL;
    int32_t ok = 0;

    aspf_vk_buffer_ci_t buf_ci;
    memset(&buf_ci, 0, sizeof(buf_ci));
    buf_ci.s_type = ASPF_VK_STYPE_BUFFER_CREATE_INFO;
    buf_ci.size = byte_len;
    buf_ci.usage = ASPF_VK_BUFFER_USAGE_TRANSFER_DST_BIT;
    if (create_buf(device, &buf_ci, NULL, &buf) != ASPF_VK_SUCCESS || buf == 0u) {
        goto cleanup;
    }

    aspf_vk_mem_reqs_t reqs;
    memset(&reqs, 0, sizeof(reqs));
    get_buf_reqs(device, buf, &reqs);
    aspf_vk_pd_mem_props_t mem_props;
    memset(&mem_props, 0, sizeof(mem_props));
    get_mem_props(phys_dev, &mem_props);
    uint32_t want = ASPF_VK_MEM_HOST_VISIBLE_BIT | ASPF_VK_MEM_HOST_COHERENT_BIT;
    uint32_t mt_cnt = mem_props.memory_type_count > 32u ? 32u : mem_props.memory_type_count;
    uint32_t mem_type = UINT32_MAX;
    for (uint32_t i = 0u; i < mt_cnt; i++) {
        if ((reqs.memory_type_bits & (1u << i)) != 0u
            && (mem_props.memory_types[i].property_flags & want) == want) {
            mem_type = i;
            break;
        }
    }
    if (mem_type == UINT32_MAX) {
        goto cleanup;
    }

    aspf_vk_mem_alloc_info_t mai;
    memset(&mai, 0, sizeof(mai));
    mai.s_type = ASPF_VK_STYPE_MEMORY_ALLOCATE_INFO;
    mai.allocation_size = reqs.size > byte_len ? reqs.size : byte_len;
    mai.memory_type_index = mem_type;
    if (alloc_mem(device, &mai, NULL, &mem) != ASPF_VK_SUCCESS || mem == 0u) {
        goto cleanup;
    }
    if (bind_buf_mem(device, buf, mem, 0u) != ASPF_VK_SUCCESS) {
        goto cleanup;
    }

    aspf_vk_cmd_pool_ci_t pci;
    memset(&pci, 0, sizeof(pci));
    pci.s_type = ASPF_VK_STYPE_CMD_POOL_CREATE_INFO;
    pci.queue_family_index = queue_family;
    if (create_pool(device, &pci, NULL, &pool) != ASPF_VK_SUCCESS || pool == 0u) {
        goto cleanup;
    }

    aspf_vk_cmd_buf_ai_t cbai;
    memset(&cbai, 0, sizeof(cbai));
    cbai.s_type = ASPF_VK_STYPE_CMD_BUF_ALLOCATE_INFO;
    cbai.command_pool = pool;
    cbai.command_buffer_count = 1u;
    uintptr_t cmd = 0u;
    if (alloc_cmd(device, &cbai, &cmd) != ASPF_VK_SUCCESS || cmd == 0u) {
        goto cleanup;
    }

    aspf_vk_fence_ci_t fci;
    memset(&fci, 0, sizeof(fci));
    fci.s_type = ASPF_VK_STYPE_FENCE_CREATE_INFO;
    if (create_fence(device, &fci, NULL, &fence) != ASPF_VK_SUCCESS || fence == 0u) {
        goto cleanup;
    }

    aspf_vk_cmd_buf_bi_t cbbi;
    memset(&cbbi, 0, sizeof(cbbi));
    cbbi.s_type = ASPF_VK_STYPE_CMD_BUF_BEGIN_INFO;
    cbbi.flags = ASPF_VK_CMD_USAGE_ONE_TIME_SUBMIT_BIT;
    if (begin_cmd(cmd, &cbbi) != ASPF_VK_SUCCESS) {
        goto cleanup;
    }

    aspf_vk_img_barrier_t barrier;
    memset(&barrier, 0, sizeof(barrier));
    barrier.s_type = ASPF_VK_STYPE_IMAGE_MEMORY_BARRIER;
    barrier.dst_access_mask = ASPF_VK_ACCESS_TRANSFER_READ_BIT;
    barrier.old_layout = ASPF_VK_LAYOUT_PRESENT_SRC_KHR;
    barrier.new_layout = ASPF_VK_LAYOUT_TRANSFER_SRC_OPTIMAL;
    barrier.src_queue_family_index = ASPF_VK_QUEUE_FAMILY_IGNORED;
    barrier.dst_queue_family_index = ASPF_VK_QUEUE_FAMILY_IGNORED;
    barrier.image = image;
    barrier.aspect_mask = ASPF_VK_IMAGE_ASPECT_COLOR_BIT;
    barrier.level_count = 1u;
    barrier.layer_count = 1u;
    cmd_barrier(
        cmd, ASPF_VK_STAGE_BOTTOM_OF_PIPE_BIT, ASPF_VK_STAGE_TRANSFER_BIT,
        0u, 0u, NULL, 0u, NULL, 1u, &barrier);

    aspf_vk_buf_img_copy_t copy;
    memset(&copy, 0, sizeof(copy));
    copy.aspect_mask = ASPF_VK_IMAGE_ASPECT_COLOR_BIT;
    copy.layer_count = 1u;
    copy.extent_width = width;
    copy.extent_height = height;
    copy.extent_depth = 1u;
    cmd_copy(cmd, image, ASPF_VK_LAYOUT_TRANSFER_SRC_OPTIMAL, buf, 1u, &copy);

    barrier.src_access_mask = ASPF_VK_ACCESS_TRANSFER_READ_BIT;
    barrier.dst_access_mask = 0u;
    barrier.old_layout = ASPF_VK_LAYOUT_TRANSFER_SRC_OPTIMAL;
    barrier.new_layout = ASPF_VK_LAYOUT_PRESENT_SRC_KHR;
    cmd_barrier(
        cmd, ASPF_VK_STAGE_TRANSFER_BIT, ASPF_VK_STAGE_BOTTOM_OF_PIPE_BIT,
        0u, 0u, NULL, 0u, NULL, 1u, &barrier);

    if (end_cmd(cmd) != ASPF_VK_SUCCESS) {
        goto cleanup;
    }

    uint32_t wait_cnt = info->p_wait_semaphores != NULL ? info->wait_semaphore_count : 0u;
    if (wait_cnt > ASPF_MVK_CAP_MAX_WAIT_SEMS) {
        goto cleanup;
    }
    if (wait_cnt > 0u) {
        wait_sems = (uint64_t *)malloc((size_t)wait_cnt * sizeof(uint64_t));
        wait_stages = (uint32_t *)malloc((size_t)wait_cnt * sizeof(uint32_t));
        if (wait_sems == NULL || wait_stages == NULL) {
            goto cleanup;
        }
        memcpy(wait_sems, info->p_wait_semaphores, (size_t)wait_cnt * sizeof(uint64_t));
        for (uint32_t i = 0u; i < wait_cnt; i++) {
            wait_stages[i] = ASPF_VK_STAGE_TRANSFER_BIT;
        }
    }

    aspf_vk_submit_info_t submit;
    memset(&submit, 0, sizeof(submit));
    submit.s_type = ASPF_VK_STYPE_SUBMIT_INFO;
    submit.wait_semaphore_count = wait_cnt;
    submit.p_wait_semaphores = wait_sems;
    submit.p_wait_dst_stage_mask = wait_stages;
    submit.command_buffer_count = 1u;
    submit.p_command_buffers = &cmd;

    if (queue_submit(queue, 1u, &submit, fence) == ASPF_VK_SUCCESS) {
        if (wait_cnt > 0u) {
            *out_consumed_sems = true;
        }
        if (wait_fences(device, 1u, &fence, ASPF_VK_TRUE, UINT64_MAX) == ASPF_VK_SUCCESS) {
            void *mapped = NULL;
            if (map_mem(device, mem, 0u, byte_len, 0u, &mapped) == ASPF_VK_SUCCESS && mapped != NULL) {
                memcpy(out_pixels, mapped, (size_t)byte_len);
                unmap_mem(device, mem);
                ok = 1;
            }
        }
    }

cleanup:
    free(wait_stages);
    free(wait_sems);
    if (fence != 0u) {
        destroy_fence(device, fence, NULL);
    }
    if (pool != 0u) {
        destroy_pool(device, pool, NULL);
    }
    if (mem != 0u) {
        free_mem(device, mem, NULL);
    }
    if (buf != 0u) {
        destroy_buf(device, buf, NULL);
    }
    return ok;
}

int32_t aspf_mvk_capture_and_present(
    uint64_t present_fn_ptr,
    const uint64_t *fns_21,
    uint32_t capture_enabled,
    uint64_t device,
    uint64_t phys_dev,
    uint64_t queue,
    uint32_t queue_family,
    uint64_t swapchain,
    uint32_t image_index,
    uint64_t image,
    uint32_t width,
    uint32_t height,
    uint64_t byte_len,
    uint64_t present_info_va,
    uint8_t *out_pixels,
    uint64_t out_cap,
    int32_t *out_present_rc) {
    if (out_present_rc != NULL) {
        *out_present_rc = ASPF_VK_ERROR_INITIALIZATION_FAILED;
    }
    if (present_fn_ptr == 0u || queue == 0u || present_info_va == 0u || out_present_rc == NULL) {
        return 0;
    }
    pfn_queue_present_t present_fn = NULL;
    LOAD_FN(present_fn, present_fn_ptr);

    aspf_vk_present_info_t info;
    memcpy(&info, (const void *)(uintptr_t)present_info_va, sizeof(info));

    bool consumed_sems = false;
    int32_t cap_ok = 0;
    if (capture_enabled != 0u && out_pixels != NULL && byte_len > 0u && out_cap >= byte_len) {
        cap_ok = capture_image_before_present(
            fns_21, device, phys_dev, queue, queue_family, swapchain, image_index,
            image, width, height, byte_len, &info, out_pixels, &consumed_sems);
    }

    if (consumed_sems) {
        info.wait_semaphore_count = 0u;
        info.p_wait_semaphores = NULL;
        *out_present_rc = present_fn(queue, &info);
    } else {
        *out_present_rc = present_fn(queue, (const void *)(uintptr_t)present_info_va);
    }
    return cap_ok;
}
