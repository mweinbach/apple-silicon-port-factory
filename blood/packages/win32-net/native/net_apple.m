/*
 * Clean-room MIT/Apache-2.0 Apple HTTP/TLS and DNS transport bridge.
 * Built against Apple `Foundation` (`NSURLSession`), `Security` (`SecTrust`),
 * POSIX `getaddrinfo`, and `libresolv` (`res_ninit` / `res_nquery`).
 */

#import "net_apple.h"

#import <Foundation/Foundation.h>
#import <Security/Security.h>

#include <arpa/inet.h>
#include <netdb.h>
#include <pthread.h>
#include <resolv.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/types.h>

enum {
    ASPF_NET_MAX_SLOTS = 64,
    ASPF_NET_MAX_METHOD_LEN = 32,
    ASPF_NET_MAX_URL_LEN = 65536,
    ASPF_NET_MAX_HEADERS_COUNT = 512,
    ASPF_NET_MAX_HEADERS_BLOB = 1024 * 1024,
    ASPF_NET_DEFAULT_BODY_CAP = 64 * 1024 * 1024,
    ASPF_NET_HARD_BODY_CAP = 256 * 1024 * 1024,
    ASPF_NET_DEFAULT_TIMEOUT_MS = 30000,
    ASPF_NET_MIN_TIMEOUT_MS = 50,
    ASPF_NET_MAX_TIMEOUT_MS = 300000,
    ASPF_NET_MAX_REDIRECTS = 20,
    ASPF_NET_MAX_DNS_NAME = 255,
    ASPF_NET_MAX_DNS_REPLY = 65535,
    ASPF_NET_MAX_DNS_RECORDS = 256,
    ASPF_NET_DNS_MAX_JUMPS = 16,
    ASPF_NET_DNS_DEFAULT_TTL = 60,
    ASPF_NET_DNS_CLASS_IN = 1
};

typedef struct AspfNetSlot {
    uint64_t id;
    uint8_t *url;
    uint32_t url_len;
    uint8_t *headers;
    uint32_t headers_len;
    uint8_t *body;
    uint32_t body_len;
} AspfNetSlot;

static pthread_mutex_t g_slots_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfNetSlot g_slots[ASPF_NET_MAX_SLOTS];
static uint64_t g_next_resp_id = 1u;

uint32_t aspf_net_abi_version(void) {
    return ASPF_NET_ABI_VERSION;
}

static void wr_u16_le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xFFu);
    p[1] = (uint8_t)((v >> 8) & 0xFFu);
}

static void wr_u32_le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xFFu);
    p[1] = (uint8_t)((v >> 8) & 0xFFu);
    p[2] = (uint8_t)((v >> 16) & 0xFFu);
    p[3] = (uint8_t)((v >> 24) & 0xFFu);
}

static uint32_t rd_u32_le(const uint8_t *p) {
    return ((uint32_t)p[0])
        | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16)
        | ((uint32_t)p[3] << 24);
}

static uint16_t rd_u16_be(const uint8_t *p) {
    return (uint16_t)(((uint16_t)p[0] << 8) | (uint16_t)p[1]);
}

static uint32_t rd_u32_be(const uint8_t *p) {
    return ((uint32_t)p[0] << 24)
        | ((uint32_t)p[1] << 16)
        | ((uint32_t)p[2] << 8)
        | ((uint32_t)p[3]);
}

static bool has_ctl_or_nul(const uint8_t *buf, uint32_t len) {
    for (uint32_t i = 0; i < len; ++i) {
        uint8_t b = buf[i];
        if (b == 0u || b == '\r' || b == '\n') {
            return true;
        }
    }
    return false;
}

static bool is_http_token_byte(uint8_t b) {
    if ((b >= '0' && b <= '9') || (b >= 'A' && b <= 'Z') || (b >= 'a' && b <= 'z')) {
        return true;
    }
    switch (b) {
        case '!': case '#': case '$': case '%': case '&': case '\'':
        case '*': case '+': case '-': case '.': case '^': case '_':
        case '`': case '|': case '~':
            return true;
        default:
            return false;
    }
}

static bool is_valid_method(const uint8_t *buf, uint32_t len) {
    if (buf == NULL || len == 0u || len > ASPF_NET_MAX_METHOD_LEN) {
        return false;
    }
    for (uint32_t i = 0; i < len; ++i) {
        if (!is_http_token_byte(buf[i])) {
            return false;
        }
    }
    return true;
}

static bool is_same_origin(NSURL *a, NSURL *b) {
    NSString *sa = a.scheme.lowercaseString;
    NSString *sb = b.scheme.lowercaseString;
    NSString *ha = a.host.lowercaseString;
    NSString *hb = b.host.lowercaseString;
    if (sa == nil || sb == nil || ha == nil || hb == nil) {
        return false;
    }
    if (![sa isEqualToString:sb] || ![ha isEqualToString:hb]) {
        return false;
    }
    NSInteger pa = a.port != nil ? a.port.integerValue : ([sa isEqualToString:@"https"] ? 443 : 80);
    NSInteger pb = b.port != nil ? b.port.integerValue : ([sb isEqualToString:@"https"] ? 443 : 80);
    return pa == pb;
}

static int32_t map_url_error(NSError *error) {
    if (error == nil) {
        return ASPF_NET_ERR_INTERNAL;
    }
    if (![error.domain isEqualToString:NSURLErrorDomain]) {
        return ASPF_NET_ERR_CANNOT_CONNECT;
    }
    switch (error.code) {
        case NSURLErrorTimedOut:
            return ASPF_NET_ERR_TIMEOUT;
        case NSURLErrorCannotFindHost:
        case NSURLErrorDNSLookupFailed:
            return ASPF_NET_ERR_NAME_NOT_RESOLVED;
        case NSURLErrorCannotConnectToHost:
        case NSURLErrorNotConnectedToInternet:
        case NSURLErrorDataNotAllowed:
        case NSURLErrorInternationalRoamingOff:
            return ASPF_NET_ERR_CANNOT_CONNECT;
        case NSURLErrorNetworkConnectionLost:
            return ASPF_NET_ERR_CONNECTION;
        case NSURLErrorBadURL:
        case NSURLErrorUnsupportedURL:
            return ASPF_NET_ERR_INVALID_URL;
        case NSURLErrorHTTPTooManyRedirects:
        case NSURLErrorRedirectToNonExistentLocation:
            return ASPF_NET_ERR_REDIRECT;
        case NSURLErrorCancelled:
            return ASPF_NET_ERR_CANCELLED;
        case NSURLErrorServerCertificateHasBadDate:
        case NSURLErrorServerCertificateNotYetValid:
            return ASPF_NET_ERR_CERT_DATE;
        case NSURLErrorServerCertificateUntrusted:
        case NSURLErrorServerCertificateHasUnknownRoot:
            return ASPF_NET_ERR_CERT_CA;
        case NSURLErrorSecureConnectionFailed:
        case NSURLErrorClientCertificateRejected:
        case NSURLErrorClientCertificateRequired:
            return ASPF_NET_ERR_SECURE;
        case NSURLErrorBadServerResponse:
        case NSURLErrorCannotParseResponse:
        case NSURLErrorZeroByteResource:
            return ASPF_NET_ERR_BAD_RESPONSE;
        default:
            return ASPF_NET_ERR_CONNECTION;
    }
}

static bool sec_error_allowed_by_flags(CFIndex code, uint32_t flags) {
    if ((flags & ASPF_NET_TLS_IGNORE_ALL) == ASPF_NET_TLS_IGNORE_ALL) {
        return true;
    }
    if ((flags & ASPF_NET_TLS_IGNORE_CERT_DATE) != 0u
        && (code == errSecCertificateExpired || code == errSecCertificateNotValidYet)) {
        return true;
    }
    if ((flags & ASPF_NET_TLS_IGNORE_CERT_CN) != 0u && code == errSecHostNameMismatch) {
        return true;
    }
    if ((flags & ASPF_NET_TLS_IGNORE_UNKNOWN_CA) != 0u
        && (code == errSecNotTrusted || code == errSecCreateChainFailed
            || code == errSSLNoRootCert || code == errSSLUnknownRootCert
            || code == errSSLXCertChainInvalid)) {
        return true;
    }
    if ((flags & ASPF_NET_TLS_IGNORE_WRONG_USAGE) != 0u
        && (code == errSecInvalidExtendedKeyUsage || code == errSecInvalidKeyUsageForPolicy)) {
        return true;
    }
    return false;
}

@interface AspfNetDelegate : NSObject <NSURLSessionDataDelegate, NSURLSessionTaskDelegate> {
@public
    dispatch_semaphore_t _sem;
    uint32_t _maxBodyBytes;
    uint32_t _redirectPolicy;
    uint32_t _tlsIgnoreFlags;
    uint32_t _redirectCount;
    BOOL _done;
    BOOL _aborted;
    int32_t _overrideErr;
    uint32_t _statusCode;
    NSString *_finalUrl;
    NSDictionary *_responseHeaders;
    NSMutableData *_body;
    NSError *_error;
}
- (instancetype)initWithMaxBody:(uint32_t)maxBody
                 redirectPolicy:(uint32_t)redirectPolicy
                 tlsIgnoreFlags:(uint32_t)tlsIgnoreFlags;
- (void)markAborted;
@end

@implementation AspfNetDelegate

- (instancetype)initWithMaxBody:(uint32_t)maxBody
                 redirectPolicy:(uint32_t)redirectPolicy
                 tlsIgnoreFlags:(uint32_t)tlsIgnoreFlags {
    self = [super init];
    if (self != nil) {
        _sem = dispatch_semaphore_create(0);
        _maxBodyBytes = maxBody;
        _redirectPolicy = redirectPolicy;
        _tlsIgnoreFlags = tlsIgnoreFlags;
        _body = [[NSMutableData alloc] init];
    }
    return self;
}

- (void)markAborted {
    @synchronized(self) {
        _aborted = YES;
    }
}

- (void)URLSession:(NSURLSession *)session
              task:(NSURLSessionTask *)task
didReceiveChallenge:(NSURLAuthenticationChallenge *)challenge
 completionHandler:(void (^)(NSURLSessionAuthChallengeDisposition, NSURLCredential *))completionHandler {
    if (![challenge.protectionSpace.authenticationMethod isEqualToString:NSURLAuthenticationMethodServerTrust]) {
        completionHandler(NSURLSessionAuthChallengePerformDefaultHandling, nil);
        return;
    }
    if (_tlsIgnoreFlags == 0u) {
        completionHandler(NSURLSessionAuthChallengePerformDefaultHandling, nil);
        return;
    }
    SecTrustRef trust = challenge.protectionSpace.serverTrust;
    if (trust == NULL) {
        completionHandler(NSURLSessionAuthChallengeCancelAuthenticationChallenge, nil);
        return;
    }
    if ((_tlsIgnoreFlags & ASPF_NET_TLS_IGNORE_ALL) == ASPF_NET_TLS_IGNORE_ALL) {
        completionHandler(NSURLSessionAuthChallengeUseCredential, [NSURLCredential credentialForTrust:trust]);
        return;
    }
    CFErrorRef cfErr = NULL;
    bool trusted = SecTrustEvaluateWithError(trust, &cfErr);
    if (trusted) {
        if (cfErr != NULL) {
            CFRelease(cfErr);
        }
        completionHandler(NSURLSessionAuthChallengeUseCredential, [NSURLCredential credentialForTrust:trust]);
        return;
    }
    CFIndex code = cfErr != NULL ? CFErrorGetCode(cfErr) : 0;
    if (cfErr != NULL) {
        CFRelease(cfErr);
    }
    if (sec_error_allowed_by_flags(code, _tlsIgnoreFlags)) {
        completionHandler(NSURLSessionAuthChallengeUseCredential, [NSURLCredential credentialForTrust:trust]);
    } else {
        @synchronized(self) {
            if (_overrideErr == 0) {
                if (code == errSecHostNameMismatch) {
                    _overrideErr = ASPF_NET_ERR_CERT_CN;
                } else if (code == errSecCertificateExpired || code == errSecCertificateNotValidYet) {
                    _overrideErr = ASPF_NET_ERR_CERT_DATE;
                } else if (code == errSecNotTrusted || code == errSecCreateChainFailed) {
                    _overrideErr = ASPF_NET_ERR_CERT_CA;
                } else {
                    _overrideErr = ASPF_NET_ERR_SECURE;
                }
            }
        }
        completionHandler(NSURLSessionAuthChallengeCancelAuthenticationChallenge, nil);
    }
}

- (void)URLSession:(NSURLSession *)session
              task:(NSURLSessionTask *)task
willPerformHTTPRedirection:(NSHTTPURLResponse *)response
        newRequest:(NSURLRequest *)request
 completionHandler:(void (^)(NSURLRequest *))completionHandler {
    @synchronized(self) {
        if (_aborted) {
            completionHandler(nil);
            return;
        }
    }
    if (_redirectPolicy == ASPF_NET_REDIRECT_NEVER) {
        completionHandler(nil);
        return;
    }
    NSString *newScheme = request.URL.scheme.lowercaseString;
    if (newScheme == nil || (![newScheme isEqualToString:@"http"] && ![newScheme isEqualToString:@"https"])
        || request.URL.host.length == 0) {
        @synchronized(self) {
            if (_overrideErr == 0) {
                _overrideErr = ASPF_NET_ERR_REDIRECT;
            }
        }
        completionHandler(nil);
        [task cancel];
        return;
    }
    NSString *oldScheme = response.URL.scheme.lowercaseString;
    if (_redirectPolicy == ASPF_NET_REDIRECT_DISALLOW_HTTPS_TO_HTTP
        && [oldScheme isEqualToString:@"https"]
        && [newScheme isEqualToString:@"http"]) {
        @synchronized(self) {
            if (_overrideErr == 0) {
                _overrideErr = ASPF_NET_ERR_REDIRECT;
            }
        }
        completionHandler(nil);
        [task cancel];
        return;
    }
    _redirectCount += 1u;
    if (_redirectCount > ASPF_NET_MAX_REDIRECTS) {
        @synchronized(self) {
            if (_overrideErr == 0) {
                _overrideErr = ASPF_NET_ERR_REDIRECT;
            }
        }
        completionHandler(nil);
        [task cancel];
        return;
    }
    if (!is_same_origin(response.URL, request.URL)) {
        NSMutableURLRequest *stripped = [request mutableCopy];
        [stripped setValue:nil forHTTPHeaderField:@"Authorization"];
        [stripped setValue:nil forHTTPHeaderField:@"Proxy-Authorization"];
        [stripped setValue:nil forHTTPHeaderField:@"Cookie"];
        completionHandler(stripped);
        return;
    }
    completionHandler(request);
}

- (void)URLSession:(NSURLSession *)session
          dataTask:(NSURLSessionDataTask *)dataTask
didReceiveResponse:(NSURLResponse *)response
 completionHandler:(void (^)(NSURLSessionResponseDisposition))completionHandler {
    @synchronized(self) {
        if (_aborted) {
            completionHandler(NSURLSessionResponseCancel);
            return;
        }
        if (![response isKindOfClass:[NSHTTPURLResponse class]]) {
            if (_overrideErr == 0) {
                _overrideErr = ASPF_NET_ERR_BAD_RESPONSE;
            }
            completionHandler(NSURLSessionResponseCancel);
            return;
        }
        NSHTTPURLResponse *httpResp = (NSHTTPURLResponse *)response;
        if (httpResp.expectedContentLength > 0
            && (uint64_t)httpResp.expectedContentLength > (uint64_t)_maxBodyBytes) {
            if (_overrideErr == 0) {
                _overrideErr = ASPF_NET_ERR_TOO_LARGE;
            }
            completionHandler(NSURLSessionResponseCancel);
            return;
        }
        _statusCode = (uint32_t)httpResp.statusCode;
        _finalUrl = httpResp.URL.absoluteString ?: @"";
        _responseHeaders = [httpResp.allHeaderFields copy];
        [_body setLength:0];
    }
    completionHandler(NSURLSessionResponseAllow);
}

- (void)URLSession:(NSURLSession *)session
          dataTask:(NSURLSessionDataTask *)dataTask
    didReceiveData:(NSData *)data {
    BOOL tooLarge = NO;
    @synchronized(self) {
        if (_aborted || _overrideErr != 0) {
            return;
        }
        if (data.length > (NSUInteger)_maxBodyBytes
            || _body.length > (NSUInteger)_maxBodyBytes - data.length) {
            _overrideErr = ASPF_NET_ERR_TOO_LARGE;
            [_body setLength:0];
            tooLarge = YES;
        } else if (data.length > 0) {
            [_body appendData:data];
        }
    }
    if (tooLarge) {
        [dataTask cancel];
    }
}

- (void)URLSession:(NSURLSession *)session
              task:(NSURLSessionTask *)task
didCompleteWithError:(NSError *)error {
    BOOL shouldSignal = NO;
    @synchronized(self) {
        if (!_done) {
            _done = YES;
            _error = error;
            shouldSignal = YES;
        }
    }
    if (shouldSignal) {
        dispatch_semaphore_signal(_sem);
    }
}

@end

static int32_t serialize_headers(NSDictionary *headers, uint8_t **out_buf, uint32_t *out_len) {
    *out_buf = NULL;
    *out_len = 0u;
    if (headers == nil || headers.count == 0) {
        return ASPF_NET_OK;
    }
    size_t total = 0u;
    for (id rawKey in headers) {
        if (![rawKey isKindOfClass:[NSString class]]) {
            continue;
        }
        id rawVal = headers[rawKey];
        if (![rawVal isKindOfClass:[NSString class]]) {
            continue;
        }
        NSData *kd = [(NSString *)rawKey dataUsingEncoding:NSUTF8StringEncoding];
        NSData *vd = [(NSString *)rawVal dataUsingEncoding:NSUTF8StringEncoding];
        if (kd == nil || vd == nil) {
            continue;
        }
        if (kd.length > ASPF_NET_MAX_HEADERS_BLOB || vd.length > ASPF_NET_MAX_HEADERS_BLOB) {
            continue;
        }
        size_t need = 8u + kd.length + vd.length;
        if (need > ASPF_NET_MAX_HEADERS_BLOB || total > ASPF_NET_MAX_HEADERS_BLOB - need) {
            return ASPF_NET_ERR_TOO_LARGE;
        }
        total += need;
    }
    if (total == 0u) {
        return ASPF_NET_OK;
    }
    uint8_t *buf = (uint8_t *)malloc(total);
    if (buf == NULL) {
        return ASPF_NET_ERR_NOMEM;
    }
    size_t pos = 0u;
    for (id rawKey in headers) {
        if (![rawKey isKindOfClass:[NSString class]]) {
            continue;
        }
        id rawVal = headers[rawKey];
        if (![rawVal isKindOfClass:[NSString class]]) {
            continue;
        }
        NSData *kd = [(NSString *)rawKey dataUsingEncoding:NSUTF8StringEncoding];
        NSData *vd = [(NSString *)rawVal dataUsingEncoding:NSUTF8StringEncoding];
        if (kd == nil || vd == nil) {
            continue;
        }
        size_t need = 8u + kd.length + vd.length;
        if (pos + need > total) {
            break;
        }
        wr_u32_le(buf + pos, (uint32_t)kd.length);
        pos += 4u;
        if (kd.length > 0u) {
            memcpy(buf + pos, kd.bytes, kd.length);
            pos += kd.length;
        }
        wr_u32_le(buf + pos, (uint32_t)vd.length);
        pos += 4u;
        if (vd.length > 0u) {
            memcpy(buf + pos, vd.bytes, vd.length);
            pos += vd.length;
        }
    }
    *out_buf = buf;
    *out_len = (uint32_t)pos;
    return ASPF_NET_OK;
}

static uint8_t *dup_nsdata(NSData *data, uint32_t *out_len) {
    *out_len = 0u;
    if (data == nil || data.length == 0u) {
        return NULL;
    }
    if (data.length > (NSUInteger)UINT32_MAX) {
        return NULL;
    }
    uint8_t *p = (uint8_t *)malloc(data.length);
    if (p == NULL) {
        return NULL;
    }
    memcpy(p, data.bytes, data.length);
    *out_len = (uint32_t)data.length;
    return p;
}

static int32_t store_slot(
    uint8_t *url, uint32_t url_len,
    uint8_t *headers, uint32_t headers_len,
    uint8_t *body, uint32_t body_len,
    uint64_t *out_id
) {
    pthread_mutex_lock(&g_slots_mu);
    int free_idx = -1;
    for (int i = 0; i < ASPF_NET_MAX_SLOTS; ++i) {
        if (g_slots[i].id == 0u) {
            free_idx = i;
            break;
        }
    }
    if (free_idx < 0) {
        pthread_mutex_unlock(&g_slots_mu);
        free(url);
        free(headers);
        free(body);
        return ASPF_NET_ERR_NOMEM;
    }
    uint64_t rid = g_next_resp_id++;
    if (g_next_resp_id == 0u) {
        g_next_resp_id = 1u;
    }
    g_slots[free_idx].id = rid;
    g_slots[free_idx].url = url;
    g_slots[free_idx].url_len = url_len;
    g_slots[free_idx].headers = headers;
    g_slots[free_idx].headers_len = headers_len;
    g_slots[free_idx].body = body;
    g_slots[free_idx].body_len = body_len;
    pthread_mutex_unlock(&g_slots_mu);
    *out_id = rid;
    return ASPF_NET_OK;
}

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
) {
    if (out_meta == NULL) {
        return ASPF_NET_ERR_INVALID;
    }
    memset(out_meta, 0, sizeof(*out_meta));
    if (opts == NULL) {
        return ASPF_NET_ERR_INVALID;
    }
    if (!is_valid_method(method, method_len)) {
        return ASPF_NET_ERR_INVALID;
    }
    if (url == NULL || url_len == 0u || url_len > ASPF_NET_MAX_URL_LEN || has_ctl_or_nul(url, url_len)) {
        return ASPF_NET_ERR_INVALID_URL;
    }
    if (headers_len > 0u && (headers_blob == NULL || headers_len > ASPF_NET_MAX_HEADERS_BLOB)) {
        return ASPF_NET_ERR_INVALID;
    }
    if (body_len > 0u && body == NULL) {
        return ASPF_NET_ERR_INVALID;
    }
    if (opts->redirect_policy > ASPF_NET_REDIRECT_ALWAYS) {
        return ASPF_NET_ERR_INVALID;
    }
    if ((opts->tls_ignore_flags & ~ASPF_NET_TLS_IGNORE_ALL) != 0u) {
        return ASPF_NET_ERR_INVALID;
    }

    uint32_t timeout_ms = opts->timeout_ms == 0u ? ASPF_NET_DEFAULT_TIMEOUT_MS : opts->timeout_ms;
    if (timeout_ms < ASPF_NET_MIN_TIMEOUT_MS) {
        timeout_ms = ASPF_NET_MIN_TIMEOUT_MS;
    }
    if (timeout_ms > ASPF_NET_MAX_TIMEOUT_MS) {
        timeout_ms = ASPF_NET_MAX_TIMEOUT_MS;
    }
    uint32_t max_body = opts->max_body_bytes == 0u ? ASPF_NET_DEFAULT_BODY_CAP : opts->max_body_bytes;
    if (max_body > ASPF_NET_HARD_BODY_CAP) {
        max_body = ASPF_NET_HARD_BODY_CAP;
    }
    const uint32_t redirect_policy = opts->redirect_policy;
    const uint32_t tls_ignore_flags = opts->tls_ignore_flags;

    @autoreleasepool {
        @try {
            NSString *urlStr = [[NSString alloc] initWithBytes:url length:url_len encoding:NSUTF8StringEncoding];
            if (urlStr == nil) {
                return ASPF_NET_ERR_INVALID_URL;
            }
            NSURL *nsUrl = [NSURL URLWithString:urlStr];
            NSString *scheme = nsUrl.scheme.lowercaseString;
            if (nsUrl == nil || scheme == nil || nsUrl.host.length == 0
                || (![scheme isEqualToString:@"http"] && ![scheme isEqualToString:@"https"])) {
                return ASPF_NET_ERR_INVALID_URL;
            }
            NSString *methodStr = [[NSString alloc] initWithBytes:method length:method_len encoding:NSASCIIStringEncoding];
            if (methodStr == nil) {
                return ASPF_NET_ERR_INVALID;
            }
            NSTimeInterval timeoutSec = (NSTimeInterval)timeout_ms / 1000.0;
            NSMutableURLRequest *req = [NSMutableURLRequest requestWithURL:nsUrl
                                                               cachePolicy:NSURLRequestReloadIgnoringLocalCacheData
                                                           timeoutInterval:timeoutSec];
            req.HTTPMethod = methodStr;
            req.HTTPShouldHandleCookies = NO;

            uint32_t pos = 0u;
            uint32_t hdrCount = 0u;
            while (pos < headers_len) {
                if (hdrCount >= ASPF_NET_MAX_HEADERS_COUNT || headers_len - pos < 4u) {
                    return ASPF_NET_ERR_INVALID;
                }
                uint32_t nlen = rd_u32_le(headers_blob + pos);
                pos += 4u;
                if (nlen == 0u || headers_len - pos < nlen) {
                    return ASPF_NET_ERR_INVALID;
                }
                const uint8_t *nptr = headers_blob + pos;
                pos += nlen;
                if (headers_len - pos < 4u) {
                    return ASPF_NET_ERR_INVALID;
                }
                uint32_t vlen = rd_u32_le(headers_blob + pos);
                pos += 4u;
                if (headers_len - pos < vlen) {
                    return ASPF_NET_ERR_INVALID;
                }
                const uint8_t *vptr = headers_blob + pos;
                pos += vlen;
                if (has_ctl_or_nul(nptr, nlen) || has_ctl_or_nul(vptr, vlen)) {
                    return ASPF_NET_ERR_INVALID;
                }
                NSString *hName = [[NSString alloc] initWithBytes:nptr length:nlen encoding:NSUTF8StringEncoding];
                NSString *hVal = [[NSString alloc] initWithBytes:vptr length:vlen encoding:NSUTF8StringEncoding];
                if (hName == nil || hVal == nil) {
                    return ASPF_NET_ERR_INVALID;
                }
                [req addValue:hVal forHTTPHeaderField:hName];
                hdrCount += 1u;
            }
            if (body_len > 0u) {
                req.HTTPBody = [NSData dataWithBytes:body length:body_len];
            }

            NSURLSessionConfiguration *cfg = [NSURLSessionConfiguration ephemeralSessionConfiguration];
            cfg.URLCache = nil;
            cfg.HTTPCookieStorage = nil;
            cfg.URLCredentialStorage = nil;
            cfg.requestCachePolicy = NSURLRequestReloadIgnoringLocalCacheData;
            cfg.timeoutIntervalForRequest = timeoutSec;
            cfg.timeoutIntervalForResource = timeoutSec;

            NSOperationQueue *queue = [[NSOperationQueue alloc] init];
            queue.maxConcurrentOperationCount = 1;
            queue.name = @"aspf.win32_net.session";

            AspfNetDelegate *delegate = [[AspfNetDelegate alloc] initWithMaxBody:max_body
                                                                  redirectPolicy:redirect_policy
                                                                  tlsIgnoreFlags:tls_ignore_flags];
            NSURLSession *session = [NSURLSession sessionWithConfiguration:cfg
                                                                  delegate:delegate
                                                             delegateQueue:queue];
            NSURLSessionDataTask *task = [session dataTaskWithRequest:req];
            [task resume];

            dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, (int64_t)timeout_ms * (int64_t)NSEC_PER_MSEC);
            long waitRc = dispatch_semaphore_wait(delegate->_sem, deadline);
            if (waitRc != 0) {
                [delegate markAborted];
                [task cancel];
                [session invalidateAndCancel];
                return ASPF_NET_ERR_TIMEOUT;
            }
            [session finishTasksAndInvalidate];

            int32_t overrideErr = 0;
            uint32_t statusCode = 0u;
            NSString *finalUrl = nil;
            NSDictionary *respHeaders = nil;
            NSData *respBody = nil;
            NSError *reqErr = nil;
            @synchronized(delegate) {
                overrideErr = delegate->_overrideErr;
                statusCode = delegate->_statusCode;
                finalUrl = delegate->_finalUrl;
                respHeaders = delegate->_responseHeaders;
                respBody = delegate->_body;
                reqErr = delegate->_error;
            }
            if (overrideErr != 0) {
                return overrideErr;
            }
            if (reqErr != nil) {
                return map_url_error(reqErr);
            }
            if (statusCode == 0u || statusCode > 999u) {
                return ASPF_NET_ERR_BAD_RESPONSE;
            }

            uint8_t *hdrBuf = NULL;
            uint32_t hdrLen = 0u;
            int32_t hrc = serialize_headers(respHeaders, &hdrBuf, &hdrLen);
            if (hrc != ASPF_NET_OK) {
                return hrc;
            }
            NSData *urlData = [(finalUrl ?: urlStr) dataUsingEncoding:NSUTF8StringEncoding];
            uint32_t outUrlLen = 0u;
            uint8_t *outUrlBuf = dup_nsdata(urlData, &outUrlLen);
            if (urlData != nil && urlData.length > 0u && outUrlBuf == NULL) {
                free(hdrBuf);
                return ASPF_NET_ERR_NOMEM;
            }
            uint32_t outBodyLen = 0u;
            uint8_t *outBodyBuf = dup_nsdata(respBody, &outBodyLen);
            if (respBody != nil && respBody.length > 0u && outBodyBuf == NULL) {
                free(hdrBuf);
                free(outUrlBuf);
                return ASPF_NET_ERR_NOMEM;
            }
            uint64_t respId = 0u;
            int32_t src = store_slot(outUrlBuf, outUrlLen, hdrBuf, hdrLen, outBodyBuf, outBodyLen, &respId);
            if (src != ASPF_NET_OK) {
                return src;
            }
            out_meta->resp_id = respId;
            out_meta->status_code = statusCode;
            out_meta->url_len = outUrlLen;
            out_meta->headers_len = hdrLen;
            out_meta->body_len = outBodyLen;
            return ASPF_NET_OK;
        } @catch (NSException *ex) {
            (void)ex;
            return ASPF_NET_ERR_INTERNAL;
        }
    }
}

int32_t aspf_net_http_copy(
    uint64_t resp_id,
    uint8_t *url_buf,
    uint32_t url_cap,
    uint8_t *headers_buf,
    uint32_t headers_cap,
    uint8_t *body_buf,
    uint32_t body_cap
) {
    if (resp_id == 0u) {
        return ASPF_NET_ERR_INVALID;
    }
    pthread_mutex_lock(&g_slots_mu);
    AspfNetSlot *slot = NULL;
    for (int i = 0; i < ASPF_NET_MAX_SLOTS; ++i) {
        if (g_slots[i].id == resp_id) {
            slot = &g_slots[i];
            break;
        }
    }
    if (slot == NULL) {
        pthread_mutex_unlock(&g_slots_mu);
        return ASPF_NET_ERR_INVALID;
    }
    if (url_cap < slot->url_len || headers_cap < slot->headers_len || body_cap < slot->body_len) {
        pthread_mutex_unlock(&g_slots_mu);
        return ASPF_NET_ERR_BUFFER_TOO_SMALL;
    }
    if ((slot->url_len > 0u && url_buf == NULL)
        || (slot->headers_len > 0u && headers_buf == NULL)
        || (slot->body_len > 0u && body_buf == NULL)) {
        pthread_mutex_unlock(&g_slots_mu);
        return ASPF_NET_ERR_INVALID;
    }
    if (slot->url_len > 0u) {
        memcpy(url_buf, slot->url, slot->url_len);
    }
    if (slot->headers_len > 0u) {
        memcpy(headers_buf, slot->headers, slot->headers_len);
    }
    if (slot->body_len > 0u) {
        memcpy(body_buf, slot->body, slot->body_len);
    }
    pthread_mutex_unlock(&g_slots_mu);
    return ASPF_NET_OK;
}

int32_t aspf_net_http_free(uint64_t resp_id) {
    if (resp_id == 0u) {
        return ASPF_NET_ERR_INVALID;
    }
    uint8_t *url = NULL;
    uint8_t *headers = NULL;
    uint8_t *body = NULL;
    pthread_mutex_lock(&g_slots_mu);
    bool found = false;
    for (int i = 0; i < ASPF_NET_MAX_SLOTS; ++i) {
        if (g_slots[i].id == resp_id) {
            url = g_slots[i].url;
            headers = g_slots[i].headers;
            body = g_slots[i].body;
            memset(&g_slots[i], 0, sizeof(g_slots[i]));
            found = true;
            break;
        }
    }
    pthread_mutex_unlock(&g_slots_mu);
    free(url);
    free(headers);
    free(body);
    return found ? ASPF_NET_OK : ASPF_NET_ERR_INVALID;
}

/* ------------------------------------------------------------------------- */
/* DNS query (`getaddrinfo` for A/AAAA/ANY, `res_nquery` for CNAME/TXT/SRV)  */
/* ------------------------------------------------------------------------- */

typedef struct DnsOut {
    uint8_t *buf;
    uint32_t cap;
    uint32_t pos;
    uint32_t count;
    bool overflow;
} DnsOut;

static void dns_out_append_record(
    DnsOut *o,
    uint16_t rtype,
    uint32_t ttl,
    const char *name,
    size_t name_len,
    const uint8_t *rdata,
    size_t rdata_len
) {
    if (o->overflow || o->count >= ASPF_NET_MAX_DNS_RECORDS) {
        return;
    }
    if (name_len > UINT16_MAX || rdata_len > UINT16_MAX) {
        o->overflow = true;
        return;
    }
    size_t need = 12u + name_len + rdata_len;
    if (need > o->cap || o->pos > o->cap - (uint32_t)need) {
        o->overflow = true;
        return;
    }
    wr_u16_le(o->buf + o->pos, rtype);
    wr_u16_le(o->buf + o->pos + 2u, 0u);
    wr_u32_le(o->buf + o->pos + 4u, ttl);
    wr_u16_le(o->buf + o->pos + 8u, (uint16_t)name_len);
    o->pos += 10u;
    if (name_len > 0u) {
        memcpy(o->buf + o->pos, name, name_len);
        o->pos += (uint32_t)name_len;
    }
    wr_u16_le(o->buf + o->pos, (uint16_t)rdata_len);
    o->pos += 2u;
    if (rdata_len > 0u) {
        memcpy(o->buf + o->pos, rdata, rdata_len);
        o->pos += (uint32_t)rdata_len;
    }
    o->count += 1u;
}

static bool dns_read_name(
    const uint8_t *pkt,
    size_t pkt_len,
    size_t *io_off,
    char *out,
    size_t out_cap,
    size_t *out_len
) {
    size_t off = *io_off;
    size_t end_off = off;
    bool jumped = false;
    size_t jumps = 0u;
    size_t w = 0u;

    while (off < pkt_len) {
        uint8_t tag = pkt[off];
        if (tag == 0u) {
            if (!jumped) {
                end_off = off + 1u;
            }
            if (out != NULL && w < out_cap) {
                out[w] = '\0';
            }
            *io_off = end_off;
            if (out_len != NULL) {
                *out_len = w;
            }
            return true;
        }
        if ((tag & 0xC0u) == 0xC0u) {
            if (off + 1u >= pkt_len || jumps >= ASPF_NET_DNS_MAX_JUMPS) {
                return false;
            }
            size_t ptr = ((size_t)(tag & 0x3Fu) << 8) | (size_t)pkt[off + 1u];
            if (ptr >= pkt_len) {
                return false;
            }
            if (!jumped) {
                end_off = off + 2u;
                jumped = true;
            }
            off = ptr;
            jumps += 1u;
            continue;
        }
        if ((tag & 0xC0u) != 0u) {
            return false;
        }
        size_t llen = (size_t)tag;
        off += 1u;
        if (llen > pkt_len - off) {
            return false;
        }
        if (w > 0u) {
            if (w + 1u >= out_cap) {
                return false;
            }
            if (out != NULL) {
                out[w] = '.';
            }
            w += 1u;
        }
        if (llen >= out_cap - w) {
            return false;
        }
        if (out != NULL) {
            memcpy(out + w, pkt + off, llen);
        }
        w += llen;
        off += llen;
    }
    return false;
}

static int32_t query_addrinfo_family(const char *host, size_t host_len, int family, DnsOut *out) {
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = family;
    hints.ai_socktype = SOCK_STREAM;
    struct addrinfo *res = NULL;
    int rc = getaddrinfo(host, NULL, &hints, &res);
    if (rc != 0) {
        switch (rc) {
            case EAI_NONAME:
#ifdef EAI_NODATA
            case EAI_NODATA:
#endif
                return ASPF_NET_DNS_NAME_ERROR;
            case EAI_AGAIN:
                return ASPF_NET_DNS_TRY_AGAIN;
            case EAI_MEMORY:
                return ASPF_NET_ERR_NOMEM;
            default:
                return ASPF_NET_DNS_SERVER_FAIL;
        }
    }
    uint8_t seen4[ASPF_NET_MAX_DNS_RECORDS][4];
    uint8_t seen6[ASPF_NET_MAX_DNS_RECORDS][16];
    size_t n4 = 0u;
    size_t n6 = 0u;
    for (struct addrinfo *it = res; it != NULL; it = it->ai_next) {
        if (it->ai_family == AF_INET && it->ai_addrlen >= sizeof(struct sockaddr_in)) {
            struct sockaddr_in sin;
            memcpy(&sin, it->ai_addr, sizeof(sin));
            uint8_t addr[4];
            memcpy(addr, &sin.sin_addr, 4u);
            bool dup = false;
            for (size_t i = 0; i < n4; ++i) {
                if (memcmp(seen4[i], addr, 4u) == 0) {
                    dup = true;
                    break;
                }
            }
            if (!dup && n4 < ASPF_NET_MAX_DNS_RECORDS) {
                memcpy(seen4[n4++], addr, 4u);
                dns_out_append_record(out, ASPF_NET_DNS_TYPE_A, ASPF_NET_DNS_DEFAULT_TTL, host, host_len, addr, 4u);
            }
        } else if (it->ai_family == AF_INET6 && it->ai_addrlen >= sizeof(struct sockaddr_in6)) {
            struct sockaddr_in6 sin6;
            memcpy(&sin6, it->ai_addr, sizeof(sin6));
            uint8_t addr[16];
            memcpy(addr, &sin6.sin6_addr, 16u);
            bool dup = false;
            for (size_t i = 0; i < n6; ++i) {
                if (memcmp(seen6[i], addr, 16u) == 0) {
                    dup = true;
                    break;
                }
            }
            if (!dup && n6 < ASPF_NET_MAX_DNS_RECORDS) {
                memcpy(seen6[n6++], addr, 16u);
                dns_out_append_record(out, ASPF_NET_DNS_TYPE_AAAA, ASPF_NET_DNS_DEFAULT_TTL, host, host_len, addr, 16u);
            }
        }
    }
    freeaddrinfo(res);
    return out->count > 0u ? ASPF_NET_OK : ASPF_NET_DNS_NO_RECORDS;
}

static int32_t query_res_nquery(const char *host, uint16_t rtype, DnsOut *out) {
    struct __res_state res;
    memset(&res, 0, sizeof(res));
    if (res_ninit(&res) != 0) {
        return ASPF_NET_DNS_SERVER_FAIL;
    }
    res.retrans = 2;
    res.retry = 1;
    uint8_t *reply = (uint8_t *)malloc(ASPF_NET_MAX_DNS_REPLY);
    if (reply == NULL) {
        res_ndestroy(&res);
        return ASPF_NET_ERR_NOMEM;
    }
    int n = res_nquery(&res, host, ASPF_NET_DNS_CLASS_IN, (int)rtype, reply, ASPF_NET_MAX_DNS_REPLY);
    int herr = res.res_h_errno;
    res_ndestroy(&res);
    if (n < 12) {
        free(reply);
        if (n < 0) {
            switch (herr) {
                case HOST_NOT_FOUND:
                    return ASPF_NET_DNS_NAME_ERROR;
                case NO_DATA:
                    return ASPF_NET_DNS_NO_RECORDS;
                case TRY_AGAIN:
                    return ASPF_NET_DNS_TRY_AGAIN;
                default:
                    return ASPF_NET_DNS_SERVER_FAIL;
            }
        }
        return ASPF_NET_DNS_FORMAT;
    }
    size_t pkt_len = (size_t)n;
    uint8_t rcode = reply[3] & 0x0Fu;
    if (rcode != 0u) {
        free(reply);
        switch (rcode) {
            case 1u: return ASPF_NET_DNS_FORMAT;
            case 2u: return ASPF_NET_DNS_SERVER_FAIL;
            case 3u: return ASPF_NET_DNS_NAME_ERROR;
            case 5u: return ASPF_NET_DNS_REFUSED;
            default: return ASPF_NET_DNS_SERVER_FAIL;
        }
    }
    uint16_t qdcount = rd_u16_be(reply + 4u);
    uint16_t ancount = rd_u16_be(reply + 6u);
    size_t off = 12u;
    for (uint16_t q = 0; q < qdcount; ++q) {
        if (!dns_read_name(reply, pkt_len, &off, NULL, 256u, NULL) || pkt_len - off < 4u) {
            free(reply);
            return ASPF_NET_DNS_FORMAT;
        }
        off += 4u;
    }
    char rr_name[256];
    char target[256];
    for (uint16_t a = 0; a < ancount; ++a) {
        size_t rr_name_len = 0u;
        if (!dns_read_name(reply, pkt_len, &off, rr_name, sizeof(rr_name), &rr_name_len)
            || pkt_len - off < 10u) {
            break;
        }
        uint16_t atype = rd_u16_be(reply + off);
        uint16_t aclass = rd_u16_be(reply + off + 2u);
        uint32_t ttl = rd_u32_be(reply + off + 4u);
        uint16_t rdlen = rd_u16_be(reply + off + 8u);
        off += 10u;
        if ((size_t)rdlen > pkt_len - off) {
            break;
        }
        size_t rd_off = off;
        off += (size_t)rdlen;
        if (aclass != ASPF_NET_DNS_CLASS_IN) {
            continue;
        }
        if (atype == ASPF_NET_DNS_TYPE_CNAME) {
            size_t t_off = rd_off;
            size_t t_len = 0u;
            if (dns_read_name(reply, pkt_len, &t_off, target, sizeof(target), &t_len)) {
                dns_out_append_record(out, ASPF_NET_DNS_TYPE_CNAME, ttl, rr_name, rr_name_len, (const uint8_t *)target, t_len);
            }
        } else if (atype == ASPF_NET_DNS_TYPE_SRV && rdlen >= 7u) {
            uint16_t prio = rd_u16_be(reply + rd_off);
            uint16_t weight = rd_u16_be(reply + rd_off + 2u);
            uint16_t port = rd_u16_be(reply + rd_off + 4u);
            size_t t_off = rd_off + 6u;
            size_t t_len = 0u;
            if (dns_read_name(reply, pkt_len, &t_off, target, sizeof(target), &t_len)) {
                uint8_t payload[6 + 256];
                wr_u16_le(payload, prio);
                wr_u16_le(payload + 2u, weight);
                wr_u16_le(payload + 4u, port);
                if (t_len > 0u) {
                    memcpy(payload + 6u, target, t_len);
                }
                dns_out_append_record(out, ASPF_NET_DNS_TYPE_SRV, ttl, rr_name, rr_name_len, payload, 6u + t_len);
            }
        } else if (atype == ASPF_NET_DNS_TYPE_TXT && rdlen > 0u) {
            size_t scan = rd_off;
            size_t end = rd_off + (size_t)rdlen;
            uint16_t str_count = 0u;
            bool valid = true;
            while (scan < end) {
                uint8_t slen = reply[scan++];
                if ((size_t)slen > end - scan) {
                    valid = false;
                    break;
                }
                scan += (size_t)slen;
                str_count += 1u;
            }
            if (valid && (size_t)rdlen + 2u <= UINT16_MAX) {
                uint8_t *tbuf = (uint8_t *)malloc((size_t)rdlen + 2u);
                if (tbuf == NULL) {
                    free(reply);
                    return ASPF_NET_ERR_NOMEM;
                }
                wr_u16_le(tbuf, str_count);
                memcpy(tbuf + 2u, reply + rd_off, rdlen);
                dns_out_append_record(out, ASPF_NET_DNS_TYPE_TXT, ttl, rr_name, rr_name_len, tbuf, (size_t)rdlen + 2u);
                free(tbuf);
            }
        } else if (atype == ASPF_NET_DNS_TYPE_A && rdlen == 4u) {
            dns_out_append_record(out, ASPF_NET_DNS_TYPE_A, ttl, rr_name, rr_name_len, reply + rd_off, 4u);
        } else if (atype == ASPF_NET_DNS_TYPE_AAAA && rdlen == 16u) {
            dns_out_append_record(out, ASPF_NET_DNS_TYPE_AAAA, ttl, rr_name, rr_name_len, reply + rd_off, 16u);
        }
    }
    free(reply);
    return out->count > 0u ? ASPF_NET_OK : ASPF_NET_DNS_NO_RECORDS;
}

int32_t aspf_net_dns_query(
    const uint8_t *name,
    uint32_t name_len,
    uint16_t record_type,
    uint32_t options,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)options;
    if (out_len == NULL) {
        return ASPF_NET_ERR_INVALID;
    }
    *out_len = 0u;
    if (name == NULL || name_len == 0u || name_len > ASPF_NET_MAX_DNS_NAME || has_ctl_or_nul(name, name_len)) {
        return ASPF_NET_DNS_INVALID_NAME;
    }
    if (out_buf == NULL || out_cap < 4u) {
        return ASPF_NET_ERR_BUFFER_TOO_SMALL;
    }
    char host[ASPF_NET_MAX_DNS_NAME + 1];
    memcpy(host, name, name_len);
    host[name_len] = '\0';

    DnsOut out;
    out.buf = out_buf;
    out.cap = out_cap;
    out.pos = 4u;
    out.count = 0u;
    out.overflow = false;

    int32_t rc = ASPF_NET_DNS_INVALID_TYPE;
    switch (record_type) {
        case ASPF_NET_DNS_TYPE_A:
            rc = query_addrinfo_family(host, name_len, AF_INET, &out);
            break;
        case ASPF_NET_DNS_TYPE_AAAA:
            rc = query_addrinfo_family(host, name_len, AF_INET6, &out);
            break;
        case ASPF_NET_DNS_TYPE_ANY: {
            int32_t r4 = query_addrinfo_family(host, name_len, AF_INET, &out);
            int32_t r6 = query_addrinfo_family(host, name_len, AF_INET6, &out);
            if (out.count > 0u) {
                rc = ASPF_NET_OK;
            } else {
                rc = r4 != ASPF_NET_OK ? r4 : r6;
            }
            break;
        }
        case ASPF_NET_DNS_TYPE_CNAME:
        case ASPF_NET_DNS_TYPE_TXT:
        case ASPF_NET_DNS_TYPE_SRV:
            rc = query_res_nquery(host, record_type, &out);
            break;
        default:
            return ASPF_NET_DNS_INVALID_TYPE;
    }
    if (out.overflow) {
        return ASPF_NET_ERR_BUFFER_TOO_SMALL;
    }
    if (rc != ASPF_NET_OK) {
        return rc;
    }
    wr_u32_le(out_buf, out.count);
    *out_len = out.pos;
    return ASPF_NET_OK;
}
