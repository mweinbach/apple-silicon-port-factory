#include "crypt32_apple.h"

#include <limits.h>
#include <stdbool.h>
#include <stddef.h>
#include <string.h>

uint32_t aspf_c32_abi_version(void) {
    return ASPF_C32_ABI_VERSION;
}

#if defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB)

#include <CoreFoundation/CoreFoundation.h>
#include <Security/Security.h>

#define ASPF_C32_VERIFY_FLAGS_MASK (ASPF_C32_VERIFY_SSL | ASPF_C32_VERIFY_ALLOW_NETWORK)

static bool cf_index_fits_u32(uint32_t n) {
    return (uint64_t)n <= (uint64_t)LONG_MAX;
}

static int32_t build_cert_array(
    const uint8_t *const *ders,
    const uint32_t *lens,
    uint32_t count,
    CFMutableArrayRef *out_arr
) {
    if (count == 0u || ders == NULL || lens == NULL || out_arr == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    CFMutableArrayRef arr = CFArrayCreateMutable(
        kCFAllocatorDefault,
        (CFIndex)count,
        &kCFTypeArrayCallBacks
    );
    if (arr == NULL) {
        return ASPF_C32_ERR_NOMEM;
    }

    for (uint32_t i = 0u; i < count; i++) {
        const uint8_t *der = ders[i];
        uint32_t der_len = lens[i];
        if (der == NULL || der_len == 0u || der_len > ASPF_C32_MAX_DER_LEN || !cf_index_fits_u32(der_len)) {
            CFRelease(arr);
            return ASPF_C32_ERR_INVALID;
        }
        CFDataRef data = CFDataCreate(kCFAllocatorDefault, der, (CFIndex)der_len);
        if (data == NULL) {
            CFRelease(arr);
            return ASPF_C32_ERR_NOMEM;
        }
        SecCertificateRef cert = SecCertificateCreateWithData(kCFAllocatorDefault, data);
        CFRelease(data);
        if (cert == NULL) {
            CFRelease(arr);
            return ASPF_C32_ERR_INVALID;
        }
        CFArrayAppendValue(arr, cert);
        CFRelease(cert);
    }

    *out_arr = arr;
    return ASPF_C32_OK;
}

static int32_t verify_chain_impl(
    const uint8_t *const *ders,
    const uint32_t *lens,
    uint32_t count,
    const uint8_t *const *anchors,
    const uint32_t *anchor_lens,
    uint32_t anchor_count,
    const char *hostname,
    uint32_t hostname_len,
    uint32_t anchors_only,
    uint32_t flags,
    uint32_t *out_trusted,
    int32_t *out_osstatus
) {
    if (out_trusted != NULL) {
        *out_trusted = 0u;
    }
    if (out_osstatus != NULL) {
        *out_osstatus = 0;
    }
    if (out_trusted == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    if ((flags & ~ASPF_C32_VERIFY_FLAGS_MASK) != 0u) {
        return ASPF_C32_ERR_INVALID;
    }
    if (count == 0u || count > ASPF_C32_MAX_CHAIN || ders == NULL || lens == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    if (anchor_count > ASPF_C32_MAX_ANCHORS) {
        return ASPF_C32_ERR_INVALID;
    }
    if (anchor_count > 0u && (anchors == NULL || anchor_lens == NULL)) {
        return ASPF_C32_ERR_INVALID;
    }
    if (hostname_len > ASPF_C32_MAX_HOSTNAME || (hostname_len > 0u && hostname == NULL)) {
        return ASPF_C32_ERR_INVALID;
    }
    for (uint32_t i = 0u; i < hostname_len; i++) {
        if (hostname[i] == '\0') {
            return ASPF_C32_ERR_INVALID;
        }
    }

    int32_t rc = ASPF_C32_OK;
    CFMutableArrayRef cert_arr = NULL;
    CFMutableArrayRef anchor_arr = NULL;
    CFArrayRef empty_anchors = NULL;
    CFStringRef host_cf = NULL;
    SecPolicyRef policy = NULL;
    SecTrustRef trust = NULL;
    CFErrorRef eval_err = NULL;

    rc = build_cert_array(ders, lens, count, &cert_arr);
    if (rc != ASPF_C32_OK) {
        goto cleanup;
    }

    if (hostname_len > 0u) {
        host_cf = CFStringCreateWithBytes(
            kCFAllocatorDefault,
            (const UInt8 *)hostname,
            (CFIndex)hostname_len,
            kCFStringEncodingUTF8,
            false
        );
        if (host_cf == NULL) {
            rc = ASPF_C32_ERR_INVALID;
            goto cleanup;
        }
    }

    if ((flags & ASPF_C32_VERIFY_SSL) != 0u || host_cf != NULL) {
        policy = SecPolicyCreateSSL(true, host_cf);
    } else {
        policy = SecPolicyCreateBasicX509();
    }
    if (policy == NULL) {
        rc = ASPF_C32_ERR_NOMEM;
        goto cleanup;
    }

    OSStatus status = SecTrustCreateWithCertificates(cert_arr, policy, &trust);
    if (status != errSecSuccess || trust == NULL) {
        rc = ASPF_C32_ERR_INTERNAL;
        goto cleanup;
    }

    if (anchor_count > 0u) {
        rc = build_cert_array(anchors, anchor_lens, anchor_count, &anchor_arr);
        if (rc != ASPF_C32_OK) {
            goto cleanup;
        }
        status = SecTrustSetAnchorCertificates(trust, anchor_arr);
        if (status != errSecSuccess) {
            rc = ASPF_C32_ERR_INTERNAL;
            goto cleanup;
        }
        status = SecTrustSetAnchorCertificatesOnly(trust, anchors_only != 0u);
        if (status != errSecSuccess) {
            rc = ASPF_C32_ERR_INTERNAL;
            goto cleanup;
        }
    } else if (anchors_only != 0u) {
        empty_anchors = CFArrayCreate(kCFAllocatorDefault, NULL, 0, &kCFTypeArrayCallBacks);
        if (empty_anchors == NULL) {
            rc = ASPF_C32_ERR_NOMEM;
            goto cleanup;
        }
        status = SecTrustSetAnchorCertificates(trust, empty_anchors);
        if (status != errSecSuccess) {
            rc = ASPF_C32_ERR_INTERNAL;
            goto cleanup;
        }
        status = SecTrustSetAnchorCertificatesOnly(trust, true);
        if (status != errSecSuccess) {
            rc = ASPF_C32_ERR_INTERNAL;
            goto cleanup;
        }
    } else {
        status = SecTrustSetAnchorCertificatesOnly(trust, false);
        if (status != errSecSuccess) {
            rc = ASPF_C32_ERR_INTERNAL;
            goto cleanup;
        }
    }

    bool allow_network = (flags & ASPF_C32_VERIFY_ALLOW_NETWORK) != 0u;
    status = SecTrustSetNetworkFetchAllowed(trust, allow_network);
    if (status != errSecSuccess) {
        rc = ASPF_C32_ERR_INTERNAL;
        goto cleanup;
    }

    bool trusted = SecTrustEvaluateWithError(trust, &eval_err);
    *out_trusted = trusted ? 1u : 0u;
    if (out_osstatus != NULL) {
        if (eval_err != NULL) {
            CFIndex code = CFErrorGetCode(eval_err);
            if (code < (CFIndex)INT32_MIN) {
                *out_osstatus = INT32_MIN;
            } else if (code > (CFIndex)INT32_MAX) {
                *out_osstatus = INT32_MAX;
            } else {
                *out_osstatus = (int32_t)code;
            }
        } else {
            *out_osstatus = 0;
        }
    }
    rc = ASPF_C32_OK;

cleanup:
    if (eval_err != NULL) {
        CFRelease(eval_err);
    }
    if (trust != NULL) {
        CFRelease(trust);
    }
    if (policy != NULL) {
        CFRelease(policy);
    }
    if (host_cf != NULL) {
        CFRelease(host_cf);
    }
    if (empty_anchors != NULL) {
        CFRelease(empty_anchors);
    }
    if (anchor_arr != NULL) {
        CFRelease(anchor_arr);
    }
    if (cert_arr != NULL) {
        CFRelease(cert_arr);
    }
    return rc;
}

static int32_t unpack_flat_blob(
    const uint8_t *blob,
    uint32_t blob_len,
    const uint32_t *lens,
    uint32_t count,
    uint32_t max_count,
    const uint8_t **out_ptrs
) {
    if (count > max_count) {
        return ASPF_C32_ERR_INVALID;
    }
    if (count == 0u) {
        return (blob_len == 0u) ? ASPF_C32_OK : ASPF_C32_ERR_INVALID;
    }
    if (blob == NULL || lens == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    uint32_t off = 0u;
    for (uint32_t i = 0u; i < count; i++) {
        uint32_t len = lens[i];
        if (len == 0u || len > ASPF_C32_MAX_DER_LEN || len > (blob_len - off)) {
            return ASPF_C32_ERR_INVALID;
        }
        out_ptrs[i] = blob + off;
        off += len;
    }
    return (off == blob_len) ? ASPF_C32_OK : ASPF_C32_ERR_INVALID;
}

int32_t aspf_c32_cert_validate_and_info(
    const uint8_t *der,
    uint32_t der_len,
    char *subj_buf,
    uint32_t subj_cap,
    uint32_t *subj_len,
    uint8_t *serial_buf,
    uint32_t serial_cap,
    uint32_t *serial_len
) {
    if (subj_len != NULL) {
        *subj_len = 0u;
    }
    if (serial_len != NULL) {
        *serial_len = 0u;
    }
    if (der == NULL || der_len == 0u || der_len > ASPF_C32_MAX_DER_LEN || !cf_index_fits_u32(der_len)) {
        return ASPF_C32_ERR_INVALID;
    }
    if ((subj_cap > 0u && subj_buf == NULL) || (serial_cap > 0u && serial_buf == NULL)) {
        return ASPF_C32_ERR_INVALID;
    }

    int32_t rc = ASPF_C32_OK;
    bool too_small = false;
    CFDataRef cf_data = NULL;
    SecCertificateRef cert = NULL;
    CFStringRef summary = NULL;
    CFDataRef serial_data = NULL;
    CFErrorRef serial_err = NULL;

    cf_data = CFDataCreate(kCFAllocatorDefault, der, (CFIndex)der_len);
    if (cf_data == NULL) {
        rc = ASPF_C32_ERR_NOMEM;
        goto cleanup;
    }
    cert = SecCertificateCreateWithData(kCFAllocatorDefault, cf_data);
    if (cert == NULL) {
        rc = ASPF_C32_ERR_INVALID;
        goto cleanup;
    }

    if (subj_len != NULL || subj_buf != NULL) {
        uint32_t subj_needed = 0u;
        summary = SecCertificateCopySubjectSummary(cert);
        if (summary != NULL) {
            CFIndex char_len = CFStringGetLength(summary);
            if (char_len > 0) {
                CFIndex used = 0;
                CFIndex converted = CFStringGetBytes(
                    summary,
                    CFRangeMake(0, char_len),
                    kCFStringEncodingUTF8,
                    0,
                    false,
                    NULL,
                    0,
                    &used
                );
                if (converted != char_len || used < 0 || (uint64_t)used > (uint64_t)UINT32_MAX) {
                    rc = ASPF_C32_ERR_INTERNAL;
                    goto cleanup;
                }
                subj_needed = (uint32_t)used;
                if (subj_buf != NULL && subj_cap >= subj_needed) {
                    CFIndex written = 0;
                    converted = CFStringGetBytes(
                        summary,
                        CFRangeMake(0, char_len),
                        kCFStringEncodingUTF8,
                        0,
                        false,
                        (UInt8 *)subj_buf,
                        (CFIndex)subj_cap,
                        &written
                    );
                    if (converted != char_len || written != used) {
                        rc = ASPF_C32_ERR_INTERNAL;
                        goto cleanup;
                    }
                } else {
                    too_small = true;
                }
            }
        }
        if (subj_len != NULL) {
            *subj_len = subj_needed;
        }
    }

    if (serial_len != NULL || serial_buf != NULL) {
        uint32_t serial_needed = 0u;
        serial_data = SecCertificateCopySerialNumberData(cert, &serial_err);
        if (serial_err != NULL) {
            rc = ASPF_C32_ERR_INVALID;
            goto cleanup;
        }
        if (serial_data != NULL) {
            CFIndex slen = CFDataGetLength(serial_data);
            if (slen < 0 || (uint64_t)slen > (uint64_t)UINT32_MAX) {
                rc = ASPF_C32_ERR_INTERNAL;
                goto cleanup;
            }
            serial_needed = (uint32_t)slen;
            if (serial_needed > 0u) {
                if (serial_buf != NULL && serial_cap >= serial_needed) {
                    const UInt8 *ptr = CFDataGetBytePtr(serial_data);
                    if (ptr == NULL) {
                        rc = ASPF_C32_ERR_INTERNAL;
                        goto cleanup;
                    }
                    memcpy(serial_buf, ptr, (size_t)serial_needed);
                } else {
                    too_small = true;
                }
            }
        }
        if (serial_len != NULL) {
            *serial_len = serial_needed;
        }
    }

    rc = too_small ? ASPF_C32_ERR_BUFFER_TOO_SMALL : ASPF_C32_OK;

cleanup:
    if (serial_err != NULL) {
        CFRelease(serial_err);
    }
    if (serial_data != NULL) {
        CFRelease(serial_data);
    }
    if (summary != NULL) {
        CFRelease(summary);
    }
    if (cert != NULL) {
        CFRelease(cert);
    }
    if (cf_data != NULL) {
        CFRelease(cf_data);
    }
    return rc;
}

int32_t aspf_c32_verify_chain(
    const uint8_t *const *ders,
    const uint32_t *lens,
    uint32_t count,
    const uint8_t *const *anchors,
    const uint32_t *anchor_lens,
    uint32_t anchor_count,
    const char *hostname,
    uint32_t hostname_len,
    uint32_t anchors_only,
    uint32_t *out_trusted
) {
    uint32_t flags = (hostname_len > 0u) ? ASPF_C32_VERIFY_SSL : 0u;
    return verify_chain_impl(
        ders,
        lens,
        count,
        anchors,
        anchor_lens,
        anchor_count,
        hostname,
        hostname_len,
        anchors_only,
        flags,
        out_trusted,
        NULL
    );
}

int32_t aspf_c32_verify_chain_flat(
    const uint8_t *certs_blob,
    uint32_t certs_blob_len,
    const uint32_t *cert_lens,
    uint32_t cert_count,
    const uint8_t *anchors_blob,
    uint32_t anchors_blob_len,
    const uint32_t *anchor_lens,
    uint32_t anchor_count,
    const char *hostname,
    uint32_t hostname_len,
    uint32_t anchors_only,
    uint32_t flags,
    uint32_t *out_trusted,
    int32_t *out_osstatus
) {
    if (out_trusted != NULL) {
        *out_trusted = 0u;
    }
    if (out_osstatus != NULL) {
        *out_osstatus = 0;
    }
    if (cert_count == 0u || cert_count > ASPF_C32_MAX_CHAIN) {
        return ASPF_C32_ERR_INVALID;
    }
    const uint8_t *cert_ptrs[ASPF_C32_MAX_CHAIN];
    const uint8_t *anchor_ptrs[ASPF_C32_MAX_ANCHORS];

    int32_t rc = unpack_flat_blob(
        certs_blob,
        certs_blob_len,
        cert_lens,
        cert_count,
        ASPF_C32_MAX_CHAIN,
        cert_ptrs
    );
    if (rc != ASPF_C32_OK) {
        return rc;
    }
    rc = unpack_flat_blob(
        anchors_blob,
        anchors_blob_len,
        anchor_lens,
        anchor_count,
        ASPF_C32_MAX_ANCHORS,
        anchor_ptrs
    );
    if (rc != ASPF_C32_OK) {
        return rc;
    }

    return verify_chain_impl(
        cert_ptrs,
        cert_lens,
        cert_count,
        (anchor_count > 0u) ? anchor_ptrs : NULL,
        (anchor_count > 0u) ? anchor_lens : NULL,
        anchor_count,
        hostname,
        hostname_len,
        anchors_only,
        flags,
        out_trusted,
        out_osstatus
    );
}

#else /* !defined(__APPLE__) || defined(ASPF_C32_FORCE_STUB) */

int32_t aspf_c32_cert_validate_and_info(
    const uint8_t *der,
    uint32_t der_len,
    char *subj_buf,
    uint32_t subj_cap,
    uint32_t *subj_len,
    uint8_t *serial_buf,
    uint32_t serial_cap,
    uint32_t *serial_len
) {
    (void)der;
    (void)der_len;
    (void)subj_buf;
    (void)subj_cap;
    (void)serial_buf;
    (void)serial_cap;
    if (subj_len != NULL) {
        *subj_len = 0u;
    }
    if (serial_len != NULL) {
        *serial_len = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_verify_chain(
    const uint8_t *const *ders,
    const uint32_t *lens,
    uint32_t count,
    const uint8_t *const *anchors,
    const uint32_t *anchor_lens,
    uint32_t anchor_count,
    const char *hostname,
    uint32_t hostname_len,
    uint32_t anchors_only,
    uint32_t *out_trusted
) {
    (void)ders;
    (void)lens;
    (void)count;
    (void)anchors;
    (void)anchor_lens;
    (void)anchor_count;
    (void)hostname;
    (void)hostname_len;
    (void)anchors_only;
    if (out_trusted != NULL) {
        *out_trusted = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_verify_chain_flat(
    const uint8_t *certs_blob,
    uint32_t certs_blob_len,
    const uint32_t *cert_lens,
    uint32_t cert_count,
    const uint8_t *anchors_blob,
    uint32_t anchors_blob_len,
    const uint32_t *anchor_lens,
    uint32_t anchor_count,
    const char *hostname,
    uint32_t hostname_len,
    uint32_t anchors_only,
    uint32_t flags,
    uint32_t *out_trusted,
    int32_t *out_osstatus
) {
    (void)certs_blob;
    (void)certs_blob_len;
    (void)cert_lens;
    (void)cert_count;
    (void)anchors_blob;
    (void)anchors_blob_len;
    (void)anchor_lens;
    (void)anchor_count;
    (void)hostname;
    (void)hostname_len;
    (void)anchors_only;
    (void)flags;
    if (out_trusted != NULL) {
        *out_trusted = 0u;
    }
    if (out_osstatus != NULL) {
        *out_osstatus = 0;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

#endif /* defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB) */
