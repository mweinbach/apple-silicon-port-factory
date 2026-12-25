/*
 * Clean-room MIT/Apache-2.0 C11 shim for `win32_crypt32`.
 *
 * Delegates X.509 parsing, trust evaluation, ECDSA signature verification,
 * one-shot digests, CMS decoding (macOS), in-memory PKCS#12 extraction, and
 * optional Keychain DPAPI master-key storage strictly to Apple OS frameworks
 * (`Security.framework`, `CoreFoundation`, and `CommonCrypto`).
 *
 * Synchronous memory-BIO TLS 1.0-1.3 lives in `crypt32_tls.c`.
 */

#define __STDC_WANT_LIB_EXT1__ 1
#ifdef __APPLE__
#define _DARWIN_C_SOURCE 1
#endif

#include "crypt32_internal.h"

#include <limits.h>
#include <stdlib.h>
#include <string.h>

uint32_t aspf_c32_abi_version(void) {
    return ASPF_C32_ABI_VERSION;
}

#if defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB)

#include <TargetConditionals.h>
#include <CommonCrypto/CommonDigest.h>
#if TARGET_OS_OSX
#include <Security/CMSDecoder.h>
#endif
#include <Security/SecRandom.h>
#include <Security/Security.h>

#define ASPF_C32_VERIFY_FLAGS_MASK \
    (ASPF_C32_VERIFY_SSL | ASPF_C32_VERIFY_ALLOW_NETWORK | \
     ASPF_C32_VERIFY_CODESIGN | ASPF_C32_VERIFY_TIMESTAMP)

const uint8_t aspf_c32_priv_empty_byte = 0u;

bool aspf_c32_priv_cf_index_fits_u32(uint32_t n) {
    return (uint64_t)n <= (uint64_t)LONG_MAX;
}

void aspf_c32_priv_secure_zero(void *ptr, size_t len) {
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

int32_t aspf_c32_priv_copy_cfdata_out(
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

int32_t aspf_c32_priv_build_cert_array(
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
        if (der == NULL || der_len == 0u || der_len > ASPF_C32_MAX_DER_LEN ||
            !aspf_c32_priv_cf_index_fits_u32(der_len)) {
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

int32_t aspf_c32_priv_unpack_flat_blob(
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
    uint32_t has_verify_time,
    int64_t verify_unix_secs,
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
    uint32_t policy_bits = ((flags & ASPF_C32_VERIFY_SSL) != 0u ? 1u : 0u)
        + ((flags & ASPF_C32_VERIFY_CODESIGN) != 0u ? 1u : 0u)
        + ((flags & ASPF_C32_VERIFY_TIMESTAMP) != 0u ? 1u : 0u);
    if (policy_bits > 1u) {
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
    CFDateRef verify_date = NULL;
    CFErrorRef eval_err = NULL;

    rc = aspf_c32_priv_build_cert_array(ders, lens, count, &cert_arr);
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

    if ((flags & (ASPF_C32_VERIFY_CODESIGN | ASPF_C32_VERIFY_TIMESTAMP)) != 0u) {
        /* Available on macOS 10.6+ and iOS 2.0+. Use Basic X.509 instead of
         * Apple's proprietary kSecPolicyAppleCodeSigning / kSecPolicyAppleTimeStamping
         * so Windows Authenticode and TSA chains validate against standard X.509
         * anchors; leaf/chain EKU and keyUsage are enforced explicitly in Blood. */
        policy = SecPolicyCreateBasicX509();
    } else if ((flags & ASPF_C32_VERIFY_SSL) != 0u || host_cf != NULL) {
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
        rc = aspf_c32_priv_build_cert_array(anchors, anchor_lens, anchor_count, &anchor_arr);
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

    if (has_verify_time != 0u) {
        CFTimeInterval abs_time = (CFTimeInterval)verify_unix_secs - kCFAbsoluteTimeIntervalSince1970;
        verify_date = CFDateCreate(kCFAllocatorDefault, abs_time);
        if (verify_date == NULL) {
            rc = ASPF_C32_ERR_NOMEM;
            goto cleanup;
        }
        status = SecTrustSetVerifyDate(trust, verify_date);
        if (status != errSecSuccess) {
            rc = ASPF_C32_ERR_INTERNAL;
            goto cleanup;
        }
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
    if (verify_date != NULL) {
        CFRelease(verify_date);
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
    if (der == NULL || der_len == 0u || der_len > ASPF_C32_MAX_DER_LEN ||
        !aspf_c32_priv_cf_index_fits_u32(der_len)) {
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

int32_t aspf_c32_cert_verify_ecdsa(
    const uint8_t *cert_der,
    uint32_t cert_len,
    uint32_t hash_alg,
    const uint8_t *digest,
    uint32_t digest_len,
    const uint8_t *sig,
    uint32_t sig_len
) {
    if (cert_der == NULL || cert_len == 0u || cert_len > ASPF_C32_MAX_DER_LEN ||
        digest == NULL || digest_len == 0u || digest_len > 128u ||
        sig == NULL || sig_len == 0u || sig_len > 1024u) {
        return ASPF_C32_ERR_INVALID;
    }
    SecKeyAlgorithm alg = NULL;
    uint32_t expected_digest = 0u;
    switch (hash_alg) {
        case ASPF_C32_HASH_SHA1:
            alg = kSecKeyAlgorithmECDSASignatureDigestX962SHA1;
            expected_digest = 20u;
            break;
        case ASPF_C32_HASH_SHA256:
            alg = kSecKeyAlgorithmECDSASignatureDigestX962SHA256;
            expected_digest = 32u;
            break;
        case ASPF_C32_HASH_SHA384:
            alg = kSecKeyAlgorithmECDSASignatureDigestX962SHA384;
            expected_digest = 48u;
            break;
        case ASPF_C32_HASH_SHA512:
            alg = kSecKeyAlgorithmECDSASignatureDigestX962SHA512;
            expected_digest = 64u;
            break;
        default:
            return ASPF_C32_ERR_UNSUPPORTED;
    }
    if (digest_len != expected_digest) {
        return ASPF_C32_ERR_INVALID;
    }

    CFDataRef cdata = CFDataCreate(kCFAllocatorDefault, cert_der, (CFIndex)cert_len);
    if (cdata == NULL) {
        return ASPF_C32_ERR_NOMEM;
    }
    SecCertificateRef cert = SecCertificateCreateWithData(kCFAllocatorDefault, cdata);
    CFRelease(cdata);
    if (cert == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    SecKeyRef key = SecCertificateCopyKey(cert);
    CFRelease(cert);
    if (key == NULL) {
        return ASPF_C32_ERR_UNSUPPORTED;
    }
    if (!SecKeyIsAlgorithmSupported(key, kSecKeyOperationTypeVerify, alg)) {
        CFRelease(key);
        return ASPF_C32_ERR_UNSUPPORTED;
    }
    CFDataRef ddata = CFDataCreate(kCFAllocatorDefault, digest, (CFIndex)digest_len);
    CFDataRef sdata = CFDataCreate(kCFAllocatorDefault, sig, (CFIndex)sig_len);
    if (ddata == NULL || sdata == NULL) {
        if (ddata != NULL) { CFRelease(ddata); }
        if (sdata != NULL) { CFRelease(sdata); }
        CFRelease(key);
        return ASPF_C32_ERR_NOMEM;
    }
    CFErrorRef err = NULL;
    bool ok = SecKeyVerifySignature(key, alg, ddata, sdata, &err);
    if (err != NULL) {
        CFRelease(err);
    }
    CFRelease(sdata);
    CFRelease(ddata);
    CFRelease(key);
    return ok ? ASPF_C32_OK : ASPF_C32_ERR_AUTH;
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
        ders, lens, count, anchors, anchor_lens, anchor_count,
        hostname, hostname_len, anchors_only, flags, 0u, 0, out_trusted, NULL
    );
}

int32_t aspf_c32_verify_chain_flat_at(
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
    uint32_t has_verify_time,
    int64_t verify_unix_secs,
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

    int32_t rc = aspf_c32_priv_unpack_flat_blob(
        certs_blob, certs_blob_len, cert_lens, cert_count, ASPF_C32_MAX_CHAIN, cert_ptrs
    );
    if (rc != ASPF_C32_OK) {
        return rc;
    }
    rc = aspf_c32_priv_unpack_flat_blob(
        anchors_blob, anchors_blob_len, anchor_lens, anchor_count, ASPF_C32_MAX_ANCHORS, anchor_ptrs
    );
    if (rc != ASPF_C32_OK) {
        return rc;
    }

    return verify_chain_impl(
        cert_ptrs, cert_lens, cert_count,
        (anchor_count > 0u) ? anchor_ptrs : NULL,
        (anchor_count > 0u) ? anchor_lens : NULL,
        anchor_count, hostname, hostname_len, anchors_only, flags,
        has_verify_time, verify_unix_secs, out_trusted, out_osstatus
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
    return aspf_c32_verify_chain_flat_at(
        certs_blob, certs_blob_len, cert_lens, cert_count,
        anchors_blob, anchors_blob_len, anchor_lens, anchor_count,
        hostname, hostname_len, anchors_only, flags,
        0u, 0, out_trusted, out_osstatus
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
    const uint8_t *src = (data_len > 0u) ? data : &aspf_c32_priv_empty_byte;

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
        case ASPF_C32_HASH_SHA384:
            *out_len = (uint32_t)CC_SHA384_DIGEST_LENGTH;
            if (out_buf == NULL || out_cap < (uint32_t)CC_SHA384_DIGEST_LENGTH) {
                return ASPF_C32_ERR_BUFFER_TOO_SMALL;
            }
            (void)CC_SHA384(src, (CC_LONG)data_len, out_buf);
            return ASPF_C32_OK;
        case ASPF_C32_HASH_SHA512:
            *out_len = (uint32_t)CC_SHA512_DIGEST_LENGTH;
            if (out_buf == NULL || out_cap < (uint32_t)CC_SHA512_DIGEST_LENGTH) {
                return ASPF_C32_ERR_BUFFER_TOO_SMALL;
            }
            (void)CC_SHA512(src, (CC_LONG)data_len, out_buf);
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
    if (out_num_signers != NULL) { *out_num_signers = 0u; }
    if (out_num_certs != NULL) { *out_num_certs = 0u; }
    if (out_has_content != NULL) { *out_has_content = 0u; }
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
        if (content != NULL) { CFRelease(content); }
        return ASPF_C32_ERR_NOT_FOUND;
    }
    rc = aspf_c32_priv_copy_cfdata_out(content, out_buf, out_cap, out_len);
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
        if (certs != NULL) { CFRelease(certs); }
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
    rc = aspf_c32_priv_copy_cfdata_out(cdata, out_buf, out_cap, out_len);
    CFRelease(cdata);
    return rc;
}

#else /* !TARGET_OS_OSX */

int32_t aspf_c32_cms_inspect(
    const uint8_t *der, uint32_t der_len,
    uint32_t *out_num_signers, uint32_t *out_num_certs, uint32_t *out_has_content
) {
    (void)der; (void)der_len;
    if (out_num_signers != NULL) { *out_num_signers = 0u; }
    if (out_num_certs != NULL) { *out_num_certs = 0u; }
    if (out_has_content != NULL) { *out_has_content = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_copy_content(
    const uint8_t *der, uint32_t der_len,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)der; (void)der_len; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_copy_cert(
    const uint8_t *der, uint32_t der_len, uint32_t cert_index,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)der; (void)der_len; (void)cert_index; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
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
    if (out_certs_blob_len != NULL) { *out_certs_blob_len = 0u; }
    if (out_cert_count != NULL) { *out_cert_count = 0u; }
    if (out_certs_blob_len == NULL || out_cert_count == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    if (pfx == NULL || pfx_len == 0u || pfx_len > ASPF_C32_MAX_PFX_LEN ||
        !aspf_c32_priv_cf_index_fits_u32(pfx_len)) {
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
            (pass_len > 0u) ? pass_utf8 : &aspf_c32_priv_empty_byte,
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
            kCFAllocatorDefault, keys, vals, 2,
            &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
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
            if (items != NULL) { CFRelease(items); }
            return ASPF_C32_ERR_AUTH;
        }
        if (st != errSecSuccess) {
            if (items != NULL) { CFRelease(items); }
            return ASPF_C32_ERR_INVALID;
        }
        CFMutableArrayRef ders = CFArrayCreateMutable(kCFAllocatorDefault, 0, &kCFTypeArrayCallBacks);
        if (ders == NULL) {
            if (items != NULL) { CFRelease(items); }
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
        if (result != NULL) { CFRelease(result); }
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
    if (result != NULL) { CFRelease(result); }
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
        kCFAllocatorDefault, account_utf8, (CFIndex)account_len,
        kCFStringEncodingUTF8, false
    );
    if (account_cf == NULL) {
        return ASPF_C32_ERR_INVALID;
    }

    const void *q_keys[5] = {
        kSecClass, kSecAttrService, kSecAttrAccount, kSecReturnData, kSecMatchLimit
    };
    const void *q_vals[5] = {
        kSecClassGenericPassword, service_cf, account_cf, kCFBooleanTrue, kSecMatchLimitOne
    };
    CFDictionaryRef query = CFDictionaryCreate(
        kCFAllocatorDefault, q_keys, q_vals, 5,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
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
        aspf_c32_priv_secure_zero(key_buf, sizeof(key_buf));
        CFRelease(query);
        CFRelease(account_cf);
        return ASPF_C32_ERR_INTERNAL;
    }

    CFDataRef key_data = CFDataCreate(kCFAllocatorDefault, key_buf, (CFIndex)sizeof(key_buf));
    if (key_data == NULL) {
        aspf_c32_priv_secure_zero(key_buf, sizeof(key_buf));
        CFRelease(query);
        CFRelease(account_cf);
        return ASPF_C32_ERR_NOMEM;
    }

    const void *a_keys[5] = {
        kSecClass, kSecAttrService, kSecAttrAccount, kSecAttrAccessible, kSecValueData
    };
    const void *a_vals[5] = {
        kSecClassGenericPassword, service_cf, account_cf,
        kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly, key_data
    };
    CFDictionaryRef add_dict = CFDictionaryCreate(
        kCFAllocatorDefault, a_keys, a_vals, 5,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(key_data);
    if (add_dict == NULL) {
        aspf_c32_priv_secure_zero(key_buf, sizeof(key_buf));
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

    aspf_c32_priv_secure_zero(key_buf, sizeof(key_buf));
    CFRelease(query);
    CFRelease(account_cf);
    return rc;
}

#else /* !defined(__APPLE__) || defined(ASPF_C32_FORCE_STUB) */

int32_t aspf_c32_cert_validate_and_info(
    const uint8_t *der, uint32_t der_len,
    char *subj_buf, uint32_t subj_cap, uint32_t *subj_len,
    uint8_t *serial_buf, uint32_t serial_cap, uint32_t *serial_len
) {
    (void)der; (void)der_len; (void)subj_buf; (void)subj_cap; (void)serial_buf; (void)serial_cap;
    if (subj_len != NULL) { *subj_len = 0u; }
    if (serial_len != NULL) { *serial_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cert_verify_ecdsa(
    const uint8_t *cert_der, uint32_t cert_len, uint32_t hash_alg,
    const uint8_t *digest, uint32_t digest_len, const uint8_t *sig, uint32_t sig_len
) {
    (void)cert_der; (void)cert_len; (void)hash_alg;
    (void)digest; (void)digest_len; (void)sig; (void)sig_len;
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_verify_chain(
    const uint8_t *const *ders, const uint32_t *lens, uint32_t count,
    const uint8_t *const *anchors, const uint32_t *anchor_lens, uint32_t anchor_count,
    const char *hostname, uint32_t hostname_len, uint32_t anchors_only, uint32_t *out_trusted
) {
    (void)ders; (void)lens; (void)count; (void)anchors; (void)anchor_lens; (void)anchor_count;
    (void)hostname; (void)hostname_len; (void)anchors_only;
    if (out_trusted != NULL) { *out_trusted = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_verify_chain_flat_at(
    const uint8_t *certs_blob, uint32_t certs_blob_len, const uint32_t *cert_lens, uint32_t cert_count,
    const uint8_t *anchors_blob, uint32_t anchors_blob_len, const uint32_t *anchor_lens, uint32_t anchor_count,
    const char *hostname, uint32_t hostname_len, uint32_t anchors_only, uint32_t flags,
    uint32_t has_verify_time, int64_t verify_unix_secs, uint32_t *out_trusted, int32_t *out_osstatus
) {
    (void)certs_blob; (void)certs_blob_len; (void)cert_lens; (void)cert_count;
    (void)anchors_blob; (void)anchors_blob_len; (void)anchor_lens; (void)anchor_count;
    (void)hostname; (void)hostname_len; (void)anchors_only; (void)flags;
    (void)has_verify_time; (void)verify_unix_secs;
    if (out_trusted != NULL) { *out_trusted = 0u; }
    if (out_osstatus != NULL) { *out_osstatus = 0; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_verify_chain_flat(
    const uint8_t *certs_blob, uint32_t certs_blob_len, const uint32_t *cert_lens, uint32_t cert_count,
    const uint8_t *anchors_blob, uint32_t anchors_blob_len, const uint32_t *anchor_lens, uint32_t anchor_count,
    const char *hostname, uint32_t hostname_len, uint32_t anchors_only, uint32_t flags,
    uint32_t *out_trusted, int32_t *out_osstatus
) {
    (void)certs_blob; (void)certs_blob_len; (void)cert_lens; (void)cert_count;
    (void)anchors_blob; (void)anchors_blob_len; (void)anchor_lens; (void)anchor_count;
    (void)hostname; (void)hostname_len; (void)anchors_only; (void)flags;
    if (out_trusted != NULL) { *out_trusted = 0u; }
    if (out_osstatus != NULL) { *out_osstatus = 0; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_hash(
    uint32_t alg, const uint8_t *data, uint32_t data_len,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)alg; (void)data; (void)data_len; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_inspect(
    const uint8_t *der, uint32_t der_len,
    uint32_t *out_num_signers, uint32_t *out_num_certs, uint32_t *out_has_content
) {
    (void)der; (void)der_len;
    if (out_num_signers != NULL) { *out_num_signers = 0u; }
    if (out_num_certs != NULL) { *out_num_certs = 0u; }
    if (out_has_content != NULL) { *out_has_content = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_copy_content(
    const uint8_t *der, uint32_t der_len,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)der; (void)der_len; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_cms_copy_cert(
    const uint8_t *der, uint32_t der_len, uint32_t cert_index,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)der; (void)der_len; (void)cert_index; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_pfx_extract_certs(
    const uint8_t *pfx, uint32_t pfx_len,
    const uint8_t *pass_utf8, uint32_t pass_len, uint32_t has_pass,
    uint8_t *certs_blob, uint32_t certs_blob_cap, uint32_t *out_certs_blob_len,
    uint32_t *cert_lens, uint32_t cert_lens_cap, uint32_t *out_cert_count
) {
    (void)pfx; (void)pfx_len; (void)pass_utf8; (void)pass_len; (void)has_pass;
    (void)certs_blob; (void)certs_blob_cap; (void)cert_lens; (void)cert_lens_cap;
    if (out_certs_blob_len != NULL) { *out_certs_blob_len = 0u; }
    if (out_cert_count != NULL) { *out_cert_count = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_keychain_get_or_create_dpapi_key(
    const uint8_t *account_utf8, uint32_t account_len,
    uint8_t *out_key, uint32_t out_cap, uint32_t *out_len
) {
    (void)account_utf8; (void)account_len; (void)out_key; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

#endif /* defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB) */
