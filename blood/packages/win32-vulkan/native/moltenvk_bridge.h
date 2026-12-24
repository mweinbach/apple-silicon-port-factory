/* Clean-room MIT/Apache-2.0 optional POSIX dlopen shim for external Vulkan ICDs
 * (e.g. MoltenVK when PORT_VULKAN_BACKEND=moltenvk or PORT_VULKAN_DYLIB is set).
 * Zero Metal, Cocoa, or Objective-C imports.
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

#endif /* ASPF_MOLTENVK_BRIDGE_H */
