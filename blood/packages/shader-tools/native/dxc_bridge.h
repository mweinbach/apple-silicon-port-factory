/* SPDX-License-Identifier: MIT OR Apache-2.0
 * Optional POSIX dlopen shim for runtime libdxcompiler.dylib (IDxcCompiler3)
 * HLSL compilation fallback when explicitly configured via host config.
 * Disabled on iOS and never invoked unless a caller opens a dylib path.
 * Zero Metal, Cocoa, or Objective-C imports.
 */
#ifndef ASPF_DXC_BRIDGE_H
#define ASPF_DXC_BRIDGE_H

#include <stdint.h>

uint64_t aspf_dxc_dlopen(
    const uint8_t *path_bytes,
    uint64_t path_len,
    uint8_t *err_buf,
    uint64_t err_cap,
    uint64_t *out_err_len);

int32_t aspf_dxc_dlclose(uint64_t raw_handle);

/* Compile UTF-8 HLSL source using IDxcCompiler3::Compile.
 * `args_buf` holds `arg_count` consecutive NUL-terminated UTF-8 strings.
 * Returns:
 *   0  -> IDxcCompiler3::Compile returned S_OK (check *out_compile_hr >= 0).
 *   -1 -> invalid arguments, bad handle, or DxcCreateInstance/Compile failure
 *         (optional UTF-8 message written to *out_diag_ptr).
 * Caller must release any non-zero *out_bc_ptr and *out_diag_ptr via
 * `aspf_dxc_take_buf`.
 */
int32_t aspf_dxc_compile_utf8(
    uint64_t raw_handle,
    const uint8_t *source_bytes,
    uint64_t source_len,
    const uint8_t *args_buf,
    uint64_t args_len,
    uint32_t arg_count,
    int32_t *out_compile_hr,
    uint64_t *out_bc_ptr,
    uint64_t *out_bc_len,
    uint64_t *out_diag_ptr,
    uint64_t *out_diag_len);

/* Copy up to `dst_cap` bytes from a heap buffer returned by
 * `aspf_dxc_compile_utf8` into `dst` (if non-NULL and dst_cap > 0) and free it.
 */
uint64_t aspf_dxc_take_buf(
    uint64_t buf_ptr,
    uint64_t buf_len,
    uint8_t *dst,
    uint64_t dst_cap);

#endif /* ASPF_DXC_BRIDGE_H */
