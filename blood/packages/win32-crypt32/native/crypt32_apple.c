/*
 * Clean-room MIT/Apache-2.0 C11 shim for `win32_crypt32` (and Schannel TLS
 * backing used by `win32_crypt_extra`).
 *
 * Delegates all cryptography, X.509 parsing, trust evaluation, CMS decoding,
 * in-memory PKCS#12 extraction, and TLS 1.0-1.2 framing strictly to Apple OS
 * frameworks (`Security.framework`, `CoreFoundation`, and `CommonCrypto`).
 */

#define __STDC_WANT_LIB_EXT1__ 1
#ifdef __APPLE__
#define _DARWIN_C_SOURCE 1
#endif

#include "crypt32_apple.h"

#include <limits.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

uint32_t aspf_c32_abi_version(void) {
    return ASPF_C32_ABI_VERSION;
}

#if defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB)

#include <TargetConditionals.h>
#include <CommonCrypto/CommonDigest.h>
#include <CoreFoundation/CoreFoundation.h>
#if TARGET_OS_OSX
#include <Security/CMSDecoder.h>
#endif
#include <Security/SecRandom.h>
#include <Security/Security.h>
#include <pthread.h>

#define ASPF_C32_VERIFY_FLAGS_MASK (ASPF_C32_VERIFY_SSL | ASPF_C32_VERIFY_ALLOW_NETWORK)

static const uint8_t g_empty_byte = 0u;

static bool cf_index_fits_u32(uint32_t n) {
    return (uint64_t)n <= (uint64_t)LONG_MAX;
}

static void c32_secure_zero(void *ptr, size_t len) {
    if (ptr == NULL || len == 0u) {
        return;
    }
    uint8_t *p = (uint8_t *)ptr;
    size_t rem = len;
    while (rem > 0u) {
        size_t chunk = (rem > (size_t)RSIZE_MAX) ? (size_t)RSIZE_MAX : rem;
        (void)memset_s(p, chunk, 0, chunk);
        p += chunk;
        rem -= chunk;
    }
}

#if TARGET_OS_OSX
static int32_t copy_cfdata_out(
    CFDataRef data,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_len = 0u;
    if (data == NULL) {
        return ASPF_C32_OK;
    }
    CFIndex len = CFDataGetLength(data);
    if (len < 0 || (uint64_t)len > (uint64_t)UINT32_MAX) {
        return ASPF_C32_ERR_INTERNAL;
    }
    uint32_t needed = (uint32_t)len;
    *out_len = needed;
    if (needed == 0u) {
        return ASPF_C32_OK;
    }
    if (out_buf == NULL || out_cap < needed) {
        return ASPF_C32_ERR_BUFFER_TOO_SMALL;
    }
    const UInt8 *ptr = CFDataGetBytePtr(data);
    if (ptr == NULL) {
        return ASPF_C32_ERR_INTERNAL;
    }
    memcpy(out_buf, ptr, (size_t)needed);
    return ASPF_C32_OK;
}
#endif /* TARGET_OS_OSX */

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

/* -------------------------------------------------------------------------
 * One-shot digests via Apple CommonCrypto (`CERT_*_HASH_PROP_ID`)
 * ------------------------------------------------------------------------- */

int32_t aspf_c32_hash(
    uint32_t alg,
    const uint8_t *data,
    uint32_t data_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_len = 0u;
    if (data_len > ASPF_C32_MAX_HASH_LEN || (data_len > 0u && data == NULL)) {
        return ASPF_C32_ERR_INVALID;
    }
    const uint8_t *src = (data_len > 0u) ? data : &g_empty_byte;

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    switch (alg) {
        case ASPF_C32_HASH_MD5:
            *out_len = (uint32_t)CC_MD5_DIGEST_LENGTH;
            if (out_buf == NULL || out_cap < (uint32_t)CC_MD5_DIGEST_LENGTH) {
                return ASPF_C32_ERR_BUFFER_TOO_SMALL;
            }
            (void)CC_MD5(src, (CC_LONG)data_len, out_buf);
            return ASPF_C32_OK;
        case ASPF_C32_HASH_SHA1:
            *out_len = (uint32_t)CC_SHA1_DIGEST_LENGTH;
            if (out_buf == NULL || out_cap < (uint32_t)CC_SHA1_DIGEST_LENGTH) {
                return ASPF_C32_ERR_BUFFER_TOO_SMALL;
            }
            (void)CC_SHA1(src, (CC_LONG)data_len, out_buf);
            return ASPF_C32_OK;
        case ASPF_C32_HASH_SHA256:
            *out_len = (uint32_t)CC_SHA256_DIGEST_LENGTH;
            if (out_buf == NULL || out_cap < (uint32_t)CC_SHA256_DIGEST_LENGTH) {
                return ASPF_C32_ERR_BUFFER_TOO_SMALL;
            }
            (void)CC_SHA256(src, (CC_LONG)data_len, out_buf);
            return ASPF_C32_OK;
        default:
            return ASPF_C32_ERR_UNSUPPORTED;
    }
#pragma clang diagnostic pop
}

/* -------------------------------------------------------------------------
 * Stateless CMS/PKCS#7 helpers via Apple `CMSDecoder` (macOS only; the iOS
 * Security SDK does not ship `CMSDecoder.h`).
 * ------------------------------------------------------------------------- */

#if TARGET_OS_OSX

static int32_t open_cms_decoder(const uint8_t *der, uint32_t der_len, CMSDecoderRef *out_dec) {
    if (out_dec == NULL || der == NULL || der_len == 0u || der_len > ASPF_C32_MAX_CMS_LEN) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_dec = NULL;
    CMSDecoderRef dec = NULL;
    OSStatus st = CMSDecoderCreate(&dec);
    if (st != errSecSuccess || dec == NULL) {
        return ASPF_C32_ERR_NOMEM;
    }
    st = CMSDecoderUpdateMessage(dec, der, (size_t)der_len);
    if (st != errSecSuccess) {
        CFRelease(dec);
        return ASPF_C32_ERR_INVALID;
    }
    st = CMSDecoderFinalizeMessage(dec);
    if (st != errSecSuccess) {
        CFRelease(dec);
        return ASPF_C32_ERR_INVALID;
    }
    *out_dec = dec;
    return ASPF_C32_OK;
}

int32_t aspf_c32_cms_inspect(
    const uint8_t *der,
    uint32_t der_len,
    uint32_t *out_num_signers,
    uint32_t *out_num_certs,
    uint32_t *out_has_content
) {
    if (out_num_signers != NULL) {
        *out_num_signers = 0u;
    }
    if (out_num_certs != NULL) {
        *out_num_certs = 0u;
    }
    if (out_has_content != NULL) {
        *out_has_content = 0u;
    }
    CMSDecoderRef dec = NULL;
    int32_t rc = open_cms_decoder(der, der_len, &dec);
    if (rc != ASPF_C32_OK) {
        return rc;
    }
    size_t num_signers = 0u;
    if (CMSDecoderGetNumSigners(dec, &num_signers) == errSecSuccess && out_num_signers != NULL) {
        *out_num_signers = (num_signers > (size_t)UINT32_MAX) ? UINT32_MAX : (uint32_t)num_signers;
    }
    CFArrayRef certs = NULL;
    if (CMSDecoderCopyAllCerts(dec, &certs) == errSecSuccess && certs != NULL) {
        CFIndex cnt = CFArrayGetCount(certs);
        if (cnt > 0 && out_num_certs != NULL) {
            *out_num_certs = ((uint64_t)cnt > (uint64_t)UINT32_MAX) ? UINT32_MAX : (uint32_t)cnt;
        }
        CFRelease(certs);
    }
    CFDataRef content = NULL;
    if (CMSDecoderCopyContent(dec, &content) == errSecSuccess && content != NULL) {
        if (out_has_content != NULL) {
            *out_has_content = 1u;
        }
        CFRelease(content);
    }
    CFRelease(dec);
    return ASPF_C32_OK;
}

int32_t aspf_c32_cms_copy_content(
    const uint8_t *der,
    uint32_t der_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_len = 0u;
    CMSDecoderRef dec = NULL;
    int32_t rc = open_cms_decoder(der, der_len, &dec);
    if (rc != ASPF_C32_OK) {
        return rc;
    }
    CFDataRef content = NULL;
    OSStatus st = CMSDecoderCopyContent(dec, &content);
    CFRelease(dec);
    if (st != errSecSuccess || content == NULL) {
        if (content != NULL) {
            CFRelease(content);
        }
        return ASPF_C32_ERR_NOT_FOUND;
    }
    rc = copy_cfdata_out(content, out_buf, out_cap, out_len);
    CFRelease(content);
    return rc;
}

int32_t aspf_c32_cms_copy_cert(
    const uint8_t *der,
    uint32_t der_len,
    uint32_t cert_index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_len = 0u;
    CMSDecoderRef dec = NULL;
    int32_t rc = open_cms_decoder(der, der_len, &dec);
    if (rc != ASPF_C32_OK) {
        return rc;
    }
    CFArrayRef certs = NULL;
    OSStatus st = CMSDecoderCopyAllCerts(dec, &certs);
    CFRelease(dec);
    if (st != errSecSuccess || certs == NULL) {
        if (certs != NULL) {
            CFRelease(certs);
        }
        return ASPF_C32_ERR_NOT_FOUND;
    }
    CFIndex cnt = CFArrayGetCount(certs);
    if (cnt <= 0 || (uint64_t)cert_index >= (uint64_t)cnt) {
        CFRelease(certs);
        return ASPF_C32_ERR_NOT_FOUND;
    }
    SecCertificateRef cert = (SecCertificateRef)CFArrayGetValueAtIndex(certs, (CFIndex)cert_index);
    if (cert == NULL) {
        CFRelease(certs);
        return ASPF_C32_ERR_INTERNAL;
    }
    CFDataRef cdata = SecCertificateCopyData(cert);
    CFRelease(certs);
    if (cdata == NULL) {
        return ASPF_C32_ERR_INTERNAL;
    }
    rc = copy_cfdata_out(cdata, out_buf, out_cap, out_len);
    CFRelease(cdata);
    return rc;
}

#else /* !TARGET_OS_OSX */

int32_t aspf_c32_cms_inspect(
    const uint8_t *der,
    uint32_t der_len,
    uint32_t *out_num_signers,
    uint32_t *out_num_certs,
    uint32_t *out_has_content
) {
    (void)der;
    (void)der_len;
    if (out_num_signers != NULL) {
        *out_num_signers = 0u;
    }
    if (out_num_certs != NULL) {
        *out_num_certs = 0u;
    }
    if (out_has_content != NULL) {
        *out_has_content = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_copy_content(
    const uint8_t *der,
    uint32_t der_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)der;
    (void)der_len;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_copy_cert(
    const uint8_t *der,
    uint32_t der_len,
    uint32_t cert_index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)der;
    (void)der_len;
    (void)cert_index;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

#endif /* TARGET_OS_OSX */

/* -------------------------------------------------------------------------
 * In-memory PKCS#12/PFX certificate extraction (never touches host Keychain)
 * ------------------------------------------------------------------------- */

static bool cfarray_append_unique_cert(CFMutableArrayRef dst, SecCertificateRef cert) {
    if (dst == NULL || cert == NULL) {
        return false;
    }
    CFDataRef cdata = SecCertificateCopyData(cert);
    if (cdata == NULL) {
        return false;
    }
    CFIndex cnt = CFArrayGetCount(dst);
    bool dup = false;
    for (CFIndex i = 0; i < cnt; i++) {
        CFDataRef existing = (CFDataRef)CFArrayGetValueAtIndex(dst, i);
        if (existing != NULL && CFEqual(existing, cdata)) {
            dup = true;
            break;
        }
    }
    if (!dup) {
        CFArrayAppendValue(dst, cdata);
    }
    CFRelease(cdata);
    return true;
}

int32_t aspf_c32_pfx_extract_certs(
    const uint8_t *pfx,
    uint32_t pfx_len,
    const uint8_t *pass_utf8,
    uint32_t pass_len,
    uint32_t has_pass,
    uint8_t *certs_blob,
    uint32_t certs_blob_cap,
    uint32_t *out_certs_blob_len,
    uint32_t *cert_lens,
    uint32_t cert_lens_cap,
    uint32_t *out_cert_count
) {
    if (out_certs_blob_len != NULL) {
        *out_certs_blob_len = 0u;
    }
    if (out_cert_count != NULL) {
        *out_cert_count = 0u;
    }
    if (out_certs_blob_len == NULL || out_cert_count == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    if (pfx == NULL || pfx_len == 0u || pfx_len > ASPF_C32_MAX_PFX_LEN || !cf_index_fits_u32(pfx_len)) {
        return ASPF_C32_ERR_INVALID;
    }
    if (pass_len > 65536u || (pass_len > 0u && pass_utf8 == NULL)) {
        return ASPF_C32_ERR_INVALID;
    }
    (void)has_pass;

    if (__builtin_available(macOS 15.0, iOS 18.0, *)) {
        CFDataRef pdata = CFDataCreate(kCFAllocatorDefault, pfx, (CFIndex)pfx_len);
        if (pdata == NULL) {
            return ASPF_C32_ERR_NOMEM;
        }
        CFStringRef pass_cf = CFStringCreateWithBytes(
            kCFAllocatorDefault,
            (pass_len > 0u) ? pass_utf8 : &g_empty_byte,
            (CFIndex)pass_len,
            kCFStringEncodingUTF8,
            false
        );
        if (pass_cf == NULL) {
            CFRelease(pdata);
            return ASPF_C32_ERR_INVALID;
        }
        const void *keys[2] = { kSecImportExportPassphrase, kSecImportToMemoryOnly };
        const void *vals[2] = { pass_cf, kCFBooleanTrue };
        CFDictionaryRef opts = CFDictionaryCreate(
            kCFAllocatorDefault,
            keys,
            vals,
            2,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks
        );
        CFRelease(pass_cf);
        if (opts == NULL) {
            CFRelease(pdata);
            return ASPF_C32_ERR_NOMEM;
        }
        CFArrayRef items = NULL;
        OSStatus st = SecPKCS12Import(pdata, opts, &items);
        CFRelease(opts);
        CFRelease(pdata);
        if (st == errSecAuthFailed || st == errSecPassphraseRequired) {
            if (items != NULL) {
                CFRelease(items);
            }
            return ASPF_C32_ERR_AUTH;
        }
        if (st != errSecSuccess) {
            if (items != NULL) {
                CFRelease(items);
            }
            return ASPF_C32_ERR_INVALID;
        }
        CFMutableArrayRef ders = CFArrayCreateMutable(kCFAllocatorDefault, 0, &kCFTypeArrayCallBacks);
        if (ders == NULL) {
            if (items != NULL) {
                CFRelease(items);
            }
            return ASPF_C32_ERR_NOMEM;
        }
        if (items != NULL) {
            CFIndex n_items = CFArrayGetCount(items);
            for (CFIndex i = 0; i < n_items; i++) {
                CFTypeRef elem = CFArrayGetValueAtIndex(items, i);
                if (elem == NULL || CFGetTypeID(elem) != CFDictionaryGetTypeID()) {
                    continue;
                }
                CFDictionaryRef dict = (CFDictionaryRef)elem;
                SecIdentityRef ident = (SecIdentityRef)CFDictionaryGetValue(dict, kSecImportItemIdentity);
                if (ident != NULL && CFGetTypeID(ident) == SecIdentityGetTypeID()) {
                    SecCertificateRef leaf = NULL;
                    if (SecIdentityCopyCertificate(ident, &leaf) == errSecSuccess && leaf != NULL) {
                        (void)cfarray_append_unique_cert(ders, leaf);
                        CFRelease(leaf);
                    }
                }
                CFArrayRef chain = (CFArrayRef)CFDictionaryGetValue(dict, kSecImportItemCertChain);
                if (chain != NULL && CFGetTypeID(chain) == CFArrayGetTypeID()) {
                    CFIndex clen = CFArrayGetCount(chain);
                    for (CFIndex j = 0; j < clen; j++) {
                        CFTypeRef c = CFArrayGetValueAtIndex(chain, j);
                        if (c != NULL && CFGetTypeID(c) == SecCertificateGetTypeID()) {
                            (void)cfarray_append_unique_cert(ders, (SecCertificateRef)c);
                        }
                    }
                }
            }
            CFRelease(items);
        }

        CFIndex total_certs = CFArrayGetCount(ders);
        if (total_certs > (CFIndex)ASPF_C32_MAX_ANCHORS) {
            total_certs = (CFIndex)ASPF_C32_MAX_ANCHORS;
        }
        uint64_t total_bytes = 0u;
        for (CFIndex i = 0; i < total_certs; i++) {
            CFDataRef cd = (CFDataRef)CFArrayGetValueAtIndex(ders, i);
            CFIndex l = CFDataGetLength(cd);
            if (l < 0 || total_bytes + (uint64_t)l > (uint64_t)ASPF_C32_MAX_PFX_LEN) {
                CFRelease(ders);
                return ASPF_C32_ERR_INVALID;
            }
            total_bytes += (uint64_t)l;
        }
        *out_cert_count = (uint32_t)total_certs;
        *out_certs_blob_len = (uint32_t)total_bytes;
        if (total_certs == 0) {
            CFRelease(ders);
            return ASPF_C32_OK;
        }
        if (cert_lens == NULL || cert_lens_cap < (uint32_t)total_certs ||
            (total_bytes > 0u && (certs_blob == NULL || certs_blob_cap < (uint32_t)total_bytes))) {
            CFRelease(ders);
            return ASPF_C32_ERR_BUFFER_TOO_SMALL;
        }
        uint32_t off = 0u;
        for (CFIndex i = 0; i < total_certs; i++) {
            CFDataRef cd = (CFDataRef)CFArrayGetValueAtIndex(ders, i);
            uint32_t l = (uint32_t)CFDataGetLength(cd);
            cert_lens[i] = l;
            if (l > 0u) {
                memcpy(certs_blob + off, CFDataGetBytePtr(cd), (size_t)l);
                off += l;
            }
        }
        CFRelease(ders);
        return ASPF_C32_OK;
    }

    return ASPF_C32_ERR_UNSUPPORTED;
}

/* -------------------------------------------------------------------------
 * Synchronous memory-BIO TLS 1.0-1.2 client (Apple SecureTransport)
 *
 * Mutex-protected generational handle table (no raw pointers exposed across
 * FFI). Note: SecureTransport is deprecated on recent macOS SDKs and caps at
 * TLS 1.2; warnings are scoped strictly to this translation unit block.
 * ------------------------------------------------------------------------- */

#if TARGET_OS_OSX

#define C32_TLS_TAG_MASK    0xFF00000000000000ULL
#define C32_TLS_TAG         0x5400000000000000ULL /* 'T' */
#define C32_TLS_GEN_SHIFT   24u
#define C32_TLS_GEN_MASK    0xFFFFFFFFULL
#define C32_TLS_IDX_MASK    0x00FFFFFFULL
#define C32_TLS_MAX_SLOTS   4096u
#define C32_TLS_GEN_MAX     0xFFFFFFFEu
#define C32_TLS_GEN_RETIRED 0xFFFFFFFFu
#define C32_TLS_FREE_END    UINT32_MAX

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"

typedef struct {
    pthread_mutex_t mu;
    uint32_t refs; /* protected by g_tls_mu */
    uint8_t destroyed; /* protected by g_tls_mu */
    uint8_t manual_verify;
    uint8_t handshake_done;
    uint8_t closed;
    uint8_t peer_closed;
    uint8_t pad[3];
    SSLContextRef ssl;
    const uint8_t *in_ptr;
    size_t in_len;
    size_t in_pos;
    uint8_t *out_buf;
    size_t out_len;
    size_t out_cap;
    int32_t out_err;
} c32_tls_t;

typedef struct {
    c32_tls_t *ptr;
    uint32_t gen;
    uint32_t next_free;
} c32_tls_slot_t;

static pthread_mutex_t g_tls_mu = PTHREAD_MUTEX_INITIALIZER;
static c32_tls_slot_t *g_tls_slots = NULL;
static uint32_t g_tls_cap = 0u;
static uint32_t g_tls_free_head = C32_TLS_FREE_END;
static uint32_t g_tls_live = 0u;

static void tls_free_ctx(c32_tls_t *ctx) {
    if (ctx == NULL) {
        return;
    }
    if (ctx->ssl != NULL) {
        CFRelease(ctx->ssl);
        ctx->ssl = NULL;
    }
    if (ctx->out_buf != NULL) {
        c32_secure_zero(ctx->out_buf, ctx->out_cap);
        free(ctx->out_buf);
        ctx->out_buf = NULL;
    }
    ctx->out_len = 0u;
    ctx->out_cap = 0u;
    ctx->in_ptr = NULL;
    ctx->in_len = 0u;
    ctx->in_pos = 0u;
    pthread_mutex_destroy(&ctx->mu);
    free(ctx);
}

static bool tls_decode_handle(uint64_t handle, uint32_t *out_idx, uint32_t *out_gen) {
    if ((handle & C32_TLS_TAG_MASK) != C32_TLS_TAG) {
        return false;
    }
    if ((handle & 0x3ULL) != 0ULL) {
        return false;
    }
    uint32_t raw_idx = (uint32_t)((handle & C32_TLS_IDX_MASK) >> 2u);
    if (raw_idx == 0u) {
        return false;
    }
    uint32_t idx = raw_idx - 1u;
    uint32_t gen = (uint32_t)((handle >> C32_TLS_GEN_SHIFT) & C32_TLS_GEN_MASK);
    if (gen == 0u || gen == C32_TLS_GEN_RETIRED) {
        return false;
    }
    *out_idx = idx;
    *out_gen = gen;
    return true;
}

static uint64_t tls_encode_handle(uint32_t idx, uint32_t gen) {
    return C32_TLS_TAG
        | ((uint64_t)gen << C32_TLS_GEN_SHIFT)
        | ((uint64_t)(idx + 1u) << 2u);
}

static int32_t tls_insert_ctx(c32_tls_t *ctx, uint64_t *out_handle) {
    pthread_mutex_lock(&g_tls_mu);
    if (g_tls_free_head == C32_TLS_FREE_END) {
        if (g_tls_cap >= C32_TLS_MAX_SLOTS) {
            pthread_mutex_unlock(&g_tls_mu);
            return ASPF_C32_TLS_ERR_NOMEM;
        }
        uint32_t new_cap = (g_tls_cap == 0u) ? 16u : (g_tls_cap * 2u);
        if (new_cap > C32_TLS_MAX_SLOTS) {
            new_cap = C32_TLS_MAX_SLOTS;
        }
        c32_tls_slot_t *ns = (c32_tls_slot_t *)realloc(g_tls_slots, (size_t)new_cap * sizeof(c32_tls_slot_t));
        if (ns == NULL) {
            pthread_mutex_unlock(&g_tls_mu);
            return ASPF_C32_TLS_ERR_NOMEM;
        }
        for (uint32_t i = g_tls_cap; i < new_cap; i++) {
            ns[i].ptr = NULL;
            ns[i].gen = 1u;
            ns[i].next_free = (i + 1u < new_cap) ? (i + 1u) : C32_TLS_FREE_END;
        }
        g_tls_slots = ns;
        g_tls_free_head = g_tls_cap;
        g_tls_cap = new_cap;
    }
    uint32_t idx = g_tls_free_head;
    g_tls_free_head = g_tls_slots[idx].next_free;
    uint32_t gen = g_tls_slots[idx].gen;
    g_tls_slots[idx].ptr = ctx;
    g_tls_slots[idx].next_free = C32_TLS_FREE_END;
    ctx->refs = 1u;
    ctx->destroyed = 0u;
    g_tls_live += 1u;
    *out_handle = tls_encode_handle(idx, gen);
    pthread_mutex_unlock(&g_tls_mu);
    return ASPF_C32_TLS_OK;
}

static c32_tls_t *tls_acquire(uint64_t handle) {
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!tls_decode_handle(handle, &idx, &gen)) {
        return NULL;
    }
    pthread_mutex_lock(&g_tls_mu);
    if (idx >= g_tls_cap || g_tls_slots[idx].gen != gen || g_tls_slots[idx].ptr == NULL) {
        pthread_mutex_unlock(&g_tls_mu);
        return NULL;
    }
    c32_tls_t *ctx = g_tls_slots[idx].ptr;
    if (ctx->refs == UINT32_MAX) {
        pthread_mutex_unlock(&g_tls_mu);
        return NULL;
    }
    ctx->refs += 1u;
    pthread_mutex_unlock(&g_tls_mu);
    pthread_mutex_lock(&ctx->mu);
    return ctx;
}

static void tls_release(c32_tls_t *ctx) {
    if (ctx == NULL) {
        return;
    }
    pthread_mutex_unlock(&ctx->mu);
    bool should_free = false;
    pthread_mutex_lock(&g_tls_mu);
    if (ctx->refs > 0u) {
        ctx->refs -= 1u;
    }
    if (ctx->refs == 0u && ctx->destroyed != 0u) {
        should_free = true;
    }
    pthread_mutex_unlock(&g_tls_mu);
    if (should_free) {
        tls_free_ctx(ctx);
    }
}

int32_t aspf_c32_tls_destroy(uint64_t handle) {
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!tls_decode_handle(handle, &idx, &gen)) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    c32_tls_t *ctx = NULL;
    bool should_free = false;
    pthread_mutex_lock(&g_tls_mu);
    if (idx >= g_tls_cap || g_tls_slots[idx].gen != gen || g_tls_slots[idx].ptr == NULL) {
        pthread_mutex_unlock(&g_tls_mu);
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    ctx = g_tls_slots[idx].ptr;
    g_tls_slots[idx].ptr = NULL;
    if (g_tls_slots[idx].gen >= C32_TLS_GEN_MAX) {
        g_tls_slots[idx].gen = C32_TLS_GEN_RETIRED;
    } else {
        g_tls_slots[idx].gen += 1u;
        g_tls_slots[idx].next_free = g_tls_free_head;
        g_tls_free_head = idx;
    }
    if (g_tls_live > 0u) {
        g_tls_live -= 1u;
    }
    ctx->destroyed = 1u;
    if (ctx->refs > 0u) {
        ctx->refs -= 1u;
    }
    if (ctx->refs == 0u) {
        should_free = true;
    }
    pthread_mutex_unlock(&g_tls_mu);
    if (should_free) {
        tls_free_ctx(ctx);
    }
    return ASPF_C32_TLS_OK;
}

uint32_t aspf_c32_tls_live_count(void) {
    pthread_mutex_lock(&g_tls_mu);
    uint32_t n = g_tls_live;
    pthread_mutex_unlock(&g_tls_mu);
    return n;
}

__attribute__((destructor))
static void c32_tls_atexit_cleanup(void) {
    pthread_mutex_lock(&g_tls_mu);
    for (uint32_t i = 0u; i < g_tls_cap; i++) {
        c32_tls_t *ctx = g_tls_slots[i].ptr;
        if (ctx != NULL) {
            g_tls_slots[i].ptr = NULL;
            ctx->destroyed = 1u;
            if (ctx->refs > 0u) {
                ctx->refs -= 1u;
            }
            if (ctx->refs == 0u) {
                tls_free_ctx(ctx);
            }
        }
    }
    free(g_tls_slots);
    g_tls_slots = NULL;
    g_tls_cap = 0u;
    g_tls_free_head = C32_TLS_FREE_END;
    g_tls_live = 0u;
    pthread_mutex_unlock(&g_tls_mu);
}

static OSStatus tls_read_cb(SSLConnectionRef ref, void *data, size_t *data_len) {
    c32_tls_t *ctx = (c32_tls_t *)ref;
    if (ctx == NULL || data_len == NULL) {
        return errSecParam;
    }
    size_t want = *data_len;
    if (want == 0u) {
        return noErr;
    }
    if (data == NULL) {
        *data_len = 0u;
        return errSecParam;
    }
    size_t avail = (ctx->in_pos <= ctx->in_len) ? (ctx->in_len - ctx->in_pos) : 0u;
    if (avail == 0u) {
        *data_len = 0u;
        return errSSLWouldBlock;
    }
    size_t take = (avail < want) ? avail : want;
    memcpy(data, ctx->in_ptr + ctx->in_pos, take);
    ctx->in_pos += take;
    *data_len = take;
    return (take < want) ? errSSLWouldBlock : noErr;
}

static OSStatus tls_write_cb(SSLConnectionRef ref, const void *data, size_t *data_len) {
    c32_tls_t *ctx = (c32_tls_t *)ref;
    if (ctx == NULL || data_len == NULL) {
        return errSecParam;
    }
    size_t n = *data_len;
    if (n == 0u) {
        return noErr;
    }
    if (data == NULL) {
        *data_len = 0u;
        return errSecParam;
    }
    if (n > ASPF_C32_MAX_TLS_BUF || ctx->out_len > ASPF_C32_MAX_TLS_BUF - n) {
        *data_len = 0u;
        ctx->out_err = ASPF_C32_TLS_ERR_NOMEM;
        return errSSLWouldBlock;
    }
    size_t need = ctx->out_len + n;
    if (need > ctx->out_cap) {
        size_t new_cap = (ctx->out_cap == 0u) ? 4096u : ctx->out_cap;
        while (new_cap < need) {
            if (new_cap > ASPF_C32_MAX_TLS_BUF / 2u) {
                new_cap = ASPF_C32_MAX_TLS_BUF;
                break;
            }
            new_cap *= 2u;
        }
        uint8_t *nb = (uint8_t *)realloc(ctx->out_buf, new_cap);
        if (nb == NULL) {
            *data_len = 0u;
            ctx->out_err = ASPF_C32_TLS_ERR_NOMEM;
            return errSSLWouldBlock;
        }
        ctx->out_buf = nb;
        ctx->out_cap = new_cap;
    }
    memcpy(ctx->out_buf + ctx->out_len, data, n);
    ctx->out_len += n;
    *data_len = n;
    return noErr;
}

static int32_t tls_drain_out(c32_tls_t *ctx, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len) {
    if (out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    *out_len = (uint32_t)ctx->out_len;
    if (ctx->out_len == 0u) {
        return ASPF_C32_TLS_OK;
    }
    if (out_buf == NULL || out_cap < ctx->out_len) {
        return ASPF_C32_TLS_ERR_BUFFER;
    }
    memcpy(out_buf, ctx->out_buf, ctx->out_len);
    c32_secure_zero(ctx->out_buf, ctx->out_len);
    ctx->out_len = 0u;
    return ASPF_C32_TLS_OK;
}

static bool map_wire_ver_to_ssl(uint32_t wire, SSLProtocol *out_proto) {
    switch (wire) {
        case 0u:
        case 0x0303u:
            *out_proto = kTLSProtocol12;
            return true;
        case 0x0301u:
            *out_proto = kTLSProtocol1;
            return true;
        case 0x0302u:
            *out_proto = kTLSProtocol11;
            return true;
        default:
            return false;
    }
}

static int32_t map_ssl_status(OSStatus st) {
    switch (st) {
        case errSSLClosedGraceful:
            return ASPF_C32_TLS_EXPIRED;
        case errSSLXCertChainInvalid:
        case errSSLUnknownRootCert:
        case errSSLNoRootCert:
        case errSSLBadCert:
        case errSSLCertNotYetValid:
            return (st == errSSLCertNotYetValid) ? ASPF_C32_TLS_ERR_EXPIRED_CERT : ASPF_C32_TLS_ERR_UNTRUSTED;
        case errSSLCertExpired:
            return ASPF_C32_TLS_ERR_EXPIRED_CERT;
        case errSSLHostNameMismatch:
            return ASPF_C32_TLS_ERR_HOSTNAME;
        case errSSLNegotiation:
            return ASPF_C32_TLS_ERR_ALGO;
        case errSSLBadRecordMac:
        case errSSLDecryptionFail:
            return ASPF_C32_TLS_ERR_DECRYPT;
        case errSSLProtocol:
        case errSSLIllegalParam:
        case errSSLRecordOverflow:
        case errSSLUnexpectedRecord:
            return ASPF_C32_TLS_ERR_TOKEN;
        default:
            return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
}

int32_t aspf_c32_tls_create(
    const char *server_name,
    uint32_t server_name_len,
    uint32_t min_ver,
    uint32_t max_ver,
    uint32_t manual_verify,
    uint64_t *out_handle
) {
    if (out_handle == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    *out_handle = 0u;
    if (server_name_len > ASPF_C32_MAX_HOSTNAME || (server_name_len > 0u && server_name == NULL)) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    for (uint32_t i = 0u; i < server_name_len; i++) {
        if (server_name[i] == '\0') {
            return ASPF_C32_TLS_ERR_INVALID;
        }
    }
    uint32_t eff_min = (min_ver == 0u) ? 0x0303u : min_ver;
    uint32_t eff_max = (max_ver == 0u) ? 0x0303u : max_ver;
    if (eff_min > eff_max) {
        return ASPF_C32_TLS_ERR_ALGO;
    }
    SSLProtocol min_p = kTLSProtocol12;
    SSLProtocol max_p = kTLSProtocol12;
    if (!map_wire_ver_to_ssl(eff_min, &min_p) || !map_wire_ver_to_ssl(eff_max, &max_p)) {
        return ASPF_C32_TLS_ERR_ALGO;
    }

    c32_tls_t *ctx = (c32_tls_t *)calloc(1u, sizeof(c32_tls_t));
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    if (pthread_mutex_init(&ctx->mu, NULL) != 0) {
        free(ctx);
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    ctx->manual_verify = (manual_verify != 0u) ? 1u : 0u;
    ctx->ssl = SSLCreateContext(kCFAllocatorDefault, kSSLClientSide, kSSLStreamType);
    if (ctx->ssl == NULL) {
        tls_free_ctx(ctx);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    if (SSLSetIOFuncs(ctx->ssl, tls_read_cb, tls_write_cb) != noErr ||
        SSLSetConnection(ctx->ssl, (SSLConnectionRef)ctx) != noErr ||
        SSLSetProtocolVersionMin(ctx->ssl, min_p) != noErr ||
        SSLSetProtocolVersionMax(ctx->ssl, max_p) != noErr) {
        tls_free_ctx(ctx);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    if (server_name_len > 0u) {
        if (SSLSetPeerDomainName(ctx->ssl, server_name, (size_t)server_name_len) != noErr) {
            tls_free_ctx(ctx);
            return ASPF_C32_TLS_ERR_INVALID;
        }
    }
    if (ctx->manual_verify != 0u) {
        if (SSLSetSessionOption(ctx->ssl, kSSLSessionOptionBreakOnServerAuth, true) != noErr) {
            tls_free_ctx(ctx);
            return ASPF_C32_TLS_ERR_HANDSHAKE;
        }
    }

    int32_t rc = tls_insert_ctx(ctx, out_handle);
    if (rc != ASPF_C32_TLS_OK) {
        tls_free_ctx(ctx);
    }
    return rc;
}

int32_t aspf_c32_tls_handshake(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_consumed != NULL) {
        *out_consumed = 0u;
    }
    if (out_missing != NULL) {
        *out_missing = 0u;
    }
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (out_consumed == NULL || out_missing == NULL || out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    if (in_len > 0u && in_buf == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    c32_tls_t *ctx = tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }

    int32_t rc = ASPF_C32_TLS_OK;
    if (ctx->out_len > 0u) {
        int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
        if (drc != ASPF_C32_TLS_OK) {
            tls_release(ctx);
            return drc;
        }
        rc = (ctx->handshake_done != 0u) ? ASPF_C32_TLS_OK : ASPF_C32_TLS_CONTINUE;
        tls_release(ctx);
        return rc;
    }
    if (ctx->handshake_done != 0u) {
        tls_release(ctx);
        return ASPF_C32_TLS_OK;
    }

    uint32_t feed_len = 0u;
    if (in_len > 0u) {
        uint32_t off = 0u;
        uint32_t need_more = 0u;
        while (off + 5u <= in_len) {
            uint8_t rtype = in_buf[off];
            uint32_t rlen = ((uint32_t)in_buf[off + 3u] << 8u) | (uint32_t)in_buf[off + 4u];
            if (rtype < 20u || rtype > 23u || rlen > ASPF_C32_MAX_TLS_RECORD_WIRE) {
                if (off == 0u) {
                    tls_release(ctx);
                    return ASPF_C32_TLS_ERR_TOKEN;
                }
                break;
            }
            if (5u + rlen > in_len - off) {
                need_more = (5u + rlen) - (in_len - off);
                break;
            }
            off += 5u + rlen;
        }
        if (off == 0u) {
            if (in_len < 5u) {
                *out_missing = 5u - in_len;
            } else {
                *out_missing = (need_more > 0u) ? need_more : 1u;
            }
            tls_release(ctx);
            return ASPF_C32_TLS_INCOMPLETE;
        }
        feed_len = off;
    }

    ctx->in_ptr = (feed_len > 0u) ? in_buf : NULL;
    ctx->in_len = (size_t)feed_len;
    ctx->in_pos = 0u;
    ctx->out_err = ASPF_C32_TLS_OK;

    OSStatus st = noErr;
    for (int iter = 0; iter < 8; iter++) {
        st = SSLHandshake(ctx->ssl);
        if (st == errSSLPeerAuthCompleted && ctx->manual_verify != 0u) {
            continue;
        }
        break;
    }

    *out_consumed = (uint32_t)ctx->in_pos;
    ctx->in_ptr = NULL;
    ctx->in_len = 0u;
    ctx->in_pos = 0u;

    if (ctx->out_err != ASPF_C32_TLS_OK) {
        rc = ctx->out_err;
        tls_release(ctx);
        return rc;
    }
    if (st == noErr) {
        ctx->handshake_done = 1u;
        int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
        tls_release(ctx);
        return (drc != ASPF_C32_TLS_OK) ? drc : ASPF_C32_TLS_OK;
    }
    if (st == errSSLWouldBlock) {
        if (ctx->out_len > 0u) {
            int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
            tls_release(ctx);
            return (drc != ASPF_C32_TLS_OK) ? drc : ASPF_C32_TLS_CONTINUE;
        }
        if (*out_consumed > 0u) {
            tls_release(ctx);
            return ASPF_C32_TLS_CONTINUE;
        }
        *out_missing = 5u;
        tls_release(ctx);
        return ASPF_C32_TLS_INCOMPLETE;
    }
    /* Drain any outgoing TLS alert if it fits, then report the error status. */
    if (ctx->out_len > 0u && out_buf != NULL && out_cap >= ctx->out_len) {
        (void)tls_drain_out(ctx, out_buf, out_cap, out_len);
    }
    rc = map_ssl_status(st);
    tls_release(ctx);
    return rc;
}

int32_t aspf_c32_tls_shutdown(
    uint64_t handle,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    *out_len = 0u;
    c32_tls_t *ctx = tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    if (ctx->out_len == 0u && ctx->closed == 0u) {
        ctx->out_err = ASPF_C32_TLS_OK;
        (void)SSLClose(ctx->ssl);
        ctx->closed = 1u;
        if (ctx->out_err != ASPF_C32_TLS_OK) {
            int32_t erc = ctx->out_err;
            tls_release(ctx);
            return erc;
        }
    }
    int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
    tls_release(ctx);
    return drc;
}

int32_t aspf_c32_tls_encrypt(
    uint64_t handle,
    const uint8_t *plain,
    uint32_t plain_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    *out_len = 0u;
    if (plain_len > ASPF_C32_MAX_TLS_RECORD_PAYLOAD || (plain_len > 0u && plain == NULL)) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    c32_tls_t *ctx = tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    if (ctx->handshake_done == 0u || ctx->closed != 0u) {
        tls_release(ctx);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    if (ctx->out_len > 0u) {
        int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
        tls_release(ctx);
        return drc;
    }
    ctx->out_err = ASPF_C32_TLS_OK;
    size_t processed = 0u;
    OSStatus st = SSLWrite(
        ctx->ssl,
        (plain_len > 0u) ? plain : &g_empty_byte,
        (size_t)plain_len,
        &processed
    );
    if (ctx->out_err != ASPF_C32_TLS_OK) {
        int32_t erc = ctx->out_err;
        tls_release(ctx);
        return erc;
    }
    if ((st != noErr && st != errSSLWouldBlock) || processed != (size_t)plain_len) {
        tls_release(ctx);
        return map_ssl_status(st);
    }
    int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
    tls_release(ctx);
    return drc;
}

int32_t aspf_c32_tls_decrypt(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_consumed != NULL) {
        *out_consumed = 0u;
    }
    if (out_missing != NULL) {
        *out_missing = 0u;
    }
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (out_consumed == NULL || out_missing == NULL || out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    if (in_len > 0u && in_buf == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    c32_tls_t *ctx = tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    if (ctx->handshake_done == 0u) {
        tls_release(ctx);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    if (in_len < 5u) {
        *out_missing = 5u - in_len;
        tls_release(ctx);
        return ASPF_C32_TLS_INCOMPLETE;
    }
    uint8_t rtype = in_buf[0];
    uint32_t rlen = ((uint32_t)in_buf[3] << 8u) | (uint32_t)in_buf[4];
    if (rtype < 20u || rtype > 23u || rlen > ASPF_C32_MAX_TLS_RECORD_WIRE) {
        tls_release(ctx);
        return ASPF_C32_TLS_ERR_TOKEN;
    }
    uint32_t rec_total = 5u + rlen;
    if (in_len < rec_total) {
        *out_missing = rec_total - in_len;
        tls_release(ctx);
        return ASPF_C32_TLS_INCOMPLETE;
    }
    if (rlen > 0u && (out_buf == NULL || out_cap < rlen)) {
        *out_len = rlen;
        tls_release(ctx);
        return ASPF_C32_TLS_ERR_BUFFER;
    }

    uint8_t dummy = 0u;
    ctx->in_ptr = in_buf;
    ctx->in_len = (size_t)rec_total;
    ctx->in_pos = 0u;
    size_t processed = 0u;
    OSStatus st = SSLRead(
        ctx->ssl,
        (rlen > 0u) ? (void *)out_buf : (void *)&dummy,
        (size_t)rlen,
        &processed
    );
    *out_consumed = (uint32_t)ctx->in_pos;
    ctx->in_ptr = NULL;
    ctx->in_len = 0u;
    ctx->in_pos = 0u;
    *out_len = (uint32_t)processed;

    if (st == noErr || (st == errSSLWouldBlock && processed > 0u)) {
        tls_release(ctx);
        return ASPF_C32_TLS_OK;
    }
    if (st == errSSLClosedGraceful) {
        ctx->peer_closed = 1u;
        tls_release(ctx);
        return ASPF_C32_TLS_EXPIRED;
    }
    if (st == errSSLWouldBlock) {
        tls_release(ctx);
        return ASPF_C32_TLS_OK;
    }
    tls_release(ctx);
    return ASPF_C32_TLS_ERR_DECRYPT;
}

int32_t aspf_c32_tls_get_info(
    uint64_t handle,
    uint32_t *out_protocol,
    uint32_t *out_cipher_suite,
    uint32_t *out_ready
) {
    if (out_protocol != NULL) {
        *out_protocol = 0u;
    }
    if (out_cipher_suite != NULL) {
        *out_cipher_suite = 0u;
    }
    if (out_ready != NULL) {
        *out_ready = 0u;
    }
    c32_tls_t *ctx = tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    if (out_ready != NULL) {
        *out_ready = (ctx->handshake_done != 0u) ? 1u : 0u;
    }
    if (ctx->handshake_done != 0u) {
        SSLProtocol proto = kSSLProtocolUnknown;
        if (SSLGetNegotiatedProtocolVersion(ctx->ssl, &proto) == noErr && out_protocol != NULL) {
            switch (proto) {
                case kTLSProtocol1:
                    *out_protocol = 0x0301u;
                    break;
                case kTLSProtocol11:
                    *out_protocol = 0x0302u;
                    break;
                case kTLSProtocol12:
                    *out_protocol = 0x0303u;
                    break;
                default:
                    *out_protocol = 0u;
                    break;
            }
        }
        SSLCipherSuite suite = 0u;
        if (SSLGetNegotiatedCipher(ctx->ssl, &suite) == noErr && out_cipher_suite != NULL) {
            *out_cipher_suite = (uint32_t)suite;
        }
    }
    tls_release(ctx);
    return ASPF_C32_TLS_OK;
}

int32_t aspf_c32_tls_copy_peer_cert(
    uint64_t handle,
    uint32_t index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_len = 0u;
    c32_tls_t *ctx = tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_ERR_NOT_FOUND;
    }
    SecTrustRef trust = NULL;
    OSStatus st = SSLCopyPeerTrust(ctx->ssl, &trust);
    tls_release(ctx);
    if (st != noErr || trust == NULL) {
        if (trust != NULL) {
            CFRelease(trust);
        }
        return ASPF_C32_ERR_NOT_FOUND;
    }
    int32_t rc = ASPF_C32_ERR_NOT_FOUND;
    if (__builtin_available(macOS 12.0, iOS 15.0, *)) {
        CFArrayRef chain = SecTrustCopyCertificateChain(trust);
        if (chain != NULL) {
            CFIndex cnt = CFArrayGetCount(chain);
            if (cnt > 0 && (uint64_t)index < (uint64_t)cnt) {
                SecCertificateRef cert = (SecCertificateRef)CFArrayGetValueAtIndex(chain, (CFIndex)index);
                if (cert != NULL) {
                    CFDataRef cdata = SecCertificateCopyData(cert);
                    if (cdata != NULL) {
                        rc = copy_cfdata_out(cdata, out_buf, out_cap, out_len);
                        CFRelease(cdata);
                    }
                }
            }
            CFRelease(chain);
        }
    } else {
        CFIndex cnt = SecTrustGetCertificateCount(trust);
        if (cnt > 0 && (uint64_t)index < (uint64_t)cnt) {
            SecCertificateRef cert = SecTrustGetCertificateAtIndex(trust, (CFIndex)index);
            if (cert != NULL) {
                CFDataRef cdata = SecCertificateCopyData(cert);
                if (cdata != NULL) {
                    rc = copy_cfdata_out(cdata, out_buf, out_cap, out_len);
                    CFRelease(cdata);
                }
            }
        }
    }
    CFRelease(trust);
    return rc;
}

#pragma clang diagnostic pop

#else /* !TARGET_OS_OSX: SecureTransport is unavailable on modern iOS SDKs */

int32_t aspf_c32_tls_create(
    const char *server_name,
    uint32_t server_name_len,
    uint32_t min_ver,
    uint32_t max_ver,
    uint32_t manual_verify,
    uint64_t *out_handle
) {
    (void)server_name;
    (void)server_name_len;
    (void)min_ver;
    (void)max_ver;
    (void)manual_verify;
    if (out_handle != NULL) {
        *out_handle = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_destroy(uint64_t handle) {
    (void)handle;
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

uint32_t aspf_c32_tls_live_count(void) {
    return 0u;
}

int32_t aspf_c32_tls_handshake(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)in_buf;
    (void)in_len;
    (void)out_buf;
    (void)out_cap;
    if (out_consumed != NULL) {
        *out_consumed = 0u;
    }
    if (out_missing != NULL) {
        *out_missing = 0u;
    }
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_shutdown(
    uint64_t handle,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_encrypt(
    uint64_t handle,
    const uint8_t *plain,
    uint32_t plain_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)plain;
    (void)plain_len;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_decrypt(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)in_buf;
    (void)in_len;
    (void)out_buf;
    (void)out_cap;
    if (out_consumed != NULL) {
        *out_consumed = 0u;
    }
    if (out_missing != NULL) {
        *out_missing = 0u;
    }
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_get_info(
    uint64_t handle,
    uint32_t *out_protocol,
    uint32_t *out_cipher_suite,
    uint32_t *out_ready
) {
    (void)handle;
    if (out_protocol != NULL) {
        *out_protocol = 0u;
    }
    if (out_cipher_suite != NULL) {
        *out_cipher_suite = 0u;
    }
    if (out_ready != NULL) {
        *out_ready = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_copy_peer_cert(
    uint64_t handle,
    uint32_t index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)index;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

#endif /* TARGET_OS_OSX */

/* -------------------------------------------------------------------------
 * Optional Keychain DPAPI 256-bit master-key helper (macOS & iOS)
 * ------------------------------------------------------------------------- */

static int32_t c32_keychain_map_status(OSStatus st) {
    if (st == errSecAuthFailed || st == errSecInteractionNotAllowed || st == errSecUserCanceled) {
        return ASPF_C32_ERR_AUTH;
    }
    if (st == errSecAllocate) {
        return ASPF_C32_ERR_NOMEM;
    }
    if (st == errSecUnimplemented) {
        return ASPF_C32_ERR_UNSUPPORTED;
    }
    if (st == errSecItemNotFound) {
        return ASPF_C32_ERR_NOT_FOUND;
    }
    return ASPF_C32_ERR_INTERNAL;
}

static int32_t c32_keychain_copy_key(CFDictionaryRef query, uint8_t *out_key, OSStatus *out_status) {
    CFTypeRef result = NULL;
    OSStatus st = SecItemCopyMatching(query, &result);
    *out_status = st;
    if (st != errSecSuccess) {
        if (result != NULL) {
            CFRelease(result);
        }
        return c32_keychain_map_status(st);
    }
    int32_t rc = ASPF_C32_ERR_INTERNAL;
    if (result != NULL && CFGetTypeID(result) == CFDataGetTypeID()) {
        CFDataRef data = (CFDataRef)result;
        if (CFDataGetLength(data) == (CFIndex)ASPF_C32_DPAPI_KEY_LEN) {
            const UInt8 *ptr = CFDataGetBytePtr(data);
            if (ptr != NULL) {
                memcpy(out_key, ptr, (size_t)ASPF_C32_DPAPI_KEY_LEN);
                rc = ASPF_C32_OK;
            }
        }
    }
    if (result != NULL) {
        CFRelease(result);
    }
    return rc;
}

int32_t aspf_c32_keychain_get_or_create_dpapi_key(
    const uint8_t *account_utf8,
    uint32_t account_len,
    uint8_t *out_key,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_len = 0u;
    if (account_utf8 == NULL || account_len == 0u || account_len > ASPF_C32_MAX_KEYCHAIN_ACCOUNT) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_len = ASPF_C32_DPAPI_KEY_LEN;
    if (out_key == NULL || out_cap < ASPF_C32_DPAPI_KEY_LEN) {
        return ASPF_C32_ERR_BUFFER_TOO_SMALL;
    }

    CFStringRef service_cf = CFSTR(ASPF_C32_KEYCHAIN_DPAPI_SERVICE);
    CFStringRef account_cf = CFStringCreateWithBytes(
        kCFAllocatorDefault,
        account_utf8,
        (CFIndex)account_len,
        kCFStringEncodingUTF8,
        false
    );
    if (account_cf == NULL) {
        return ASPF_C32_ERR_INVALID;
    }

    const void *q_keys[5] = {
        kSecClass,
        kSecAttrService,
        kSecAttrAccount,
        kSecReturnData,
        kSecMatchLimit
    };
    const void *q_vals[5] = {
        kSecClassGenericPassword,
        service_cf,
        account_cf,
        kCFBooleanTrue,
        kSecMatchLimitOne
    };
    CFDictionaryRef query = CFDictionaryCreate(
        kCFAllocatorDefault,
        q_keys,
        q_vals,
        5,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks
    );
    if (query == NULL) {
        CFRelease(account_cf);
        return ASPF_C32_ERR_NOMEM;
    }

    OSStatus st = errSecSuccess;
    int32_t rc = c32_keychain_copy_key(query, out_key, &st);
    if (rc == ASPF_C32_OK || st != errSecItemNotFound) {
        CFRelease(query);
        CFRelease(account_cf);
        return rc;
    }

    uint8_t key_buf[ASPF_C32_DPAPI_KEY_LEN];
    if (SecRandomCopyBytes(kSecRandomDefault, sizeof(key_buf), key_buf) != errSecSuccess) {
        c32_secure_zero(key_buf, sizeof(key_buf));
        CFRelease(query);
        CFRelease(account_cf);
        return ASPF_C32_ERR_INTERNAL;
    }

    CFDataRef key_data = CFDataCreate(kCFAllocatorDefault, key_buf, (CFIndex)sizeof(key_buf));
    if (key_data == NULL) {
        c32_secure_zero(key_buf, sizeof(key_buf));
        CFRelease(query);
        CFRelease(account_cf);
        return ASPF_C32_ERR_NOMEM;
    }

    const void *a_keys[5] = {
        kSecClass,
        kSecAttrService,
        kSecAttrAccount,
        kSecAttrAccessible,
        kSecValueData
    };
    const void *a_vals[5] = {
        kSecClassGenericPassword,
        service_cf,
        account_cf,
        kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        key_data
    };
    CFDictionaryRef add_dict = CFDictionaryCreate(
        kCFAllocatorDefault,
        a_keys,
        a_vals,
        5,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(key_data);
    if (add_dict == NULL) {
        c32_secure_zero(key_buf, sizeof(key_buf));
        CFRelease(query);
        CFRelease(account_cf);
        return ASPF_C32_ERR_NOMEM;
    }

    OSStatus add_st = SecItemAdd(add_dict, NULL);
    CFRelease(add_dict);
    if (add_st == errSecSuccess) {
        memcpy(out_key, key_buf, sizeof(key_buf));
        rc = ASPF_C32_OK;
    } else if (add_st == errSecDuplicateItem) {
        rc = c32_keychain_copy_key(query, out_key, &st);
    } else {
        rc = c32_keychain_map_status(add_st);
    }

    c32_secure_zero(key_buf, sizeof(key_buf));
    CFRelease(query);
    CFRelease(account_cf);
    return rc;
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

int32_t aspf_c32_hash(
    uint32_t alg,
    const uint8_t *data,
    uint32_t data_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)alg;
    (void)data;
    (void)data_len;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_inspect(
    const uint8_t *der,
    uint32_t der_len,
    uint32_t *out_num_signers,
    uint32_t *out_num_certs,
    uint32_t *out_has_content
) {
    (void)der;
    (void)der_len;
    if (out_num_signers != NULL) {
        *out_num_signers = 0u;
    }
    if (out_num_certs != NULL) {
        *out_num_certs = 0u;
    }
    if (out_has_content != NULL) {
        *out_has_content = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_copy_content(
    const uint8_t *der,
    uint32_t der_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)der;
    (void)der_len;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_copy_cert(
    const uint8_t *der,
    uint32_t der_len,
    uint32_t cert_index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)der;
    (void)der_len;
    (void)cert_index;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_pfx_extract_certs(
    const uint8_t *pfx,
    uint32_t pfx_len,
    const uint8_t *pass_utf8,
    uint32_t pass_len,
    uint32_t has_pass,
    uint8_t *certs_blob,
    uint32_t certs_blob_cap,
    uint32_t *out_certs_blob_len,
    uint32_t *cert_lens,
    uint32_t cert_lens_cap,
    uint32_t *out_cert_count
) {
    (void)pfx;
    (void)pfx_len;
    (void)pass_utf8;
    (void)pass_len;
    (void)has_pass;
    (void)certs_blob;
    (void)certs_blob_cap;
    (void)cert_lens;
    (void)cert_lens_cap;
    if (out_certs_blob_len != NULL) {
        *out_certs_blob_len = 0u;
    }
    if (out_cert_count != NULL) {
        *out_cert_count = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_create(
    const char *server_name,
    uint32_t server_name_len,
    uint32_t min_ver,
    uint32_t max_ver,
    uint32_t manual_verify,
    uint64_t *out_handle
) {
    (void)server_name;
    (void)server_name_len;
    (void)min_ver;
    (void)max_ver;
    (void)manual_verify;
    if (out_handle != NULL) {
        *out_handle = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_destroy(uint64_t handle) {
    (void)handle;
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

uint32_t aspf_c32_tls_live_count(void) {
    return 0u;
}

int32_t aspf_c32_tls_handshake(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)in_buf;
    (void)in_len;
    (void)out_buf;
    (void)out_cap;
    if (out_consumed != NULL) {
        *out_consumed = 0u;
    }
    if (out_missing != NULL) {
        *out_missing = 0u;
    }
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_shutdown(
    uint64_t handle,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_encrypt(
    uint64_t handle,
    const uint8_t *plain,
    uint32_t plain_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)plain;
    (void)plain_len;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_decrypt(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)in_buf;
    (void)in_len;
    (void)out_buf;
    (void)out_cap;
    if (out_consumed != NULL) {
        *out_consumed = 0u;
    }
    if (out_missing != NULL) {
        *out_missing = 0u;
    }
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_get_info(
    uint64_t handle,
    uint32_t *out_protocol,
    uint32_t *out_cipher_suite,
    uint32_t *out_ready
) {
    (void)handle;
    if (out_protocol != NULL) {
        *out_protocol = 0u;
    }
    if (out_cipher_suite != NULL) {
        *out_cipher_suite = 0u;
    }
    if (out_ready != NULL) {
        *out_ready = 0u;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_copy_peer_cert(
    uint64_t handle,
    uint32_t index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)handle;
    (void)index;
    (void)out_buf;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_keychain_get_or_create_dpapi_key(
    const uint8_t *account_utf8,
    uint32_t account_len,
    uint8_t *out_key,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)account_utf8;
    (void)account_len;
    (void)out_key;
    (void)out_cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_C32_ERR_UNSUPPORTED;
}

#endif /* defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB) */
