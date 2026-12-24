#ifndef ASPF_WIN32_NET_APPLE_H
#define ASPF_WIN32_NET_APPLE_H

/*
 * Clean-room MIT/Apache-2.0 Apple HTTP/TLS (`NSURLSession`) and DNS
 * (`getaddrinfo` / `res_nquery`) bridge for `win32_net`.
 *
 * Security & threading invariants:
 *   - Uses `ephemeralSessionConfiguration` (no persistent host cookies, cache,
 *     or credential store).
 *   - Accepts strictly `http://` and `https://` URLs with a non-empty host.
 *   - Strict OS TLS validation is ON by default (`tls_ignore_flags == 0`).
 *     Individual certificate checks are relaxed only when the caller sets the
 *     corresponding `ASPF_NET_TLS_IGNORE_*` flag (mapped from WinHTTP/WinINet
 *     `SECURITY_FLAG_IGNORE_*`).
 *   - Enforces a bounded synchronous timeout (via `NSURLSessionConfiguration`
 *     plus `dispatch_semaphore_wait` on a dedicated serial background delegate
 *     queue; safe to invoke from any thread including the main thread).
 *   - Enforces a streaming response body byte cap (`max_body_bytes`) and
 *     cancels the task immediately if exceeded.
 *   - Stores completed response payloads in a mutex-protected bounded slot
 *     table so Blood copies exact-sized buffers once without re-issuing the
 *     HTTP request or holding raw pointers; callers must call
 *     `aspf_net_http_free(resp_id)` on every `ASPF_NET_OK` result.
 */

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define ASPF_NET_ABI_VERSION 1u

/* Status codes (`int32_t`). */
#define ASPF_NET_OK                    0
#define ASPF_NET_ERR_INVALID          -1
#define ASPF_NET_ERR_INVALID_URL      -2
#define ASPF_NET_ERR_NAME_NOT_RESOLVED -3
#define ASPF_NET_ERR_CANNOT_CONNECT   -4
#define ASPF_NET_ERR_TIMEOUT          -5
#define ASPF_NET_ERR_CONNECTION       -6
#define ASPF_NET_ERR_SECURE           -7
#define ASPF_NET_ERR_CERT_DATE        -8
#define ASPF_NET_ERR_CERT_CN          -9
#define ASPF_NET_ERR_CERT_CA          -10
#define ASPF_NET_ERR_CERT_INVALID     -11
#define ASPF_NET_ERR_REDIRECT         -12
#define ASPF_NET_ERR_CANCELLED        -13
#define ASPF_NET_ERR_BAD_RESPONSE     -14
#define ASPF_NET_ERR_TOO_LARGE        -15
#define ASPF_NET_ERR_NOMEM            -16
#define ASPF_NET_ERR_INTERNAL         -17
#define ASPF_NET_ERR_BUFFER_TOO_SMALL -18
#define ASPF_NET_ERR_UNSUPPORTED      -19
#define ASPF_NET_DNS_NAME_ERROR       -20
#define ASPF_NET_DNS_NO_RECORDS       -21
#define ASPF_NET_DNS_SERVER_FAIL      -22
#define ASPF_NET_DNS_REFUSED          -23
#define ASPF_NET_DNS_FORMAT           -24
#define ASPF_NET_DNS_TRY_AGAIN        -25
#define ASPF_NET_DNS_INVALID_TYPE     -26
#define ASPF_NET_DNS_INVALID_NAME     -27

/* Redirect policies matching `WINHTTP_OPTION_REDIRECT_POLICY_*`. */
#define ASPF_NET_REDIRECT_NEVER                  0u
#define ASPF_NET_REDIRECT_DISALLOW_HTTPS_TO_HTTP 1u
#define ASPF_NET_REDIRECT_ALWAYS                 2u

/* Opt-in TLS ignore flags (default `0` = strict Apple OS validation). */
#define ASPF_NET_TLS_IGNORE_UNKNOWN_CA  (1u << 0)
#define ASPF_NET_TLS_IGNORE_WRONG_USAGE (1u << 1)
#define ASPF_NET_TLS_IGNORE_CERT_CN     (1u << 2)
#define ASPF_NET_TLS_IGNORE_CERT_DATE   (1u << 3)
#define ASPF_NET_TLS_IGNORE_ALL         0x0Fu

/* Supported Win32 `DNS_TYPE_*` values. */
#define ASPF_NET_DNS_TYPE_A     1u
#define ASPF_NET_DNS_TYPE_CNAME 5u
#define ASPF_NET_DNS_TYPE_TXT   16u
#define ASPF_NET_DNS_TYPE_AAAA  28u
#define ASPF_NET_DNS_TYPE_SRV   33u
#define ASPF_NET_DNS_TYPE_ANY   255u

/* HTTP request options (16 B, align 4, zero padding). */
typedef struct AspfNetHttpOpts {
    uint32_t timeout_ms;
    uint32_t max_body_bytes;
    uint32_t redirect_policy;
    uint32_t tls_ignore_flags;
} AspfNetHttpOpts;

/* Completed HTTP response metadata (24 B, align 8, zero padding). */
typedef struct AspfNetHttpMeta {
    uint64_t resp_id;
    uint32_t status_code;
    uint32_t url_len;
    uint32_t headers_len;
    uint32_t body_len;
} AspfNetHttpMeta;

/* Return `ASPF_NET_ABI_VERSION` (`1`). */
uint32_t aspf_net_abi_version(void);

/*
 * Execute a synchronous bounded-timeout HTTP/HTTPS request via `NSURLSession`.
 *
 * `headers_blob` encodes zero or more pairs as:
 *   `[u32_le name_len][name_utf8][u32_le val_len][val_utf8]`
 *
 * On `ASPF_NET_OK`, `*out_meta` holds the status code, exact byte lengths of
 * the UTF-8 final URL, length-prefixed response headers blob (same encoding),
 * and response body, plus a non-zero `resp_id` that the caller must release
 * with `aspf_net_http_free`.
 */
int32_t aspf_net_http_request(
    const uint8_t *method,
    uint32_t method_len,
    const uint8_t *url,
    uint32_t url_len,
    const uint8_t *headers_blob,
    uint32_t headers_len,
    const uint8_t *body,
    uint32_t body_len,
    const AspfNetHttpOpts *opts,
    AspfNetHttpMeta *out_meta
);

/* Copy response buffers out of a live `resp_id` slot without freeing it. */
int32_t aspf_net_http_copy(
    uint64_t resp_id,
    uint8_t *url_buf,
    uint32_t url_cap,
    uint8_t *headers_buf,
    uint32_t headers_cap,
    uint8_t *body_buf,
    uint32_t body_cap
);

/* Free the transient response slot identified by `resp_id`. */
int32_t aspf_net_http_free(uint64_t resp_id);

/*
 * Execute a synchronous DNS query for `A`, `AAAA`, `CNAME`, `TXT`, `SRV`, or
 * `ANY`. Writes packed little-endian records into `out_buf`:
 *   `[u32_le count]` followed by `count` records:
 *   `[u16_le rtype][u16_le reserved][u32_le ttl][u16_le name_len][name][u16_le rdata_len][rdata]`
 *
 * `rdata` layouts:
 *   - `A`     (1):  4-byte IPv4 in network byte order.
 *   - `AAAA`  (28): 16-byte IPv6 in network byte order.
 *   - `CNAME` (5):  UTF-8/ASCII target host name (no trailing dot).
 *   - `TXT`   (16): `[u16_le str_count]` + `str_count` x `[u8 len][bytes]`.
 *   - `SRV`   (33): `[u16_le priority][u16_le weight][u16_le port][target bytes]`.
 */
int32_t aspf_net_dns_query(
    const uint8_t *name,
    uint32_t name_len,
    uint16_t record_type,
    uint32_t options,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_WIN32_NET_APPLE_H */
