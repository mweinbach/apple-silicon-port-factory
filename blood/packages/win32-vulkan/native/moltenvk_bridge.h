/* SPDX-License-Identifier: MIT OR Apache-2.0
 * Optional POSIX dlopen shim for external Vulkan ICDs
 * (e.g. MoltenVK when PORT_VULKAN_BACKEND=moltenvk or PORT_VULKAN_DYLIB is set).
 * Zero Metal or Cocoa imports; Apple libobjc message dispatch is used only to
 * inspect/restore CAMetalLayer.drawableSize after swapchain recreation.
 */
#ifndef ASPF_MOLTENVK_BRIDGE_H
#define ASPF_MOLTENVK_BRIDGE_H

#include <stdint.h>

uint64_t aspf_mvk_dlopen(
    const uint8_t *path_bytes,
    uint64_t path_len,
    uint8_t *err_buf,
    uint64_t err_cap,
    uint64_t *out_err_len);

int32_t aspf_mvk_dlclose(uint64_t raw_handle);

uint64_t aspf_mvk_dlsym(
    uint64_t raw_handle,
    const uint8_t *name_bytes,
    uint64_t name_len);

uint64_t aspf_mvk_get_instance_proc_addr(
    uint64_t raw_handle,
    uint64_t instance,
    const uint8_t *name_bytes,
    uint64_t name_len);

uint64_t aspf_mvk_get_device_proc_addr(
    uint64_t raw_handle,
    uint64_t device,
    const uint8_t *name_bytes,
    uint64_t name_len);

uint64_t aspf_mvk_call_gdpa_fn(
    uint64_t gdpa_fn_ptr,
    uint64_t device,
    const uint8_t *name_bytes,
    uint64_t name_len);

/* Generic AAPCS64 integer/pointer call forwarders for 0..=8 register args. */
uint64_t aspf_mvk_call_u64(
    uint64_t fn_ptr,
    uint32_t argc,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7);

void aspf_mvk_call_void(
    uint64_t fn_ptr,
    uint32_t argc,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7);

/* Win64->AAPCS64 scalar float command-buffer forwarders (n_floats in 1..=3). */
void aspf_mvk_call_cmd_f32(
    uint64_t fn_ptr,
    uint64_t cmd_buf,
    uint32_t n_floats,
    uint32_t f0_bits,
    uint32_t f1_bits,
    uint32_t f2_bits);

/* Exact Darwin ARM64 stack-ABI forwarders for the two >8-arg Vulkan commands. */
void aspf_mvk_call_pipeline_barrier(
    uint64_t fn_ptr,
    uint64_t cmd_buf,
    uint32_t src_stage_mask,
    uint32_t dst_stage_mask,
    uint32_t dependency_flags,
    uint32_t memory_barrier_count,
    uint64_t p_memory_barriers,
    uint32_t buffer_memory_barrier_count,
    uint64_t p_buffer_memory_barriers,
    uint32_t image_memory_barrier_count,
    uint64_t p_image_memory_barriers);

void aspf_mvk_call_wait_events(
    uint64_t fn_ptr,
    uint64_t cmd_buf,
    uint32_t event_count,
    uint64_t p_events,
    uint32_t src_stage_mask,
    uint32_t dst_stage_mask,
    uint32_t memory_barrier_count,
    uint64_t p_memory_barriers,
    uint32_t buffer_memory_barrier_count,
    uint64_t p_buffer_memory_barriers,
    uint32_t image_memory_barrier_count,
    uint64_t p_image_memory_barriers);

/* Instance/device extension probes and rewritten create helpers (NULL allocator). */
int32_t aspf_mvk_probe_instance_caps(
    uint64_t enum_fn_ptr,
    uint32_t *out_metal_surface,
    uint32_t *out_macos_surface,
    uint32_t *out_portability_enum);

int32_t aspf_mvk_enum_inst_exts_win32(
    uint64_t enum_fn_ptr,
    uint64_t layer_name_va,
    uint64_t count_va,
    uint64_t props_va);

int32_t aspf_mvk_has_device_ext(
    uint64_t enum_fn_ptr,
    uint64_t phys_dev,
    const uint8_t *name_bytes,
    uint64_t name_len);

int32_t aspf_mvk_create_instance(
    uint64_t create_fn_ptr,
    uint64_t guest_ci_va,
    uint32_t new_flags,
    const uint8_t *exts_buf,
    uint64_t exts_len,
    uint32_t ext_count,
    uint64_t *out_instance);

int32_t aspf_mvk_create_device(
    uint64_t create_fn_ptr,
    uint64_t phys_dev,
    uint64_t guest_ci_va,
    const uint8_t *exts_buf,
    uint64_t exts_len,
    uint32_t ext_count,
    uint64_t *out_device);

int32_t aspf_mvk_create_metal_surface(
    uint64_t create_fn_ptr,
    uint64_t instance,
    uint32_t stype,
    uint64_t layer_ptr,
    uint64_t *out_surface);

/* Host-only MoltenVK ABI and optional portSetShaderMetadataMVK1 helpers. */
int32_t aspf_mvk_same_image(uint64_t addr_a, uint64_t addr_b);

int32_t aspf_mvk_query_driver_abi(
    uint64_t raw_handle,
    uint32_t *out_major,
    uint32_t *out_minor,
    uint32_t *out_patch,
    uint32_t *out_metadata_version,
    uint32_t *out_flip_y,
    uint32_t *out_argument_buffers);

int32_t aspf_mvk_set_workgroup_size(
    uint64_t raw_handle,
    uint64_t shader_module,
    uint32_t x,
    uint32_t y,
    uint32_t z);

int32_t aspf_mvk_set_shader_metadata_v1(
    uint64_t raw_handle,
    uint64_t shader_module,
    const uint32_t *words,
    uint64_t word_count,
    const uint8_t *entry_bytes,
    uint64_t entry_len,
    const uint32_t *bindings_flat5,
    uint64_t binding_count,
    uint32_t stage,
    uint32_t attribute_mask,
    uint32_t sizes_buffer,
    uint32_t flip_y,
    uint32_t argument_buffers,
    int32_t *out_vk_result);

/* Host-side shadow shader-module and single-call patched pipeline-batch helpers.
 * Each patch row in patches_flat7 has 7 uint64_t values:
 *   [pipeline_index, stage_index, flags, new_module, name_off, words_off, words_bytes]
 * where flags bits are:
 *   1 = replace stage.module with new_module
 *   2 = replace stage.pName with NUL-terminated string at blob_bytes + name_off
 *   4 = replace stage.pNext with inline VkShaderModuleCreateInfo copied from
 *       blob_bytes[words_off .. words_off + words_bytes]
 *   8 = clear stage.pNext and stage.pSpecializationInfo to NULL
 */
int32_t aspf_mvk_create_shader_module(
    uint64_t create_fn_ptr,
    uint64_t device,
    const uint32_t *words,
    uint64_t code_size_bytes,
    uint64_t *out_module);

int32_t aspf_mvk_create_compute_pipelines(
    uint64_t create_fn_ptr,
    uint64_t device,
    uint64_t pipeline_cache,
    uint32_t count,
    uint64_t guest_infos_va,
    const uint64_t *patches_flat7,
    uint64_t patch_count,
    const uint8_t *blob_bytes,
    uint64_t blob_len,
    uint64_t *out_pipelines);

int32_t aspf_mvk_create_graphics_pipelines(
    uint64_t create_fn_ptr,
    uint64_t device,
    uint64_t pipeline_cache,
    uint32_t count,
    uint64_t guest_infos_va,
    const uint64_t *patches_flat7,
    uint64_t patch_count,
    const uint8_t *blob_bytes,
    uint64_t blob_len,
    uint64_t *out_pipelines);

/* Pre-present pure-Vulkan swapchain image readback + vkQueuePresentKHR forwarder.
 * fns_21 order: [get_mem_props, create_buf, destroy_buf, get_buf_reqs, alloc_mem,
 * free_mem, bind_buf_mem, map_mem, unmap_mem, create_pool, destroy_pool, alloc_cmd,
 * begin_cmd, end_cmd, cmd_barrier, cmd_copy, create_fence, destroy_fence,
 * wait_fences, queue_submit, get_swapchain_images].
 * Returns 1 iff capture succeeded; always writes *out_present_rc when args valid.
 */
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
    int32_t *out_present_rc);

/* Sealed Vulkan package driver verification and pre-dlopen env pinning. */
int32_t aspf_mvk_symbol_path(
    uint64_t raw_handle,
    const uint8_t *sym_bytes,
    uint64_t sym_len,
    uint8_t *out_path,
    uint64_t out_cap,
    uint64_t *out_len);

/* Returns 0 on success (*out_present 0/1, *out_version), -2 if portSealedUtilitiesMVK1
 * resolves outside the same loaded dylib image, -1 on invalid handle. */
int32_t aspf_mvk_query_sealed_utilities_v1(
    uint64_t raw_handle,
    uint32_t *out_present,
    uint32_t *out_version);

int32_t aspf_mvk_setenv(
    const uint8_t *name_bytes,
    uint64_t name_len,
    const uint8_t *val_bytes,
    uint64_t val_len);

int32_t aspf_mvk_unsetenv(
    const uint8_t *name_bytes,
    uint64_t name_len);

/* Read/write CAMetalLayer.drawableSize (in pixels) via libobjc message dispatch
 * on Apple platforms (returns 1 on success, 0 on no-op/unsupported/invalid). */
int32_t aspf_mvk_get_layer_drawable_size(
    uint64_t layer_raw,
    double *out_w,
    double *out_h);

int32_t aspf_mvk_set_layer_drawable_size(
    uint64_t layer_raw,
    double width,
    double height);

#endif /* ASPF_MOLTENVK_BRIDGE_H */
