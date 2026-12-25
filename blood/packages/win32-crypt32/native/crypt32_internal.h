#ifndef ASPF_CRYPT32_INTERNAL_H
#define ASPF_CRYPT32_INTERNAL_H

#include "crypt32_apple.h"

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#if defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB)
#include <CoreFoundation/CoreFoundation.h>

#define ASPF_C32_HIDDEN __attribute__((visibility("hidden")))

ASPF_C32_HIDDEN extern const uint8_t aspf_c32_priv_empty_byte;

ASPF_C32_HIDDEN bool aspf_c32_priv_cf_index_fits_u32(uint32_t n);
ASPF_C32_HIDDEN void aspf_c32_priv_secure_zero(void *ptr, size_t len);
ASPF_C32_HIDDEN int32_t aspf_c32_priv_copy_cfdata_out(
    CFDataRef data,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);
ASPF_C32_HIDDEN int32_t aspf_c32_priv_build_cert_array(
    const uint8_t *const *ders,
    const uint32_t *lens,
    uint32_t count,
    CFMutableArrayRef *out_arr
);
ASPF_C32_HIDDEN int32_t aspf_c32_priv_unpack_flat_blob(
    const uint8_t *blob,
    uint32_t blob_len,
    const uint32_t *lens,
    uint32_t count,
    uint32_t max_count,
    const uint8_t **out_ptrs
);

#endif /* defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB) */

#endif /* ASPF_CRYPT32_INTERNAL_H */
