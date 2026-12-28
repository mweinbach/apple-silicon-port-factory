// SPDX-License-Identifier: MIT OR Apache-2.0
// Native Darwin C11 bridge for `WAVE_OP_NET_MIB_OP` (`0x1109`) on macOS & iOS.
// Uses strictly unprivileged `SOCK_DGRAM` (`IPPROTO_ICMP`/`IPPROTO_ICMPV6`) for
// loopback ICMP echo (never `SOCK_RAW`), `SOCK_STREAM` for HTTP.sys listeners
// and raw WebSocket streams, `sysctl` (`CTL_NET`/`CTL_HW`), `getifaddrs`,
// `getifmaddrs`, and (macOS-only, guarded) `libproc` for own-process sockets.
// All global symbols except `aspf_runner_net_mib_dispatch` are `static`.
#include "net_mib_bridge.h"

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <ifaddrs.h>
#include <limits.h>
#include <net/if.h>
#include <net/if_dl.h>
#include <net/if_types.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <pwd.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/sysctl.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if !defined(TARGET_OS_IPHONE)
#define TARGET_OS_IPHONE 0
#endif

#if !TARGET_OS_IPHONE && __has_include(<libproc.h>) && __has_include(<sys/proc_info.h>)
#include <libproc.h>
#include <sys/proc_info.h>
#define ASPF_HAS_LIBPROC 1
#else
#define ASPF_HAS_LIBPROC 0
#endif

#if !TARGET_OS_IPHONE && __has_include(<resolv.h>)
#include <resolv.h>
#define ASPF_HAS_RESOLV 1
#else
#define ASPF_HAS_RESOLV 0
#endif

#if defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE) && \
    __has_include(<net/if_media.h>) && __has_include(<CommonCrypto/CommonDigest.h>)
#include <CommonCrypto/CommonDigest.h>
#include <net/if_media.h>
#define ASPF_HAS_IF_MEDIA 1
#else
#define ASPF_HAS_IF_MEDIA 0
#endif

// Portable Darwin routing/sysctl constants (avoids private/missing iOS SDK headers).
#define D_WIN_AF_UNSPEC 0u
#define D_WIN_AF_INET 2u
#define D_WIN_AF_INET6 23u

#define D_PF_ROUTE 17
#define D_NET_RT_DUMP 1
#define D_NET_RT_FLAGS 2
#define D_RTM_VERSION 5u
#define D_RTM_GET 4u
#define D_RT_MSGHDR_LEN 92u
#define D_RTA_DST 0x1
#define D_RTA_GATEWAY 0x2
#define D_RTA_NETMASK 0x4
#define D_RTF_UP 0x1
#define D_RTF_GATEWAY 0x2
#define D_RTF_HOST 0x4
#define D_RTF_REJECT 0x8
#define D_RTF_LLINFO 0x400
#define D_RTF_BLACKHOLE 0x1000
#define D_RTF_WASCLONED 0x20000
#define D_RTF_MULTICAST 0x00800000
#define D_RTF_ROUTER 0x10000000
#define D_SIN_ROUTER 0x0001u
#define D_AF_LINK 18u

#define D_IPCTL_STATS 12
#define D_IPV6CTL_STATS 6
#define D_ICMPCTL_STATS 2
#define D_ICMPV6CTL_STATS 1
#define D_TCPCTL_STATS 4
#define D_UDPCTL_STATS 2

#define D_SIOCGIFAFLAG_IN6 0xc1206949UL
#define D_IN6_IFF_ANYCAST 0x0001u

// Win32 / IP Helper error codes.
#define W_ERROR_SUCCESS 0u
#define W_ERROR_FILE_NOT_FOUND 2u
#define W_ERROR_ACCESS_DENIED 5u
#define W_ERROR_INVALID_HANDLE 6u
#define W_ERROR_NOT_ENOUGH_MEMORY 8u
#define W_ERROR_INVALID_DATA 13u
#define W_ERROR_NOT_SUPPORTED 50u
#define W_ERROR_DEV_NOT_EXIST 55u
#define W_ERROR_INVALID_PARAMETER 87u
#define W_ERROR_INSUFFICIENT_BUFFER 122u
#define W_ERROR_NOT_FOUND 1168u
#define W_ERROR_IO_PENDING 997u
#define W_ERROR_TIMEOUT 1460u
#define W_ERROR_ADDRESS_ALREADY_ASSOC 10048u
#define W_IP_NO_RESOURCES 11006u
#define W_IP_BAD_OPTION 11007u
#define W_IP_PACKET_TOO_BIG 11009u
#define W_IP_REQ_TIMED_OUT 11010u
#define W_IP_GENERAL_FAILURE 11050u

#define D_NLNS_UNREACHABLE 0u
#define D_NLNS_REACHABLE 4u
#define D_NLNS_PERMANENT 6u

#define D_MAX_IO (8u * 1024u * 1024u)
#define D_MAX_ICMP 256u
#define D_MAX_HTTP_LISTENERS 64u
#define D_MAX_HTTP_CONNS 256u
#define D_MAX_WS_STREAMS 128u
#define D_MAX_KEY 256u

// ---------------------------------------------------------------------------
// Align-1 LE/BE helpers & growable byte buffer
// ---------------------------------------------------------------------------

static uint16_t rd_u16_le(const uint8_t *p) {
    return (uint16_t)((uint16_t)p[0] | ((uint16_t)p[1] << 8u));
}

static uint32_t rd_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8u) |
           ((uint32_t)p[2] << 16u) | ((uint32_t)p[3] << 24u);
}

static uint64_t rd_u64_le(const uint8_t *p) {
    return (uint64_t)rd_u32_le(p) | ((uint64_t)rd_u32_le(p + 4) << 32u);
}

static void wr_u16_le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xFFu);
    p[1] = (uint8_t)((v >> 8u) & 0xFFu);
}

static void wr_u32_le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xFFu);
    p[1] = (uint8_t)((v >> 8u) & 0xFFu);
    p[2] = (uint8_t)((v >> 16u) & 0xFFu);
    p[3] = (uint8_t)((v >> 24u) & 0xFFu);
}

static void wr_u64_le(uint8_t *p, uint64_t v) {
    wr_u32_le(p, (uint32_t)(v & 0xFFFFFFFFu));
    wr_u32_le(p + 4, (uint32_t)(v >> 32u));
}

typedef struct {
    uint8_t *data;
    size_t len;
    size_t cap;
    int oom;
} ByteBuf;

static int bb_reserve(ByteBuf *b, size_t extra) {
    if (b->oom) return 0;
    if (extra > D_MAX_IO || b->len > D_MAX_IO - extra) {
        b->oom = 1;
        return 0;
    }
    size_t need = b->len + extra;
    if (need <= b->cap) return 1;
    size_t ncap = b->cap == 0u ? 256u : b->cap;
    while (ncap < need) {
        ncap = ncap > (D_MAX_IO / 2u) ? D_MAX_IO : (ncap * 2u);
    }
    uint8_t *p = (uint8_t *)realloc(b->data, ncap);
    if (p == NULL) {
        b->oom = 1;
        return 0;
    }
    b->data = p;
    b->cap = ncap;
    return 1;
}

static void bb_push(ByteBuf *b, const void *src, size_t n) {
    if (n == 0u) return;
    if (!bb_reserve(b, n)) return;
    memcpy(b->data + b->len, src, n);
    b->len += n;
}

static void bb_push_zeros(ByteBuf *b, size_t n) {
    if (n == 0u) return;
    if (!bb_reserve(b, n)) return;
    memset(b->data + b->len, 0, n);
    b->len += n;
}

static void bb_u8(ByteBuf *b, uint8_t v) { bb_push(b, &v, 1u); }
static void bb_u16(ByteBuf *b, uint16_t v) {
    uint8_t t[2];
    wr_u16_le(t, v);
    bb_push(b, t, 2u);
}
static void bb_u32(ByteBuf *b, uint32_t v) {
    uint8_t t[4];
    wr_u32_le(t, v);
    bb_push(b, t, 4u);
}
static void bb_u64(ByteBuf *b, uint64_t v) {
    uint8_t t[8];
    wr_u64_le(t, v);
    bb_push(b, t, 8u);
}
static void bb_lp32(ByteBuf *b, const void *src, size_t n) {
    bb_u32(b, (uint32_t)n);
    bb_push(b, src, n);
}

static void bb_free(ByteBuf *b) {
    free(b->data);
    b->data = NULL;
    b->len = 0u;
    b->cap = 0u;
}

static int32_t finish_buf(const ByteBuf *b, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    if (b->oom) {
        rep[5] = W_ERROR_NOT_ENOUGH_MEMORY;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    rep[4] = (uint64_t)b->len;
    if (b->len > (size_t)out_cap) {
        rep[5] = W_ERROR_INSUFFICIENT_BUFFER;
        return ASPF_NET_MIB_BUFFER_TOO_SMALL;
    }
    if (b->len > 0u && out_buf != NULL) {
        memcpy(out_buf, b->data, b->len);
    }
    rep[5] = W_ERROR_SUCCESS;
    return ASPF_NET_MIB_OK;
}

static uint32_t errno_to_win32(int e) {
    switch (e) {
        case 0: return W_ERROR_SUCCESS;
        case ENOENT: return W_ERROR_FILE_NOT_FOUND;
        case EACCES:
        case EPERM: return W_ERROR_ACCESS_DENIED;
        case EBADF: return W_ERROR_INVALID_HANDLE;
        case ENOMEM:
        case ENOBUFS:
        case EMFILE:
        case ENFILE: return W_ERROR_NOT_ENOUGH_MEMORY;
        case EINVAL: return W_ERROR_INVALID_PARAMETER;
        case ENOTSUP:
        case EAFNOSUPPORT:
        case EPROTONOSUPPORT: return W_ERROR_NOT_SUPPORTED;
        case EADDRINUSE: return W_ERROR_ADDRESS_ALREADY_ASSOC;
        case ETIMEDOUT:
        case EAGAIN: return W_ERROR_TIMEOUT;
        default: return W_IP_GENERAL_FAILURE;
    }
}

static uint64_t make_luid(uint32_t if_type, uint32_t index) {
    return ((uint64_t)(if_type & 0xFFFFu) << 48u) | ((uint64_t)(index & 0xFFFFFFu) << 24u);
}

static uint32_t map_if_type(uint8_t sdl_type, uint32_t flags, const char *name) {
    if ((flags & IFF_LOOPBACK) != 0u || sdl_type == IFT_LOOP) return 24u;
    if (sdl_type == IFT_PPP) return 23u;
    if (sdl_type == 71u) return 71u;
    if (name != NULL && strncmp(name, "utun", 4u) == 0) return 131u;
    if (name != NULL && strncmp(name, "en", 2u) == 0) return 6u;
    return 6u;
}

static uint8_t count_prefix_v4(const uint8_t mask[4]) {
    uint8_t bits = 0u;
    for (int i = 0; i < 4; i++) {
        uint8_t m = mask[i];
        for (int b = 7; b >= 0; b--) {
            if ((m & (uint8_t)(1u << (unsigned)b)) != 0u) {
                bits++;
            } else {
                return bits;
            }
        }
    }
    return bits;
}

static uint8_t count_prefix_v6(const uint8_t mask[16], uint8_t *contig) {
    uint8_t bits = 0u;
    int seen_zero = 0;
    *contig = 1u;
    for (int i = 0; i < 16; i++) {
        uint8_t m = mask[i];
        for (int b = 7; b >= 0; b--) {
            if ((m & (uint8_t)(1u << (unsigned)b)) != 0u) {
                if (seen_zero) {
                    *contig = 0u;
                } else {
                    bits++;
                }
            } else {
                seen_zero = 1;
            }
        }
    }
    return bits;
}

static uint64_t mono_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0u;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static void set_cloexec_nosigpipe(int fd) {
    (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
#if defined(SO_NOSIGPIPE)
    int one = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, (socklen_t)sizeof(one));
#endif
}

static void set_nonblock(int fd) {
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl >= 0) {
        (void)fcntl(fd, F_SETFL, fl | O_NONBLOCK);
    }
}

static int is_sysctl_allowed(const int *mib, u_int cnt) {
    if (cnt < 2u || cnt > 8u) return 0;
    if (mib[0] == CTL_HW) {
        return cnt == 2u;
    }
    if (mib[0] == CTL_NET) {
        if (mib[1] == PF_INET || mib[1] == PF_INET6 || mib[1] == D_PF_ROUTE) {
            return 1;
        }
    }
    return 0;
}

static uint8_t *sysctl_alloc(int *mib, u_int cnt, size_t max_len, size_t *out_len, int *out_err) {
    size_t sz = 0u;
    *out_len = 0u;
    *out_err = 0;
    if (sysctl(mib, cnt, NULL, &sz, NULL, 0u) != 0) {
        *out_err = errno;
        return NULL;
    }
    if (sz == 0u) {
        uint8_t *empty = (uint8_t *)malloc(1u);
        if (empty == NULL) *out_err = ENOMEM;
        return empty;
    }
    size_t cap = sz + (sz / 4u) + 256u;
    if (cap > max_len) cap = max_len;
    if (sz > max_len) {
        *out_err = ENOMEM;
        return NULL;
    }
    for (int tries = 0; tries < 4; tries++) {
        uint8_t *buf = (uint8_t *)malloc(cap);
        if (buf == NULL) {
            *out_err = ENOMEM;
            return NULL;
        }
        size_t got = cap;
        if (sysctl(mib, cnt, buf, &got, NULL, 0u) == 0) {
            *out_len = got;
            return buf;
        }
        int e = errno;
        free(buf);
        if (e != ENOMEM || cap >= max_len) {
            *out_err = e;
            return NULL;
        }
        cap = cap > (max_len / 2u) ? max_len : (cap * 2u);
    }
    *out_err = ENOMEM;
    return NULL;
}

static size_t darwin_sa_step(uint8_t sa_len) {
    if (sa_len == 0u) return 4u;
    return (((size_t)sa_len + 3u) & ~(size_t)3u);
}

// ---------------------------------------------------------------------------
// Subop 0: allowlisted sysctl
// ---------------------------------------------------------------------------

static int32_t op_sysctl_query(
    uint64_t limit,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep
) {
    if (in_buf == NULL || in_len < 8u || in_len > 32u || (in_len % 4u) != 0u) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    int mib[8];
    u_int cnt = (u_int)(in_len / 4u);
    for (u_int i = 0u; i < cnt; i++) {
        mib[i] = (int)(int32_t)rd_u32_le(in_buf + i * 4u);
    }
    if (!is_sysctl_allowed(mib, cnt)) {
        rep[5] = W_ERROR_ACCESS_DENIED;
        return ASPF_NET_MIB_ACCESS_DENIED;
    }
    size_t max_len = (limit == 0u || limit > D_MAX_IO) ? D_MAX_IO : (size_t)limit;
    size_t got = 0u;
    int err = 0;
    uint8_t *buf = sysctl_alloc(mib, cnt, max_len, &got, &err);
    if (buf == NULL) {
        rep[5] = errno_to_win32(err);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    rep[4] = (uint64_t)got;
    int32_t rc = ASPF_NET_MIB_OK;
    if (got > (size_t)out_cap) {
        rep[5] = W_ERROR_INSUFFICIENT_BUFFER;
        rc = ASPF_NET_MIB_BUFFER_TOO_SMALL;
    } else if (got > 0u && out_buf != NULL) {
        memcpy(out_buf, buf, got);
        rep[5] = W_ERROR_SUCCESS;
    } else {
        rep[5] = W_ERROR_SUCCESS;
    }
    free(buf);
    return rc;
}

// ---------------------------------------------------------------------------
// Interface summary helper (for routes/neighbours/stats/subop 1)
// ---------------------------------------------------------------------------

typedef struct {
    char name[IFNAMSIZ];
    uint32_t index;
    uint32_t flags;
    uint32_t if_type;
    uint32_t mtu;
    uint64_t speed;
    uint64_t luid;
    uint8_t mac[32];
    uint8_t mac_len;
    uint8_t is_loopback;
} IfInfo;

static IfInfo *collect_if_infos(size_t *out_cnt, struct ifaddrs *list) {
    *out_cnt = 0u;
    size_t cap = 16u;
    IfInfo *arr = (IfInfo *)calloc(cap, sizeof(IfInfo));
    if (arr == NULL) return NULL;
    for (struct ifaddrs *ifa = list; ifa != NULL; ifa = ifa->ifa_next) {
        if (ifa->ifa_name == NULL) continue;
        unsigned idx = if_nametoindex(ifa->ifa_name);
        if (idx == 0u) continue;
        size_t pos = *out_cnt;
        for (size_t i = 0u; i < *out_cnt; i++) {
            if (arr[i].index == (uint32_t)idx) {
                pos = i;
                break;
            }
        }
        if (pos == *out_cnt) {
            if (*out_cnt == cap) {
                size_t ncap = cap * 2u;
                IfInfo *na = (IfInfo *)realloc(arr, ncap * sizeof(IfInfo));
                if (na == NULL) {
                    free(arr);
                    *out_cnt = 0u;
                    return NULL;
                }
                arr = na;
                cap = ncap;
            }
            memset(&arr[pos], 0, sizeof(IfInfo));
            snprintf(arr[pos].name, sizeof(arr[pos].name), "%s", ifa->ifa_name);
            arr[pos].index = (uint32_t)idx;
            arr[pos].flags = ifa->ifa_flags;
            arr[pos].is_loopback = (ifa->ifa_flags & IFF_LOOPBACK) != 0u ? 1u : 0u;
            arr[pos].if_type = map_if_type(0u, ifa->ifa_flags, ifa->ifa_name);
            arr[pos].mtu = arr[pos].is_loopback ? 16384u : 1500u;
            arr[pos].luid = make_luid(arr[pos].if_type, arr[pos].index);
            (*out_cnt)++;
        }
        if (ifa->ifa_addr != NULL && ifa->ifa_addr->sa_family == AF_LINK) {
            struct sockaddr_dl sdl;
            memset(&sdl, 0, sizeof(sdl));
            size_t clen = ifa->ifa_addr->sa_len;
            if (clen > sizeof(sdl)) clen = sizeof(sdl);
            memcpy(&sdl, ifa->ifa_addr, clen);
            arr[pos].if_type = map_if_type(sdl.sdl_type, arr[pos].flags, arr[pos].name);
            arr[pos].is_loopback = ((arr[pos].flags & IFF_LOOPBACK) != 0u || arr[pos].if_type == 24u) ? 1u : 0u;
            arr[pos].luid = make_luid(arr[pos].if_type, arr[pos].index);
            size_t alen = sdl.sdl_alen;
            if (alen > 32u) alen = 32u;
            size_t aoff = offsetof(struct sockaddr_dl, sdl_data) + (size_t)sdl.sdl_nlen;
            if (alen > 0u && aoff + alen <= (size_t)ifa->ifa_addr->sa_len) {
                memcpy(arr[pos].mac, ((const uint8_t *)ifa->ifa_addr) + aoff, alen);
                arr[pos].mac_len = (uint8_t)alen;
            }
            if (ifa->ifa_data != NULL) {
                struct if_data ifd;
                memcpy(&ifd, ifa->ifa_data, sizeof(ifd));
                if (ifd.ifi_mtu > 0u) arr[pos].mtu = ifd.ifi_mtu;
                arr[pos].speed = ifd.ifi_baudrate;
            }
        }
    }
    return arr;
}

static const IfInfo *find_if(const IfInfo *arr, size_t cnt, uint32_t idx) {
    for (size_t i = 0u; i < cnt; i++) {
        if (arr[i].index == idx) return &arr[i];
    }
    return NULL;
}

static int32_t op_enum_interfaces(uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list) != 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    size_t cnt = 0u;
    IfInfo *infos = collect_if_infos(&cnt, list);
    ByteBuf b = {0};
    bb_u32(&b, (uint32_t)cnt);
    for (size_t i = 0u; i < cnt; i++) {
        const IfInfo *inf = &infos[i];
        bb_u32(&b, inf->index);
        bb_u32(&b, inf->flags);
        bb_u32(&b, inf->if_type);
        bb_u32(&b, inf->mtu);
        bb_u64(&b, inf->luid);
        bb_u64(&b, inf->speed);
        bb_u8(&b, inf->mac_len);
        bb_push_zeros(&b, 3u);
        bb_push(&b, inf->mac, 32u);
        size_t nlen = strlen(inf->name);
        bb_u16(&b, (uint16_t)nlen);
        bb_push(&b, inf->name, nlen);
        size_t v4_pos = b.len;
        bb_u16(&b, 0u);
        uint16_t n_v4 = 0u;
        for (struct ifaddrs *ifa = list; ifa != NULL; ifa = ifa->ifa_next) {
            if (ifa->ifa_name == NULL || strcmp(ifa->ifa_name, inf->name) != 0) continue;
            if (ifa->ifa_addr == NULL || ifa->ifa_addr->sa_family != AF_INET) continue;
            struct sockaddr_in sin;
            memcpy(&sin, ifa->ifa_addr, sizeof(sin));
            uint8_t mask[4] = {255u, 255u, 255u, 255u};
            if (ifa->ifa_netmask != NULL && ifa->ifa_netmask->sa_len >= 8u) {
                struct sockaddr_in sm;
                memcpy(&sm, ifa->ifa_netmask, sizeof(sm));
                memcpy(mask, &sm.sin_addr, 4u);
            }
            bb_push(&b, &sin.sin_addr, 4u);
            bb_push(&b, mask, 4u);
            bb_u8(&b, count_prefix_v4(mask));
            bb_push_zeros(&b, 3u);
            n_v4++;
        }
        if (!b.oom && v4_pos + 2u <= b.len) wr_u16_le(b.data + v4_pos, n_v4);
        size_t v6_pos = b.len;
        bb_u16(&b, 0u);
        uint16_t n_v6 = 0u;
        for (struct ifaddrs *ifa = list; ifa != NULL; ifa = ifa->ifa_next) {
            if (ifa->ifa_name == NULL || strcmp(ifa->ifa_name, inf->name) != 0) continue;
            if (ifa->ifa_addr == NULL || ifa->ifa_addr->sa_family != AF_INET6) continue;
            struct sockaddr_in6 sin6;
            memcpy(&sin6, ifa->ifa_addr, sizeof(sin6));
            uint8_t addr[16];
            memcpy(addr, &sin6.sin6_addr, 16u);
            uint32_t scope = sin6.sin6_scope_id;
            if (addr[0] == 0xFEu && (addr[1] & 0xC0u) == 0x80u) {
                if (scope == 0u) scope = inf->index;
                addr[2] = 0u;
                addr[3] = 0u;
            }
            uint8_t mask[16];
            memset(mask, 0xFF, 16u);
            if (ifa->ifa_netmask != NULL && ifa->ifa_netmask->sa_len >= 24u) {
                struct sockaddr_in6 sm6;
                memcpy(&sm6, ifa->ifa_netmask, sizeof(sm6));
                memcpy(mask, &sm6.sin6_addr, 16u);
            }
            uint8_t contig = 1u;
            uint8_t plen = count_prefix_v6(mask, &contig);
            bb_push(&b, addr, 16u);
            bb_u32(&b, scope);
            bb_u8(&b, plen);
            bb_u8(&b, contig);
            bb_push_zeros(&b, 2u);
            n_v6++;
        }
        if (!b.oom && v6_pos + 2u <= b.len) wr_u16_le(b.data + v6_pos, n_v6);
    }
    free(infos);
    freeifaddrs(list);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

// ---------------------------------------------------------------------------
// Subop 2: read_anycast_v6
// ---------------------------------------------------------------------------

static int32_t op_anycast_v6(uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list) != 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    int fd = socket(AF_INET6, SOCK_DGRAM, 0);
    if (fd < 0) {
        freeifaddrs(list);
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    set_cloexec_nosigpipe(fd);
    size_t cnt = 0u;
    IfInfo *infos = collect_if_infos(&cnt, list);
    ByteBuf b = {0};
    bb_u32(&b, 0u);
    uint32_t found = 0u;
    for (struct ifaddrs *ifa = list; ifa != NULL; ifa = ifa->ifa_next) {
        if (ifa->ifa_name == NULL || ifa->ifa_addr == NULL || ifa->ifa_addr->sa_family != AF_INET6) continue;
        // Darwin `struct in6_ifreq`: 16B ifr_name + 28B sockaddr_in6 (44B total; ioctl takes 288B pad-safe union).
        uint8_t req[288];
        memset(req, 0, sizeof(req));
        snprintf((char *)req, IFNAMSIZ, "%s", ifa->ifa_name);
        memcpy(req + IFNAMSIZ, ifa->ifa_addr, sizeof(struct sockaddr_in6));
        if (ioctl(fd, D_SIOCGIFAFLAG_IN6, req) != 0) continue;
        uint32_t flags6 = rd_u32_le(req + IFNAMSIZ);
        if ((flags6 & D_IN6_IFF_ANYCAST) == 0u) continue;
        struct sockaddr_in6 sin6;
        memcpy(&sin6, ifa->ifa_addr, sizeof(sin6));
        uint8_t addr[16];
        memcpy(addr, &sin6.sin6_addr, 16u);
        uint32_t idx = (uint32_t)if_nametoindex(ifa->ifa_name);
        uint32_t scope = sin6.sin6_scope_id;
        if (addr[0] == 0xFEu && (addr[1] & 0xC0u) == 0x80u) {
            if (scope == 0u) scope = idx;
            addr[2] = 0u;
            addr[3] = 0u;
        }
        const IfInfo *inf = find_if(infos, cnt, idx);
        uint64_t luid = inf != NULL ? inf->luid : make_luid(6u, idx);
        bb_push(&b, addr, 16u);
        bb_u32(&b, scope);
        bb_u32(&b, idx);
        bb_u64(&b, luid);
        found++;
    }
    if (!b.oom && b.len >= 4u) wr_u32_le(b.data, found);
    close(fd);
    free(infos);
    freeifaddrs(list);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

// ---------------------------------------------------------------------------
// Subops 3 & 5: IPv4 / NetIO routes via PF_ROUTE NET_RT_DUMP
// ---------------------------------------------------------------------------

typedef struct {
    uint8_t prefix[16];
    uint8_t next_hop[16];
    uint8_t prefix_len;
    uint8_t is_v6;
    uint8_t is_gateway;
    uint8_t is_loopback;
    uint32_t if_index;
    uint64_t luid;
    uint32_t metric;
} ParsedRoute;

static int parse_mask_network(
    uint8_t *prefix,
    size_t nbytes,
    int32_t flags,
    const uint8_t *mask,
    size_t mask_len,
    size_t sa_off,
    uint8_t *out_plen
) {
    if ((flags & D_RTF_HOST) != 0) {
        *out_plen = (uint8_t)(nbytes * 8u);
        return 1;
    }
    int is_default = 1;
    for (size_t i = 0u; i < nbytes; i++) {
        if (prefix[i] != 0u) { is_default = 0; break; }
    }
    if (mask == NULL) {
        *out_plen = 0u;
        return is_default;
    }
    uint8_t width = 0u;
    for (size_t i = 0u; i < nbytes; i++) {
        uint8_t m = (sa_off + i < mask_len) ? mask[sa_off + i] : 0u;
        uint8_t ones = 0u;
        int seen_zero = 0;
        for (int b = 7; b >= 0; b--) {
            if ((m & (uint8_t)(1u << (unsigned)b)) != 0u) {
                if (seen_zero) return 0;
                ones++;
            } else {
                seen_zero = 1;
            }
        }
        if (m != 0u && width != (uint8_t)(i * 8u)) return 0;
        width = (uint8_t)(width + ones);
        prefix[i] &= m;
    }
    *out_plen = width;
    return (width != 0u || is_default);
}

static void collect_routes_af(
    int af,
    const IfInfo *infos,
    size_t icnt,
    ParsedRoute **arr,
    size_t *rcnt,
    size_t *rcap
) {
    int mib[6] = {CTL_NET, D_PF_ROUTE, 0, af, D_NET_RT_DUMP, 0};
    size_t dlen = 0u;
    int err = 0;
    uint8_t *dump = sysctl_alloc(mib, 6u, D_MAX_IO, &dlen, &err);
    if (dump == NULL) return;
    int is_v6 = (af == AF_INET6);
    size_t nbytes = is_v6 ? 16u : 4u;
    size_t sa_off = is_v6 ? 8u : 4u;
    size_t pos = 0u;
    while (pos + D_RT_MSGHDR_LEN <= dlen) {
        const uint8_t *rec = dump + pos;
        uint16_t mlen = rd_u16_le(rec);
        if (mlen < D_RT_MSGHDR_LEN || pos + (size_t)mlen > dlen) break;
        pos += (size_t)mlen;
        if (rec[2] != D_RTM_VERSION || rec[3] != D_RTM_GET) continue;
        uint32_t idx = (uint32_t)rd_u16_le(rec + 4u);
        int32_t flags = (int32_t)rd_u32_le(rec + 8u);
        int32_t addrs = (int32_t)rd_u32_le(rec + 12u);
        int32_t hidden = D_RTF_REJECT | D_RTF_BLACKHOLE | D_RTF_WASCLONED;
        if (idx == 0u || (flags & D_RTF_UP) == 0 || (flags & hidden) != 0) continue;
        if ((flags & (D_RTF_GATEWAY | D_RTF_MULTICAST)) == (D_RTF_GATEWAY | D_RTF_MULTICAST)) continue;
        if ((addrs & (D_RTA_DST | D_RTA_GATEWAY)) != (D_RTA_DST | D_RTA_GATEWAY)) continue;
        const IfInfo *inf = find_if(infos, icnt, idx);
        if (inf == NULL) continue;
        const uint8_t *p = rec + D_RT_MSGHDR_LEN;
        const uint8_t *end = rec + mlen;
        const uint8_t *dst = NULL, *gw = NULL, *mask = NULL;
        size_t dst_len = 0u, gw_len = 0u, mask_len = 0u;
        for (int bit = 0; bit < 3 && p < end; bit++) {
            if ((addrs & (1 << bit)) == 0) continue;
            uint8_t sl = p[0];
            size_t step = darwin_sa_step(sl);
            if ((size_t)(end - p) < step) { p = end; break; }
            if (bit == 0) { dst = p; dst_len = sl; }
            else if (bit == 1) { gw = p; gw_len = sl; }
            else if (bit == 2) { mask = p; mask_len = sl; }
            p += step;
        }
        if (dst == NULL || dst_len < sa_off + nbytes || dst[1] != (uint8_t)af) continue;
        uint8_t pfx[16] = {0};
        memcpy(pfx, dst + sa_off, nbytes);
        if (is_v6 && pfx[0] == 0xFEu && (pfx[1] & 0xC0u) == 0x80u) { pfx[2] = 0u; pfx[3] = 0u; }
        uint8_t plen = 0u;
        if (!parse_mask_network(pfx, nbytes, flags, mask, mask_len, sa_off, &plen)) continue;
        uint8_t nh[16] = {0};
        uint8_t is_gw = 0u;
        if ((flags & D_RTF_GATEWAY) != 0 && gw != NULL && gw_len >= sa_off + nbytes && gw[1] == (uint8_t)af) {
            memcpy(nh, gw + sa_off, nbytes);
            if (is_v6 && nh[0] == 0xFEu && (nh[1] & 0xC0u) == 0x80u) { nh[2] = 0u; nh[3] = 0u; }
            for (size_t k = 0u; k < nbytes; k++) {
                if (nh[k] != 0u) { is_gw = 1u; break; }
            }
        }
        uint32_t metric = rd_u32_le(rec + 44u);
        int dup = 0;
        for (size_t k = 0u; k < *rcnt; k++) {
            const ParsedRoute *e = &(*arr)[k];
            if (e->is_v6 == (uint8_t)is_v6 && e->if_index == idx && e->prefix_len == plen &&
                memcmp(e->prefix, pfx, nbytes) == 0 && memcmp(e->next_hop, nh, nbytes) == 0) {
                dup = 1;
                break;
            }
        }
        if (dup) continue;
        if (*rcnt == *rcap) {
            size_t ncap = (*rcap == 0u) ? 32u : (*rcap * 2u);
            if (ncap > 16384u) break;
            ParsedRoute *na = (ParsedRoute *)realloc(*arr, ncap * sizeof(ParsedRoute));
            if (na == NULL) break;
            *arr = na;
            *rcap = ncap;
        }
        ParsedRoute *r = &(*arr)[(*rcnt)++];
        memset(r, 0, sizeof(*r));
        memcpy(r->prefix, pfx, nbytes);
        memcpy(r->next_hop, nh, nbytes);
        r->prefix_len = plen;
        r->is_v6 = (uint8_t)is_v6;
        r->is_gateway = is_gw;
        r->is_loopback = inf->is_loopback;
        r->if_index = idx;
        r->luid = inf->luid;
        r->metric = metric;
    }
    free(dump);
}

static int32_t op_ipv4_routes(uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list) != 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    size_t icnt = 0u;
    IfInfo *infos = collect_if_infos(&icnt, list);
    ParsedRoute *routes = NULL;
    size_t rcnt = 0u, rcap = 0u;
    collect_routes_af(AF_INET, infos, icnt, &routes, &rcnt, &rcap);
    ByteBuf b = {0};
    bb_u32(&b, (uint32_t)rcnt);
    for (size_t i = 0u; i < rcnt; i++) {
        const ParsedRoute *r = &routes[i];
        bb_push(&b, r->prefix, 4u);
        bb_u8(&b, r->prefix_len);
        bb_u8(&b, r->is_gateway);
        bb_u8(&b, r->is_loopback);
        bb_u8(&b, 0u);
        bb_push(&b, r->next_hop, 4u);
        bb_u32(&b, r->if_index);
        bb_u64(&b, r->luid);
        bb_u32(&b, r->metric);
        bb_u32(&b, 0u);
    }
    free(routes);
    free(infos);
    freeifaddrs(list);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

static void push_sockaddr_inet(ByteBuf *b, int is_v6, const uint8_t *ip, uint32_t scope) {
    uint8_t sa[28];
    memset(sa, 0, sizeof(sa));
    if (is_v6) {
        wr_u16_le(sa, (uint16_t)D_WIN_AF_INET6);
        memcpy(sa + 8u, ip, 16u);
        wr_u32_le(sa + 24u, scope);
    } else {
        wr_u16_le(sa, (uint16_t)D_WIN_AF_INET);
        memcpy(sa + 4u, ip, 4u);
    }
    bb_push(b, sa, 28u);
}

static int32_t op_netio_routes(uint64_t family, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    if (family != D_WIN_AF_UNSPEC && family != D_WIN_AF_INET && family != D_WIN_AF_INET6) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list) != 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    size_t icnt = 0u;
    IfInfo *infos = collect_if_infos(&icnt, list);
    ParsedRoute *routes = NULL;
    size_t rcnt = 0u, rcap = 0u;
    if (family == D_WIN_AF_UNSPEC || family == D_WIN_AF_INET) {
        collect_routes_af(AF_INET, infos, icnt, &routes, &rcnt, &rcap);
    }
    if (family == D_WIN_AF_UNSPEC || family == D_WIN_AF_INET6) {
        collect_routes_af(AF_INET6, infos, icnt, &routes, &rcnt, &rcap);
    }
    ByteBuf b = {0};
    bb_u32(&b, (uint32_t)rcnt);
    for (size_t i = 0u; i < rcnt; i++) {
        const ParsedRoute *r = &routes[i];
        uint32_t nh_scope = (r->is_v6 && r->is_gateway && r->next_hop[0] == 0xFEu && (r->next_hop[1] & 0xC0u) == 0x80u) ? r->if_index : 0u;
        bb_u64(&b, r->luid);
        bb_u32(&b, r->if_index);
        push_sockaddr_inet(&b, r->is_v6, r->prefix, 0u);
        bb_u8(&b, r->prefix_len);
        bb_push_zeros(&b, 3u);
        push_sockaddr_inet(&b, r->is_v6, r->next_hop, nh_scope);
        bb_u32(&b, r->metric);
        bb_u32(&b, r->is_gateway ? 3u : 2u); // MIB_IPPROTO_NETMGMT / LOCAL
        bb_u8(&b, r->is_loopback);
        bb_u8(&b, 1u);
        bb_u8(&b, 0u);
        bb_u8(&b, 0u);
        bb_u32(&b, 0u);
        bb_u32(&b, 0u);
        bb_u32(&b, 0u);
    }
    free(routes);
    free(infos);
    freeifaddrs(list);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

// ---------------------------------------------------------------------------
// Subop 4: ARP/NDP neighbors via PF_ROUTE NET_RT_FLAGS RTF_LLINFO
// ---------------------------------------------------------------------------

static void collect_neighbours_af(
    int af,
    const IfInfo *infos,
    size_t icnt,
    ByteBuf *b,
    uint32_t *out_cnt
) {
    int mib[6] = {CTL_NET, D_PF_ROUTE, 0, af, D_NET_RT_FLAGS, D_RTF_LLINFO};
    size_t dlen = 0u;
    int err = 0;
    uint8_t *dump = sysctl_alloc(mib, 6u, D_MAX_IO, &dlen, &err);
    if (dump == NULL) return;
    int is_v6 = (af == AF_INET6);
    size_t nbytes = is_v6 ? 16u : 4u;
    size_t sa_off = is_v6 ? 8u : 4u;
    size_t pos = 0u;
    while (pos + D_RT_MSGHDR_LEN <= dlen) {
        const uint8_t *rec = dump + pos;
        uint16_t mlen = rd_u16_le(rec);
        if (mlen < D_RT_MSGHDR_LEN || pos + (size_t)mlen > dlen) break;
        pos += (size_t)mlen;
        if (rec[2] != D_RTM_VERSION) continue;
        int32_t flags = (int32_t)rd_u32_le(rec + 8u);
        int32_t addrs = (int32_t)rd_u32_le(rec + 12u);
        if ((flags & D_RTF_LLINFO) == 0 || (addrs & (D_RTA_DST | D_RTA_GATEWAY)) != (D_RTA_DST | D_RTA_GATEWAY)) continue;
        const uint8_t *p = rec + D_RT_MSGHDR_LEN;
        size_t rem = (size_t)mlen - D_RT_MSGHDR_LEN;
        if (rem < 1u) continue;
        uint8_t dl = p[0];
        size_t dstep = darwin_sa_step(dl);
        if (rem < dstep + 1u || dl < sa_off + nbytes || p[1] != (uint8_t)af) continue;
        const uint8_t *link = p + dstep;
        uint8_t ll = link[0];
        if (rem - dstep < (size_t)ll || ll < 8u || link[1] != D_AF_LINK) continue;
        uint32_t idx = (uint32_t)rd_u16_le(link + 2u);
        const IfInfo *inf = find_if(infos, icnt, idx);
        if (inf == NULL) continue;
        size_t moff = 8u + (size_t)link[5];
        size_t mlen_mac = (size_t)link[6];
        if (mlen_mac == 0u || mlen_mac > 32u || moff + mlen_mac > (size_t)ll) continue;
        uint8_t ip[16] = {0};
        memcpy(ip, p + sa_off, nbytes);
        uint32_t scope = 0u;
        if (is_v6 && ip[0] == 0xFEu && (ip[1] & 0xC0u) == 0x80u) {
            scope = idx;
            ip[2] = 0u;
            ip[3] = 0u;
        }
        int32_t expire = (int32_t)rd_u32_le(rec + 48u);
        uint32_t state = (flags & D_RTF_REJECT) != 0 ? D_NLNS_UNREACHABLE
                       : (expire == 0 ? D_NLNS_PERMANENT : D_NLNS_REACHABLE);
        uint8_t nflags = ((flags & D_RTF_ROUTER) != 0) ? 1u : 0u;
        if (!is_v6 && dl >= 16u && (rd_u16_le(p + 14u) & D_SIN_ROUTER) != 0u) nflags |= 1u;
        if (state == D_NLNS_UNREACHABLE) nflags |= 2u;
        push_sockaddr_inet(b, is_v6, ip, scope);
        bb_u32(b, idx);
        bb_u64(b, inf->luid);
        uint8_t mac[32] = {0};
        memcpy(mac, link + moff, mlen_mac);
        bb_push(b, mac, 32u);
        bb_u32(b, (uint32_t)mlen_mac);
        bb_u32(b, state);
        bb_u8(b, nflags);
        bb_push_zeros(b, 3u);
        bb_u32(b, 0u);
        (*out_cnt)++;
    }
    free(dump);
}

static int32_t op_netio_neighbours(uint64_t family, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    if (family != D_WIN_AF_UNSPEC && family != D_WIN_AF_INET && family != D_WIN_AF_INET6) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list) != 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    size_t icnt = 0u;
    IfInfo *infos = collect_if_infos(&icnt, list);
    ByteBuf b = {0};
    bb_u32(&b, 0u);
    uint32_t cnt = 0u;
    if (family == D_WIN_AF_UNSPEC || family == D_WIN_AF_INET) {
        collect_neighbours_af(AF_INET, infos, icnt, &b, &cnt);
    }
    if (family == D_WIN_AF_UNSPEC || family == D_WIN_AF_INET6) {
        collect_neighbours_af(AF_INET6, infos, icnt, &b, &cnt);
    }
    if (!b.oom && b.len >= 4u) wr_u32_le(b.data, cnt);
    free(infos);
    freeifaddrs(list);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

// ---------------------------------------------------------------------------
// Subops 6..=9: MIB ICMP / IP / TCP / UDP stats (raw Darwin offsets)
// ---------------------------------------------------------------------------

static int32_t op_icmp_stats(uint64_t family, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    int is_v6 = (family == D_WIN_AF_INET6);
    if (!is_v6 && family != D_WIN_AF_INET) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    int mib[4] = {
        CTL_NET,
        is_v6 ? PF_INET6 : PF_INET,
        is_v6 ? IPPROTO_ICMPV6 : IPPROTO_ICMP,
        is_v6 ? D_ICMPV6CTL_STATS : D_ICMPCTL_STATS,
    };
    size_t rlen = 0u;
    int err = 0;
    uint8_t *raw = sysctl_alloc(mib, 4u, 65536u, &rlen, &err);
    if (raw == NULL) {
        rep[5] = errno_to_win32(err);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    uint32_t in_hist[256] = {0};
    uint32_t out_hist[256] = {0};
    uint32_t in_msgs = 0u, in_errs = 0u, out_msgs = 0u, out_errs = 0u;
    int ok = 0;
    if (!is_v6 && rlen >= 90u * 4u) {
        out_errs = rd_u32_le(raw + 4u) + rd_u32_le(raw + 8u);
        for (size_t i = 0u; i < 41u; i++) {
            out_hist[i] = rd_u32_le(raw + (3u + i) * 4u);
            out_msgs += out_hist[i];
            in_hist[i] = rd_u32_le(raw + (49u + i) * 4u);
            in_msgs += in_hist[i];
        }
        for (size_t i = 44u; i < 48u; i++) in_errs += rd_u32_le(raw + i * 4u);
        in_msgs += in_errs;
        out_msgs += out_errs;
        ok = 1;
    } else if (is_v6 && rlen >= 521u * 8u) {
        out_errs = (uint32_t)rd_u64_le(raw + 8u) + (uint32_t)rd_u64_le(raw + 16u);
        for (size_t i = 0u; i < 256u; i++) {
            out_hist[i] = (uint32_t)rd_u64_le(raw + (3u + i) * 8u);
            out_msgs += out_hist[i];
            in_hist[i] = (uint32_t)rd_u64_le(raw + (264u + i) * 8u);
            in_msgs += in_hist[i];
        }
        for (size_t i = 259u; i < 263u; i++) in_errs += (uint32_t)rd_u64_le(raw + i * 8u);
        in_errs += (uint32_t)rd_u64_le(raw + 520u * 8u);
        in_msgs += in_errs;
        out_msgs += out_errs;
        ok = 1;
    }
    free(raw);
    if (!ok) {
        rep[5] = W_ERROR_INVALID_DATA;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    ByteBuf b = {0};
    bb_u32(&b, in_msgs);
    bb_u32(&b, in_errs);
    bb_u32(&b, out_msgs);
    bb_u32(&b, out_errs);
    for (size_t i = 0u; i < 256u; i++) bb_u32(&b, in_hist[i]);
    for (size_t i = 0u; i < 256u; i++) bb_u32(&b, out_hist[i]);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

static int read_sysctl_i32(const char *name, int32_t fallback) {
    int32_t v = fallback;
    size_t sz = sizeof(v);
    if (sysctlbyname(name, &v, &sz, NULL, 0u) == 0 && sz == sizeof(v)) return v;
    return fallback;
}

#if ASPF_HAS_LIBPROC
static uint32_t map_tcp_state(int s) {
    switch (s) {
        case 0: return 1u;
        case 1: return 2u;
        case 2: return 3u;
        case 3: return 4u;
        case 4: return 5u;
        case 5: return 8u;
        case 6: return 6u;
        case 7: return 9u;
        case 8: return 10u;
        case 9: return 7u;
        case 10: return 11u;
        default: return 1u;
    }
}
#endif

static void count_own_endpoints(int want_tcp, uint32_t *out_v4, uint32_t *out_v6) {
    *out_v4 = 0u;
    *out_v6 = 0u;
#if ASPF_HAS_LIBPROC
    pid_t pid = getpid();
    int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0u, NULL, 0);
    if (bytes <= 0) return;
    size_t ncap = (size_t)bytes / sizeof(struct proc_fdinfo) + 16u;
    struct proc_fdinfo *fds = (struct proc_fdinfo *)calloc(ncap, sizeof(struct proc_fdinfo));
    if (fds == NULL) return;
    int got = proc_pidinfo(pid, PROC_PIDLISTFDS, 0u, fds, (int)(ncap * sizeof(struct proc_fdinfo)));
    size_t cnt = got > 0 ? (size_t)got / sizeof(struct proc_fdinfo) : 0u;
    for (size_t i = 0u; i < cnt; i++) {
        if (fds[i].proc_fdtype != PROX_FDTYPE_SOCKET) continue;
        struct socket_fdinfo si;
        if (proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDSOCKETINFO, &si, (int)sizeof(si)) != (int)sizeof(si)) continue;
        int fam = si.psi.soi_family;
        if (fam != AF_INET && fam != AF_INET6) continue;
        int is_tcp = (si.psi.soi_kind == SOCKINFO_TCP);
        if (want_tcp) {
            if (!is_tcp) continue;
            uint32_t st = map_tcp_state(si.psi.soi_proto.pri_tcp.tcpsi_state);
            if (st != 5u && st != 8u) continue;
        } else {
            if (si.psi.soi_kind != SOCKINFO_IN || si.psi.soi_protocol != IPPROTO_UDP) continue;
        }
        if (fam == AF_INET) (*out_v4)++;
        else (*out_v6)++;
    }
    free(fds);
#else
    (void)want_tcp;
#endif
}

static int32_t op_ip_stats(uint64_t family, uint64_t ttl_override, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    int is_v6 = (family == D_WIN_AF_INET6);
    if (!is_v6 && family != D_WIN_AF_INET) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    int mib[4] = {
        CTL_NET,
        is_v6 ? PF_INET6 : PF_INET,
        is_v6 ? IPPROTO_IPV6 : IPPROTO_IP,
        is_v6 ? D_IPV6CTL_STATS : D_IPCTL_STATS,
    };
    size_t rlen = 0u;
    int err = 0;
    uint8_t *raw = sysctl_alloc(mib, 4u, 65536u, &rlen, &err);
    if (raw == NULL) {
        rep[5] = errno_to_win32(err);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    uint32_t f[23] = {0};
    int fwd = read_sysctl_i32(is_v6 ? "net.inet6.ip6.forwarding" : "net.inet.ip.forwarding", 0);
    int ttl = read_sysctl_i32(is_v6 ? "net.inet6.ip6.hlim" : "net.inet.ip.ttl", 64);
    if (!is_v6 && ttl_override >= 1u && ttl_override <= 255u) ttl = (int)ttl_override;
    f[0] = (fwd != 0) ? 1u : 2u; // MIB_IP_FORWARDING / NOT_FORWARDING
    f[1] = (uint32_t)(ttl > 0 ? ttl : 64);
    int ok = 0;
    if (!is_v6 && rlen >= 29u * 4u) {
        uint32_t s[29];
        for (size_t i = 0u; i < 29u; i++) s[i] = rd_u32_le(raw + i * 4u);
        f[2] = s[0];
        f[3] = s[4] + s[1] + s[2] + s[5] + s[23] + s[21];
        f[4] = s[11] + s[28] + s[26];
        f[5] = s[9];
        f[6] = s[13];
        f[7] = s[7];
        f[8] = s[14];
        f[9] = s[15];
        f[10] = 0u;
        f[11] = s[16];
        f[12] = s[22];
        f[13] = s[8];
        f[14] = s[6];
        f[15] = s[17];
        f[16] = s[6] - s[17];
        f[17] = s[18];
        f[18] = s[20];
        f[19] = s[19];
        ok = 1;
    } else if (is_v6 && rlen >= 318u * 8u) {
        f[2] = (uint32_t)rd_u64_le(raw + 0u * 8u);
        f[3] = (uint32_t)(rd_u64_le(raw + 1u * 8u) + rd_u64_le(raw + 2u * 8u) + rd_u64_le(raw + 20u * 8u) +
                          rd_u64_le(raw + 18u * 8u) + rd_u64_le(raw + 315u * 8u) + rd_u64_le(raw + 317u * 8u));
        f[4] = (uint32_t)(rd_u64_le(raw + 8u * 8u) + rd_u64_le(raw + 22u * 8u) + rd_u64_le(raw + 23u * 8u));
        f[5] = (uint32_t)rd_u64_le(raw + 7u * 8u);
        f[7] = (uint32_t)rd_u64_le(raw + 4u * 8u);
        f[8] = (uint32_t)rd_u64_le(raw + 10u * 8u);
        f[9] = (uint32_t)rd_u64_le(raw + 11u * 8u);
        f[11] = (uint32_t)rd_u64_le(raw + 12u * 8u);
        f[12] = (uint32_t)rd_u64_le(raw + 19u * 8u);
        f[13] = (uint32_t)rd_u64_le(raw + 5u * 8u);
        uint32_t rq = (uint32_t)rd_u64_le(raw + 3u * 8u);
        uint32_t ro = (uint32_t)rd_u64_le(raw + 13u * 8u);
        f[14] = rq;
        f[15] = ro;
        f[16] = rq - ro;
        f[17] = (uint32_t)rd_u64_le(raw + 15u * 8u);
        f[18] = (uint32_t)rd_u64_le(raw + 17u * 8u);
        f[19] = (uint32_t)rd_u64_le(raw + 16u * 8u);
        ok = 1;
    }
    free(raw);
    if (!ok) {
        rep[5] = W_ERROR_INVALID_DATA;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list) == 0) {
        size_t icnt = 0u;
        IfInfo *infos = collect_if_infos(&icnt, list);
        f[20] = (uint32_t)icnt;
        uint32_t naddr = 0u;
        int want_af = is_v6 ? AF_INET6 : AF_INET;
        for (struct ifaddrs *ifa = list; ifa != NULL; ifa = ifa->ifa_next) {
            if (ifa->ifa_addr != NULL && ifa->ifa_addr->sa_family == want_af) naddr++;
        }
        f[21] = naddr;
        ParsedRoute *routes = NULL;
        size_t rcnt_r = 0u, rcap_r = 0u;
        collect_routes_af(want_af, infos, icnt, &routes, &rcnt_r, &rcap_r);
        f[22] = (uint32_t)rcnt_r;
        free(routes);
        free(infos);
        freeifaddrs(list);
    }
    ByteBuf b = {0};
    for (size_t i = 0u; i < 23u; i++) bb_u32(&b, f[i]);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

static int32_t op_tcp_stats(uint64_t family, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    if (family != D_WIN_AF_UNSPEC && family != D_WIN_AF_INET && family != D_WIN_AF_INET6) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    int mib[4] = {CTL_NET, PF_INET, IPPROTO_TCP, D_TCPCTL_STATS};
    size_t rlen = 0u;
    int err = 0;
    uint8_t *raw = sysctl_alloc(mib, 4u, 65536u, &rlen, &err);
    if (raw == NULL || rlen < 32u * 4u) {
        free(raw);
        rep[5] = raw == NULL ? errno_to_win32(err) : W_ERROR_INVALID_DATA;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    uint32_t s[32];
    for (size_t i = 0u; i < 32u; i++) s[i] = rd_u32_le(raw + i * 4u);
    free(raw);
    uint32_t v4 = 0u, v6 = 0u;
    count_own_endpoints(1, &v4, &v6);
    uint32_t cur_est = (family == D_WIN_AF_INET6) ? v6 : v4;
    uint32_t f[15] = {
        4u, 2u, 128u, 0xFFFFFFFFu,
        s[0], s[1], s[4], s[3], cur_est,
        s[25], s[15] - s[18], s[18],
        s[28] + s[29] + s[30] + s[31],
        s[24] - s[5], s[2],
    };
    ByteBuf b = {0};
    for (size_t i = 0u; i < 15u; i++) bb_u32(&b, f[i]);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

static int32_t op_udp_stats(uint64_t family, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    if (family != D_WIN_AF_UNSPEC && family != D_WIN_AF_INET && family != D_WIN_AF_INET6) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    int mib[4] = {CTL_NET, PF_INET, IPPROTO_UDP, D_UDPCTL_STATS};
    size_t rlen = 0u;
    int err = 0;
    uint8_t *raw = sysctl_alloc(mib, 4u, 65536u, &rlen, &err);
    if (raw == NULL || rlen < 10u * 4u) {
        free(raw);
        rep[5] = raw == NULL ? errno_to_win32(err) : W_ERROR_INVALID_DATA;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    uint32_t s[10];
    for (size_t i = 0u; i < 10u; i++) s[i] = rd_u32_le(raw + i * 4u);
    free(raw);
    uint32_t v4 = 0u, v6 = 0u;
    count_own_endpoints(0, &v4, &v6);
    uint32_t f[5] = {
        s[0], s[4], s[1] + s[2] + s[6] + s[3], s[9],
        (family == D_WIN_AF_INET6) ? v6 : v4,
    };
    ByteBuf b = {0};
    for (size_t i = 0u; i < 5u; i++) bb_u32(&b, f[i]);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

// ---------------------------------------------------------------------------
// Subops 10..=14: Own-process TCP/UDP endpoints, loopback abort, EStats
// ---------------------------------------------------------------------------

#if ASPF_HAS_LIBPROC
static void fill_sockaddr_from_in(const struct in_sockinfo *ins, int fam, int peer, uint8_t out[28]) {
    memset(out, 0, 28u);
    uint16_t port_be = (uint16_t)(peer ? ins->insi_fport : ins->insi_lport);
    if (fam == AF_INET) {
        wr_u16_le(out, (uint16_t)D_WIN_AF_INET);
        memcpy(out + 2u, &port_be, 2u);
        if (peer) memcpy(out + 4u, &ins->insi_faddr.ina_46.i46a_addr4, 4u);
        else memcpy(out + 4u, &ins->insi_laddr.ina_46.i46a_addr4, 4u);
    } else {
        wr_u16_le(out, (uint16_t)D_WIN_AF_INET6);
        memcpy(out + 2u, &port_be, 2u);
        if (peer) memcpy(out + 8u, &ins->insi_faddr.ina_6, 16u);
        else memcpy(out + 8u, &ins->insi_laddr.ina_6, 16u);
    }
}

static int is_loopback_win_sa(const uint8_t sa[28]) {
    uint16_t fam = rd_u16_le(sa);
    if (fam == D_WIN_AF_INET) {
        return sa[4] == 127u && sa[5] == 0u && sa[6] == 0u && sa[7] == 1u;
    }
    if (fam == D_WIN_AF_INET6) {
        for (int i = 8; i < 23; i++) {
            if (sa[i] != 0u) return 0;
        }
        return sa[23] == 1u;
    }
    return 0;
}
#endif

static int32_t op_endpoints(
    int want_tcp,
    uint64_t table_kind,
    uint64_t guest_pid,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep
) {
#if !ASPF_HAS_LIBPROC
    (void)want_tcp; (void)table_kind; (void)guest_pid; (void)out_buf; (void)out_cap;
    rep[5] = W_ERROR_NOT_SUPPORTED;
    return ASPF_NET_MIB_UNAVAILABLE;
#else
    pid_t pid = getpid();
    int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0u, NULL, 0);
    if (bytes < 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    size_t ncap = (size_t)bytes / sizeof(struct proc_fdinfo) + 16u;
    struct proc_fdinfo *fds = (struct proc_fdinfo *)calloc(ncap, sizeof(struct proc_fdinfo));
    if (fds == NULL) {
        rep[5] = W_ERROR_NOT_ENOUGH_MEMORY;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    int got = proc_pidinfo(pid, PROC_PIDLISTFDS, 0u, fds, (int)(ncap * sizeof(struct proc_fdinfo)));
    size_t cnt = got > 0 ? (size_t)got / sizeof(struct proc_fdinfo) : 0u;
    ByteBuf b = {0};
    bb_u32(&b, 0u);
    uint32_t n = 0u;
    uint32_t out_pid = guest_pid != 0u ? (uint32_t)guest_pid : (uint32_t)pid;
    for (size_t i = 0u; i < cnt; i++) {
        if (fds[i].proc_fdtype != PROX_FDTYPE_SOCKET) continue;
        struct socket_fdinfo si;
        if (proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDSOCKETINFO, &si, (int)sizeof(si)) != (int)sizeof(si)) continue;
        int fam = si.psi.soi_family;
        if (fam != AF_INET && fam != AF_INET6) continue;
        uint8_t local[28], remote[28];
        uint32_t st = 0u;
        if (want_tcp) {
            if (si.psi.soi_kind != SOCKINFO_TCP) continue;
            st = map_tcp_state(si.psi.soi_proto.pri_tcp.tcpsi_state);
            if (table_kind == 0u && st != 2u) continue;
            if (table_kind == 1u && st != 5u) continue;
            fill_sockaddr_from_in(&si.psi.soi_proto.pri_tcp.tcpsi_ini, fam, 0, local);
            if (st == 1u) {
                memset(remote, 0, 28u);
                memcpy(remote, local, 2u);
            } else {
                fill_sockaddr_from_in(&si.psi.soi_proto.pri_tcp.tcpsi_ini, fam, 1, remote);
            }
        } else {
            if (si.psi.soi_kind != SOCKINFO_IN || si.psi.soi_protocol != IPPROTO_UDP) continue;
            fill_sockaddr_from_in(&si.psi.soi_proto.pri_in, fam, 0, local);
            memset(remote, 0, 28u);
        }
        bb_push(&b, local, 28u);
        bb_push(&b, remote, 28u);
        bb_u32(&b, st);
        bb_u32(&b, out_pid);
        bb_u64(&b, 0u);
        bb_u32(&b, 1u); // own-process bit
        bb_u32(&b, 0u);
        n++;
    }
    if (!b.oom && b.len >= 4u) wr_u32_le(b.data, n);
    free(fds);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
#endif
}

static int32_t op_tcp_match_fd(const uint8_t *in_buf, uint32_t in_len, int do_abort, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    if (in_buf == NULL || in_len < 56u) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
#if !ASPF_HAS_LIBPROC
    (void)do_abort; (void)out_buf; (void)out_cap;
    rep[5] = W_ERROR_NOT_SUPPORTED;
    return ASPF_NET_MIB_UNAVAILABLE;
#else
    if (do_abort && (!is_loopback_win_sa(in_buf) || !is_loopback_win_sa(in_buf + 28u))) {
        rep[5] = W_ERROR_NOT_SUPPORTED;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    pid_t pid = getpid();
    int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0u, NULL, 0);
    if (bytes <= 0) {
        rep[5] = W_ERROR_NOT_FOUND;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    size_t ncap = (size_t)bytes / sizeof(struct proc_fdinfo) + 16u;
    struct proc_fdinfo *fds = (struct proc_fdinfo *)calloc(ncap, sizeof(struct proc_fdinfo));
    if (fds == NULL) {
        rep[5] = W_ERROR_NOT_ENOUGH_MEMORY;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    int got = proc_pidinfo(pid, PROC_PIDLISTFDS, 0u, fds, (int)(ncap * sizeof(struct proc_fdinfo)));
    size_t cnt = got > 0 ? (size_t)got / sizeof(struct proc_fdinfo) : 0u;
    int32_t rc = ASPF_NET_MIB_NOT_FOUND;
    rep[5] = W_ERROR_NOT_FOUND;
    for (size_t i = 0u; i < cnt; i++) {
        if (fds[i].proc_fdtype != PROX_FDTYPE_SOCKET) continue;
        struct socket_fdinfo si;
        if (proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDSOCKETINFO, &si, (int)sizeof(si)) != (int)sizeof(si)) continue;
        if (si.psi.soi_kind != SOCKINFO_TCP) continue;
        int fam = si.psi.soi_family;
        if (fam != AF_INET && fam != AF_INET6) continue;
        uint8_t loc[28], rem[28];
        fill_sockaddr_from_in(&si.psi.soi_proto.pri_tcp.tcpsi_ini, fam, 0, loc);
        fill_sockaddr_from_in(&si.psi.soi_proto.pri_tcp.tcpsi_ini, fam, 1, rem);
        if (memcmp(loc, in_buf, 28u) != 0 || memcmp(rem, in_buf + 28u, 28u) != 0) continue;
        if (do_abort) {
            if (shutdown(fds[i].proc_fd, SHUT_RDWR) == 0 || errno == ENOTCONN) {
                rep[5] = W_ERROR_SUCCESS;
                rc = ASPF_NET_MIB_OK;
            } else {
                rep[5] = errno_to_win32(errno);
                rc = ASPF_NET_MIB_NOT_SUPPORTED;
            }
        } else {
            struct tcp_connection_info tci;
            memset(&tci, 0, sizeof(tci));
            socklen_t sl = (socklen_t)sizeof(tci);
            if (getsockopt(fds[i].proc_fd, IPPROTO_TCP, TCP_CONNECTION_INFO, &tci, &sl) != 0) {
                rep[5] = errno_to_win32(errno);
                rc = ASPF_NET_MIB_NOT_SUPPORTED;
            } else {
                uint8_t rod[16];
                wr_u32_le(rod + 0u, tci.tcpi_snd_wnd);
                wr_u32_le(rod + 4u, tci.tcpi_snd_wnd);
                wr_u32_le(rod + 8u, tci.tcpi_snd_wnd);
                wr_u32_le(rod + 12u, 0u);
                rep[4] = 16u;
                if (out_cap < 16u) {
                    rep[5] = W_ERROR_INSUFFICIENT_BUFFER;
                    rc = ASPF_NET_MIB_BUFFER_TOO_SMALL;
                } else {
                    if (out_buf != NULL) memcpy(out_buf, rod, 16u);
                    rep[5] = W_ERROR_SUCCESS;
                    rc = ASPF_NET_MIB_OK;
                }
            }
        }
        break;
    }
    free(fds);
    return rc;
#endif
}

// ---------------------------------------------------------------------------
// Subop 16: non-loopback IPv4 multicast groups via getifmaddrs
// ---------------------------------------------------------------------------

static int32_t op_igmp_groups(uint64_t ipv4_ne, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    uint8_t target[4];
    wr_u32_le(target, (uint32_t)ipv4_ne);
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list) != 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    char ifname[IFNAMSIZ];
    ifname[0] = '\0';
    for (struct ifaddrs *ifa = list; ifa != NULL; ifa = ifa->ifa_next) {
        if (ifa->ifa_name == NULL || ifa->ifa_addr == NULL || ifa->ifa_addr->sa_family != AF_INET) continue;
        struct sockaddr_in sin;
        memcpy(&sin, ifa->ifa_addr, sizeof(sin));
        if (memcmp(&sin.sin_addr, target, 4u) == 0) {
            snprintf(ifname, sizeof(ifname), "%s", ifa->ifa_name);
            break;
        }
    }
    freeifaddrs(list);
    if (ifname[0] == '\0') {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    struct ifmaddrs *mlist = NULL;
    if (getifmaddrs(&mlist) != 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    uint32_t want_idx = (uint32_t)if_nametoindex(ifname);
    ByteBuf b = {0};
    bb_u32(&b, 0u);
    uint32_t cnt = 0u;
    for (struct ifmaddrs *m = mlist; m != NULL; m = m->ifma_next) {
        if (m->ifma_name == NULL || m->ifma_addr == NULL) continue;
        if (m->ifma_name->sa_family != AF_LINK || m->ifma_addr->sa_family != AF_INET) continue;
        struct sockaddr_dl sdl;
        memset(&sdl, 0, sizeof(sdl));
        size_t cl = m->ifma_name->sa_len;
        if (cl > sizeof(sdl)) cl = sizeof(sdl);
        memcpy(&sdl, m->ifma_name, cl);
        if ((uint32_t)sdl.sdl_index != want_idx) continue;
        struct sockaddr_in sin;
        memcpy(&sin, m->ifma_addr, sizeof(sin));
        const uint8_t *g = (const uint8_t *)&sin.sin_addr;
        int dup = 0;
        for (uint32_t i = 0u; i < cnt; i++) {
            if (!b.oom && memcmp(b.data + 4u + (size_t)i * 4u, g, 4u) == 0) { dup = 1; break; }
        }
        if (!dup) {
            bb_push(&b, g, 4u);
            cnt++;
        }
    }
    if (!b.oom && b.len >= 4u) wr_u32_le(b.data, cnt);
    freeifmaddrs(mlist);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

// ---------------------------------------------------------------------------
// Mutex-protected bounded tables (ICMP, HTTP listener/conn, WS streams)
// ---------------------------------------------------------------------------

typedef struct {
    int used;
    uint16_t gen;
    uint8_t ipv6;
    int first_fd;
    uint64_t owner;
} IcmpSlot;

typedef struct {
    int used;
    int fd;
    uint16_t port;
    uint8_t is_https;
    uint64_t id;
    uint64_t owner;
    char key[D_MAX_KEY];
} HttpListenerSlot;

typedef struct {
    int used;
    int fd;
    uint16_t gen;
    uint64_t owner;
} HttpConnSlot;

typedef struct {
    int used;
    int fd;
    uint16_t gen;
    uint64_t owner;
} WsStreamSlot;

static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;
static IcmpSlot g_icmp[D_MAX_ICMP];
static HttpListenerSlot g_http_l[D_MAX_HTTP_LISTENERS];
static HttpConnSlot g_http_c[D_MAX_HTTP_CONNS];
static WsStreamSlot g_ws[D_MAX_WS_STREAMS];
static uint32_t g_icmp_seq = 1u;
static uint64_t g_http_next_id = 1u;

static int open_icmp_dgram(int ipv6, uint32_t *out_err) {
    int fd = socket(ipv6 ? AF_INET6 : AF_INET, SOCK_DGRAM, ipv6 ? IPPROTO_ICMPV6 : IPPROTO_ICMP);
    if (fd < 0) {
        int e = errno;
        if (e == ENOMEM || e == ENOBUFS || e == EMFILE || e == ENFILE) *out_err = W_IP_NO_RESOURCES;
        else if (e == EAFNOSUPPORT || e == EPROTONOSUPPORT || e == EOPNOTSUPP) *out_err = W_ERROR_NOT_SUPPORTED;
        else *out_err = errno_to_win32(e);
        return -1;
    }
    set_cloexec_nosigpipe(fd);
    *out_err = W_ERROR_SUCCESS;
    return fd;
}

static int32_t op_icmp_open(int ipv6, uint64_t owner, uint64_t *rep) {
    uint32_t werr = 0u;
    int fd = open_icmp_dgram(ipv6, &werr);
    if (fd < 0) {
        rep[5] = werr;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    pthread_mutex_lock(&g_mu);
    uint64_t h = 0u;
    for (uint32_t i = 0u; i < D_MAX_ICMP; i++) {
        if (!g_icmp[i].used) {
            g_icmp[i].used = 1;
            g_icmp[i].gen = (uint16_t)(g_icmp[i].gen + 1u);
            if (g_icmp[i].gen == 0u) g_icmp[i].gen = 1u;
            g_icmp[i].ipv6 = ipv6 ? 1u : 0u;
            g_icmp[i].first_fd = fd;
            g_icmp[i].owner = owner;
            h = (0x4943ULL << 24u) | ((uint64_t)g_icmp[i].gen << 8u) | (uint64_t)i;
            break;
        }
    }
    pthread_mutex_unlock(&g_mu);
    if (h == 0u) {
        close(fd);
        rep[5] = W_IP_NO_RESOURCES;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    rep[0] = h;
    rep[5] = W_ERROR_SUCCESS;
    return ASPF_NET_MIB_OK;
}

static int32_t op_icmp_close(uint64_t handle, uint64_t owner, uint64_t *rep) {
    if ((handle >> 24u) != 0x4943u) {
        rep[5] = W_ERROR_INVALID_HANDLE;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    uint32_t idx = (uint32_t)(handle & 0xFFu);
    uint16_t gen = (uint16_t)((handle >> 8u) & 0xFFFFu);
    int fd = -1;
    int ok = 0;
    pthread_mutex_lock(&g_mu);
    if (idx < D_MAX_ICMP && g_icmp[idx].used && g_icmp[idx].gen == gen &&
        (owner == 0u || g_icmp[idx].owner == owner)) {
        fd = g_icmp[idx].first_fd;
        g_icmp[idx].first_fd = -1;
        g_icmp[idx].used = 0;
        g_icmp[idx].owner = 0u;
        ok = 1;
    }
    pthread_mutex_unlock(&g_mu);
    if (fd >= 0) close(fd);
    rep[5] = ok ? W_ERROR_SUCCESS : W_ERROR_INVALID_HANDLE;
    return ok ? ASPF_NET_MIB_OK : ASPF_NET_MIB_NOT_FOUND;
}

static uint16_t icmp_checksum(const uint8_t *buf, size_t len) {
    uint32_t sum = 0u;
    size_t i = 0u;
    while (i + 1u < len) {
        sum += ((uint32_t)buf[i] << 8u) | (uint32_t)buf[i + 1u];
        i += 2u;
    }
    if (i < len) sum += ((uint32_t)buf[i] << 8u);
    while (sum > 0xFFFFu) sum = (sum & 0xFFFFu) + (sum >> 16u);
    return (uint16_t)(~sum);
}

static int32_t op_icmp_echo(
    uint64_t handle,
    int ipv6,
    uint64_t opts_packed,
    uint64_t timeout_ms,
    uint64_t owner,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep
) {
    if ((handle >> 24u) != 0x4943u) {
        rep[5] = W_ERROR_INVALID_HANDLE;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    uint32_t max_pay = ipv6 ? 65527u : 65507u;
    if (in_len > max_pay || (in_len > 0u && in_buf == NULL)) {
        rep[5] = in_len > max_pay ? W_IP_PACKET_TOO_BIG : W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    if (out_cap < in_len) {
        rep[4] = in_len;
        rep[5] = W_ERROR_INSUFFICIENT_BUFFER;
        return ASPF_NET_MIB_BUFFER_TOO_SMALL;
    }
    uint8_t ttl = (uint8_t)(opts_packed & 0xFFu);
    uint8_t tos = (uint8_t)((opts_packed >> 8u) & 0xFFu);
    int df = ((opts_packed >> 16u) & 0xFFu) != 0u;
    int zero_hops = ((opts_packed >> 24u) & 0xFFu) != 0u;
    if (zero_hops) {
        rep[5] = W_IP_GENERAL_FAILURE;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    uint32_t idx = (uint32_t)(handle & 0xFFu);
    uint16_t gen = (uint16_t)((handle >> 8u) & 0xFFFFu);
    int fd = -1;
    uint32_t seq = 1u;
    uint32_t werr = W_ERROR_SUCCESS;
    pthread_mutex_lock(&g_mu);
    if (idx >= D_MAX_ICMP || !g_icmp[idx].used || g_icmp[idx].gen != gen ||
        (owner != 0u && g_icmp[idx].owner != owner)) {
        werr = W_ERROR_INVALID_HANDLE;
    } else if ((g_icmp[idx].ipv6 != 0u) != (ipv6 != 0)) {
        werr = W_ERROR_INVALID_PARAMETER;
    } else {
        fd = g_icmp[idx].first_fd;
        g_icmp[idx].first_fd = -1;
        seq = g_icmp_seq++;
    }
    pthread_mutex_unlock(&g_mu);
    if (werr != W_ERROR_SUCCESS) {
        rep[5] = werr;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    if (fd < 0) {
        fd = open_icmp_dgram(ipv6, &werr);
        if (fd < 0) {
            rep[5] = werr;
            return ASPF_NET_MIB_NOT_SUPPORTED;
        }
    }
    if (ipv6) {
        if (ttl != 0u) {
            int v = (int)ttl;
            if (setsockopt(fd, IPPROTO_IPV6, IPV6_UNICAST_HOPS, &v, (socklen_t)sizeof(v)) < 0) {
                close(fd);
                rep[5] = W_IP_BAD_OPTION;
                return ASPF_NET_MIB_INVALID_ARG;
            }
        }
        struct sockaddr_in6 addr6;
        memset(&addr6, 0, sizeof(addr6));
        addr6.sin6_len = (uint8_t)sizeof(addr6);
        addr6.sin6_family = AF_INET6;
        addr6.sin6_addr.s6_addr[15] = 1u;
        if (connect(fd, (const struct sockaddr *)&addr6, (socklen_t)sizeof(addr6)) < 0) {
            rep[5] = errno_to_win32(errno);
            close(fd);
            return ASPF_NET_MIB_NOT_SUPPORTED;
        }
    } else {
        if (ttl != 0u) {
            int v = (int)ttl;
            if (setsockopt(fd, IPPROTO_IP, IP_TTL, &v, (socklen_t)sizeof(v)) < 0) {
                close(fd);
                rep[5] = W_IP_BAD_OPTION;
                return ASPF_NET_MIB_INVALID_ARG;
            }
        }
        if (tos != 0u) {
            int v = (int)tos;
            if (setsockopt(fd, IPPROTO_IP, IP_TOS, &v, (socklen_t)sizeof(v)) < 0) {
                close(fd);
                rep[5] = W_IP_BAD_OPTION;
                return ASPF_NET_MIB_INVALID_ARG;
            }
        }
#if defined(IP_DONTFRAG)
        if (df) {
            int v = 1;
            if (setsockopt(fd, IPPROTO_IP, IP_DONTFRAG, &v, (socklen_t)sizeof(v)) < 0) {
                close(fd);
                rep[5] = W_IP_BAD_OPTION;
                return ASPF_NET_MIB_INVALID_ARG;
            }
        }
#else
        (void)df;
#endif
        struct sockaddr_in addr4;
        memset(&addr4, 0, sizeof(addr4));
        addr4.sin_len = (uint8_t)sizeof(addr4);
        addr4.sin_family = AF_INET;
        addr4.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        if (connect(fd, (const struct sockaddr *)&addr4, (socklen_t)sizeof(addr4)) < 0) {
            rep[5] = errno_to_win32(errno);
            close(fd);
            return ASPF_NET_MIB_NOT_SUPPORTED;
        }
    }
    size_t plen = 8u + (size_t)in_len;
    uint8_t *pkt = (uint8_t *)calloc(plen, 1u);
    uint8_t *rx = (uint8_t *)malloc(plen + 64u);
    if (pkt == NULL || rx == NULL) {
        free(pkt);
        free(rx);
        close(fd);
        rep[5] = W_IP_NO_RESOURCES;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    pkt[0] = ipv6 ? 128u : 8u;
    pkt[4] = (uint8_t)((seq >> 24u) & 0xFFu);
    pkt[5] = (uint8_t)((seq >> 16u) & 0xFFu);
    pkt[6] = (uint8_t)((seq >> 8u) & 0xFFu);
    pkt[7] = (uint8_t)(seq & 0xFFu);
    if (in_len > 0u) memcpy(pkt + 8u, in_buf, in_len);
    if (!ipv6) {
        uint16_t ck = icmp_checksum(pkt, plen);
        pkt[2] = (uint8_t)(ck >> 8u);
        pkt[3] = (uint8_t)(ck & 0xFFu);
    }
    uint64_t t0 = mono_ns();
    uint64_t budget_ns = (timeout_ms == 0u ? 1u : timeout_ms) * 1000000ULL;
    ssize_t sent = send(fd, pkt, plen, MSG_DONTWAIT);
    int32_t rc = ASPF_NET_MIB_NOT_SUPPORTED;
    if (sent < 0 || (size_t)sent != plen) {
        int e = sent < 0 ? errno : 0;
        rep[5] = (e == EMSGSIZE) ? W_IP_PACKET_TOO_BIG
               : (e == ENOBUFS || e == ENOMEM) ? W_IP_NO_RESOURCES
               : (sent < 0 ? errno_to_win32(e) : W_IP_GENERAL_FAILURE);
    } else {
        for (;;) {
            uint64_t elapsed_ns = mono_ns() - t0;
            if (elapsed_ns >= budget_ns) {
                rep[5] = W_IP_REQ_TIMED_OUT;
                break;
            }
            uint64_t rem_ms = (budget_ns - elapsed_ns + 999999ULL) / 1000000ULL;
            if (rem_ms > (uint64_t)INT_MAX) rem_ms = (uint64_t)INT_MAX;
            struct pollfd pfd;
            pfd.fd = fd;
            pfd.events = POLLIN;
            pfd.revents = 0;
            int pr = poll(&pfd, 1u, (int)rem_ms);
            if (pr == 0 || (pr < 0 && errno == EINTR)) continue;
            if (pr < 0 || (pfd.revents & POLLIN) == 0) {
                rep[5] = W_IP_GENERAL_FAILURE;
                break;
            }
            ssize_t got = recv(fd, rx, plen + 64u, MSG_DONTWAIT);
            if (got < 0) {
                if (errno == EINTR || errno == EAGAIN) continue;
                rep[5] = errno_to_win32(errno);
                break;
            }
            const uint8_t *msg = rx;
            size_t mlen = (size_t)got;
            uint8_t rttl = 0u, rtos = 0u;
            if (!ipv6) {
                if (mlen < 20u || (rx[0] >> 4u) != 4u || rx[9] != (uint8_t)IPPROTO_ICMP ||
                    rx[12] != 127u || rx[13] != 0u || rx[14] != 0u || rx[15] != 1u) {
                    continue;
                }
                size_t ihl = (size_t)(rx[0] & 0x0Fu) * 4u;
                if (ihl < 20u || ihl > mlen) continue;
                rttl = rx[8];
                rtos = rx[1];
                msg = rx + ihl;
                mlen -= ihl;
            }
            if (mlen != plen || msg[0] != (ipv6 ? 129u : 0u) || msg[1] != 0u) continue;
            // Match sequence + payload (Darwin SOCK_DGRAM ICMP may assign its own icmp_id).
            if (memcmp(msg + 6u, pkt + 6u, plen - 6u) != 0) continue;
            if (!ipv6 && icmp_checksum(msg, mlen) != 0u) continue;
            uint64_t el_ms = (mono_ns() - t0) / 1000000ULL;
            if (el_ms > 0xFFFFFFFFULL) el_ms = 0xFFFFFFFFULL;
            if (in_len > 0u && out_buf != NULL) memcpy(out_buf, msg + 8u, in_len);
            rep[0] = el_ms;
            rep[1] = (uint64_t)rttl | ((uint64_t)rtos << 8u);
            rep[4] = in_len;
            rep[5] = W_ERROR_SUCCESS;
            rc = ASPF_NET_MIB_OK;
            break;
        }
    }
    free(pkt);
    free(rx);
    close(fd);
    return rc;
}

// ---------------------------------------------------------------------------
// Subop 41: resolv_v6 + Subop 42: posix_user_info
// ---------------------------------------------------------------------------

static int32_t op_resolv_v6(uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    uint8_t ns[16][16];
    uint32_t n_ns = 0u;
    char doms[16][256];
    uint32_t n_dom = 0u;
    uint32_t ndots = 1u;

#if ASPF_HAS_RESOLV
    struct __res_state rs;
    memset(&rs, 0, sizeof(rs));
    if (res_ninit(&rs) == 0) {
        if (rs.ndots > 0u) ndots = (uint32_t)rs.ndots;
        for (int i = 0; i < MAXDNSRCH && rs.dnsrch[i] != NULL && n_dom < 16u; i++) {
            if (rs.dnsrch[i][0] != '\0') {
                snprintf(doms[n_dom++], 256u, "%s", rs.dnsrch[i]);
            }
        }
        res_nclose(&rs);
    }
#endif
    FILE *fp = fopen("/etc/resolv.conf", "r");
    if (fp != NULL) {
        char line[512];
        while (fgets(line, (int)sizeof(line), fp) != NULL) {
            char *p = line;
            while (*p == ' ' || *p == '\t') p++;
            if (*p == '#' || *p == ';' || *p == '\0' || *p == '\n') continue;
            if (strncmp(p, "nameserver", 10u) == 0 && (p[10] == ' ' || p[10] == '\t') && n_ns < 16u) {
                char *a = p + 10;
                while (*a == ' ' || *a == '\t') a++;
                char *e = a;
                while (*e != '\0' && *e != ' ' && *e != '\t' && *e != '\r' && *e != '\n' && *e != '%') e++;
                *e = '\0';
                struct in6_addr a6;
                if (inet_pton(AF_INET6, a, &a6) == 1) {
                    memcpy(ns[n_ns++], &a6, 16u);
                }
            } else if ((strncmp(p, "search", 6u) == 0 || strncmp(p, "domain", 6u) == 0) &&
                       (p[6] == ' ' || p[6] == '\t') && n_dom == 0u) {
                char *s = p + 6;
                while (*s != '\0' && n_dom < 16u) {
                    while (*s == ' ' || *s == '\t' || *s == '\r' || *s == '\n') s++;
                    if (*s == '\0' || *s == '#') break;
                    char *e = s;
                    while (*e != '\0' && *e != ' ' && *e != '\t' && *e != '\r' && *e != '\n') e++;
                    size_t dl = (size_t)(e - s);
                    if (dl > 255u) dl = 255u;
                    memcpy(doms[n_dom], s, dl);
                    doms[n_dom][dl] = '\0';
                    n_dom++;
                    s = e;
                }
            }
        }
        fclose(fp);
    }
    ByteBuf b = {0};
    bb_u32(&b, n_ns);
    for (uint32_t i = 0u; i < n_ns; i++) bb_push(&b, ns[i], 16u);
    bb_u32(&b, n_dom);
    for (uint32_t i = 0u; i < n_dom; i++) {
        size_t dl = strlen(doms[i]);
        bb_u16(&b, (uint16_t)dl);
        bb_push(&b, doms[i], dl);
    }
    bb_u32(&b, ndots);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

static int32_t op_posix_user_info(uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    uid_t uid = geteuid();
    rep[0] = (uint64_t)uid;
    struct passwd pwd;
    struct passwd *res = NULL;
    char buf[4096];
    const char *name = "";
    const char *gecos = "";
    char gbuf[256];
    gbuf[0] = '\0';
    if (getpwuid_r(uid, &pwd, buf, sizeof(buf), &res) == 0 && res != NULL) {
        if (pwd.pw_name != NULL) name = pwd.pw_name;
        if (pwd.pw_gecos != NULL) {
            const char *comma = strchr(pwd.pw_gecos, ',');
            size_t gl = comma != NULL ? (size_t)(comma - pwd.pw_gecos) : strlen(pwd.pw_gecos);
            if (gl > sizeof(gbuf) - 1u) gl = sizeof(gbuf) - 1u;
            memcpy(gbuf, pwd.pw_gecos, gl);
            gbuf[gl] = '\0';
            gecos = gbuf;
        }
    }
    ByteBuf b = {0};
    size_t nl = strlen(name);
    size_t gl = strlen(gecos);
    bb_u16(&b, (uint16_t)nl);
    bb_push(&b, name, nl);
    bb_u16(&b, (uint16_t)gl);
    bb_push(&b, gecos, gl);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
}

// ---------------------------------------------------------------------------
// Subop 43: Privacy-safe WLAN interface enumeration (`SIOCGIFMEDIA`)
// ---------------------------------------------------------------------------

#define D_MAX_WLAN_IFACES 32u

static int wlan_enum_is_disabled(void) {
    const char *v = getenv("PORT_WLAN_ENUM");
    if (v == NULL || v[0] == '\0') {
        return 0;
    }
    size_t n = strlen(v);
    char low[8];
    if (n >= sizeof(low)) {
        return 0;
    }
    for (size_t i = 0u; i < n; i++) {
        unsigned char ch = (unsigned char)v[i];
        if (ch >= (unsigned char)'A' && ch <= (unsigned char)'Z') {
            ch = (unsigned char)(ch - (unsigned char)'A' + (unsigned char)'a');
        }
        low[i] = (char)ch;
    }
    low[n] = '\0';
    return strcmp(low, "0") == 0 || strcmp(low, "false") == 0 ||
           strcmp(low, "no") == 0 || strcmp(low, "off") == 0;
}

#if ASPF_HAS_IF_MEDIA
typedef struct {
    char name[IFNAMSIZ];
    uint32_t state;
} WlanEntry;
#endif

static int32_t op_wlan_enum_interfaces(uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    ByteBuf b = {0};
    if (wlan_enum_is_disabled()) {
        bb_u32(&b, 0u);
        rep[0] = 0u;
        int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
        bb_free(&b);
        return rc;
    }
#if ASPF_HAS_IF_MEDIA
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list) != 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) {
        int e = errno;
        freeifaddrs(list);
        rep[5] = errno_to_win32(e);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    set_cloexec_nosigpipe(fd);

    WlanEntry entries[D_MAX_WLAN_IFACES];
    uint32_t count = 0u;
    for (struct ifaddrs *ifa = list; ifa != NULL && count < D_MAX_WLAN_IFACES; ifa = ifa->ifa_next) {
        if (ifa->ifa_name == NULL || ifa->ifa_name[0] == '\0') {
            continue;
        }
        if ((ifa->ifa_flags & IFF_LOOPBACK) != 0u) {
            continue;
        }
        int dup = 0;
        for (struct ifaddrs *p = list; p != ifa; p = p->ifa_next) {
            if (p->ifa_name != NULL && strcmp(p->ifa_name, ifa->ifa_name) == 0) {
                dup = 1;
                break;
            }
        }
        if (dup) {
            continue;
        }
        struct ifmediareq ifmr;
        memset(&ifmr, 0, sizeof(ifmr));
        snprintf(ifmr.ifm_name, sizeof(ifmr.ifm_name), "%s", ifa->ifa_name);
        ifmr.ifm_count = 0;
        if (ioctl(fd, SIOCGIFMEDIA, &ifmr) != 0) {
            continue;
        }
        if (IFM_TYPE(ifmr.ifm_current) != IFM_IEEE80211) {
            continue;
        }
        uint32_t state = 4u; // disconnected
        if ((ifa->ifa_flags & IFF_UP) == 0u) {
            state = 0u; // not_ready
        } else if ((ifa->ifa_flags & IFF_RUNNING) != 0u &&
                   (ifmr.ifm_status & IFM_AVALID) != 0 &&
                   (ifmr.ifm_status & IFM_ACTIVE) != 0) {
            state = 1u; // connected
        }
        memset(&entries[count], 0, sizeof(entries[count]));
        snprintf(entries[count].name, sizeof(entries[count].name), "%s", ifa->ifa_name);
        entries[count].state = state;
        count++;
    }
    close(fd);
    freeifaddrs(list);

    bb_u32(&b, count);
    static const char k_prefix[] = "aspf-wlan-if-v1:";
    for (uint32_t i = 0u; i < count; i++) {
        uint8_t digest[CC_SHA256_DIGEST_LENGTH];
        CC_SHA256_CTX sha;
        CC_SHA256_Init(&sha);
        CC_SHA256_Update(&sha, k_prefix, (CC_LONG)(sizeof(k_prefix) - 1u));
        CC_SHA256_Update(&sha, entries[i].name, (CC_LONG)strlen(entries[i].name));
        CC_SHA256_Final(digest, &sha);
        // Stamp RFC-4122 version 5 and variant 1 (zero SSID/BSSID/MAC exposure).
        digest[6] = (uint8_t)((digest[6] & 0x0Fu) | 0x50u);
        digest[8] = (uint8_t)((digest[8] & 0x3Fu) | 0x80u);
        char desc[128];
        int dlen = (count == 1u)
            ? snprintf(desc, sizeof(desc), "IEEE 802.11 Wireless Interface")
            : snprintf(desc, sizeof(desc), "IEEE 802.11 Wireless Interface (%s)", entries[i].name);
        if (dlen < 0) dlen = 0;
        size_t dn = (size_t)dlen >= sizeof(desc) ? (sizeof(desc) - 1u) : (size_t)dlen;
        bb_push(&b, digest, 16u);
        bb_u32(&b, entries[i].state);
        bb_lp32(&b, desc, dn);
    }
    rep[0] = (uint64_t)count;
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
#else
    bb_u32(&b, 0u);
    rep[0] = 0u;
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    bb_free(&b);
    return rc;
#endif
}

// ---------------------------------------------------------------------------
// Subops 60..=64: Non-blocking POSIX TCP HTTP.sys listener & conn bridge
// ---------------------------------------------------------------------------

static int32_t op_http_bind(
    uint64_t port,
    uint64_t is_https,
    uint64_t owner,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep
) {
    if (in_buf == NULL || in_len == 0u || in_len >= D_MAX_KEY || port > 65535u) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    char key[D_MAX_KEY];
    memcpy(key, in_buf, in_len);
    key[in_len] = '\0';
    pthread_mutex_lock(&g_mu);
    for (uint32_t i = 0u; i < D_MAX_HTTP_LISTENERS; i++) {
        if (g_http_l[i].used && g_http_l[i].owner == owner && strcmp(g_http_l[i].key, key) == 0) {
            rep[0] = g_http_l[i].id;
            rep[1] = g_http_l[i].port;
            rep[5] = W_ERROR_SUCCESS;
            pthread_mutex_unlock(&g_mu);
            return ASPF_NET_MIB_OK;
        }
    }
    pthread_mutex_unlock(&g_mu);

    int fd = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (fd < 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    set_cloexec_nosigpipe(fd);
    int one = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, (socklen_t)sizeof(one));
    set_nonblock(fd);
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof(sin));
    sin.sin_len = (uint8_t)sizeof(sin);
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    sin.sin_port = htons((uint16_t)port);
    if (bind(fd, (const struct sockaddr *)&sin, (socklen_t)sizeof(sin)) != 0 || listen(fd, 32) != 0) {
        rep[5] = errno_to_win32(errno);
        close(fd);
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    socklen_t sl = (socklen_t)sizeof(sin);
    uint16_t bound_port = (uint16_t)port;
    if (getsockname(fd, (struct sockaddr *)&sin, &sl) == 0) {
        bound_port = ntohs(sin.sin_port);
    }
    pthread_mutex_lock(&g_mu);
    uint64_t id = 0u;
    for (uint32_t i = 0u; i < D_MAX_HTTP_LISTENERS; i++) {
        if (!g_http_l[i].used) {
            g_http_l[i].used = 1;
            g_http_l[i].fd = fd;
            g_http_l[i].port = bound_port;
            g_http_l[i].is_https = is_https ? 1u : 0u;
            g_http_l[i].id = g_http_next_id++;
            g_http_l[i].owner = owner;
            memcpy(g_http_l[i].key, key, in_len + 1u);
            id = g_http_l[i].id;
            break;
        }
    }
    pthread_mutex_unlock(&g_mu);
    if (id == 0u) {
        close(fd);
        rep[5] = W_ERROR_NOT_ENOUGH_MEMORY;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    rep[0] = id;
    rep[1] = bound_port;
    rep[5] = W_ERROR_SUCCESS;
    return ASPF_NET_MIB_OK;
}

static int32_t op_http_unbind(uint64_t owner, const uint8_t *in_buf, uint32_t in_len, uint64_t *rep) {
    if (in_buf == NULL || in_len == 0u || in_len >= D_MAX_KEY) {
        rep[5] = W_ERROR_INVALID_PARAMETER;
        return ASPF_NET_MIB_INVALID_ARG;
    }
    char key[D_MAX_KEY];
    memcpy(key, in_buf, in_len);
    key[in_len] = '\0';
    int fd = -1;
    pthread_mutex_lock(&g_mu);
    for (uint32_t i = 0u; i < D_MAX_HTTP_LISTENERS; i++) {
        if (g_http_l[i].used && g_http_l[i].owner == owner && strcmp(g_http_l[i].key, key) == 0) {
            fd = g_http_l[i].fd;
            memset(&g_http_l[i], 0, sizeof(g_http_l[i]));
            g_http_l[i].fd = -1;
            break;
        }
    }
    pthread_mutex_unlock(&g_mu);
    if (fd >= 0) close(fd);
    rep[5] = W_ERROR_SUCCESS;
    return ASPF_NET_MIB_OK;
}

static int32_t op_http_accept(
    uint64_t listener_id,
    uint64_t timeout_ms,
    uint64_t owner,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep
) {
    struct pollfd pfds[D_MAX_HTTP_LISTENERS];
    uint16_t ports[D_MAX_HTTP_LISTENERS];
    uint8_t https[D_MAX_HTTP_LISTENERS];
    nfds_t nfds = 0u;
    pthread_mutex_lock(&g_mu);
    for (uint32_t i = 0u; i < D_MAX_HTTP_LISTENERS; i++) {
        if (!g_http_l[i].used || g_http_l[i].owner != owner) continue;
        if (listener_id != 0u && g_http_l[i].id != listener_id) continue;
        pfds[nfds].fd = g_http_l[i].fd;
        pfds[nfds].events = POLLIN;
        pfds[nfds].revents = 0;
        ports[nfds] = g_http_l[i].port;
        https[nfds] = g_http_l[i].is_https;
        nfds++;
    }
    pthread_mutex_unlock(&g_mu);
    if (nfds == 0u) {
        rep[5] = W_ERROR_NOT_FOUND;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    int ms = timeout_ms > 5000u ? 5000 : (int)timeout_ms;
    int pr = poll(pfds, nfds, ms);
    if (pr <= 0) {
        rep[5] = pr == 0 ? W_ERROR_TIMEOUT : errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_FOUND;
    }
    int cfd = -1;
    uint16_t lport = 80u;
    uint8_t is_https = 0u;
    for (nfds_t i = 0u; i < nfds; i++) {
        if ((pfds[i].revents & POLLIN) == 0) continue;
        cfd = accept(pfds[i].fd, NULL, NULL);
        if (cfd >= 0) {
            lport = ports[i];
            is_https = https[i];
            break;
        }
    }
    if (cfd < 0) {
        rep[5] = errno_to_win32(errno);
        return ASPF_NET_MIB_NOT_FOUND;
    }
    set_cloexec_nosigpipe(cfd);
    set_nonblock(cfd);

    // Read HTTP/1.1 headers + optional Content-Length body (bounded 2 MiB, 2s deadline).
    size_t max_req = 2u * 1024u * 1024u;
    uint8_t *raw = (uint8_t *)malloc(8192u);
    size_t rcap = 8192u, rlen = 0u;
    if (raw == NULL) {
        close(cfd);
        rep[5] = W_ERROR_NOT_ENOUGH_MEMORY;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    size_t hdr_end = 0u;
    size_t content_len = 0u;
    int have_hdr = 0;
    uint64_t deadline = mono_ns() + 2000000000ULL;
    while (rlen < max_req) {
        if (have_hdr && rlen >= hdr_end + content_len) break;
        uint64_t now = mono_ns();
        if (now >= deadline) break;
        struct pollfd cp = {cfd, POLLIN, 0};
        int cpr = poll(&cp, 1u, (int)((deadline - now) / 1000000ULL + 1ULL));
        if (cpr <= 0) break;
        if (rlen + 4096u > rcap && rcap < max_req) {
            size_t nc = rcap * 2u > max_req ? max_req : rcap * 2u;
            uint8_t *nr = (uint8_t *)realloc(raw, nc);
            if (nr == NULL) break;
            raw = nr;
            rcap = nc;
        }
        ssize_t g = recv(cfd, raw + rlen, rcap - rlen, MSG_DONTWAIT);
        if (g <= 0) break;
        rlen += (size_t)g;
        if (!have_hdr && rlen >= 4u) {
            for (size_t k = 0u; k + 3u < rlen; k++) {
                if (raw[k] == '\r' && raw[k + 1u] == '\n' && raw[k + 2u] == '\r' && raw[k + 3u] == '\n') {
                    hdr_end = k + 4u;
                    have_hdr = 1;
                    // Parse Content-Length header if present.
                    size_t ls = 0u;
                    while (ls < k) {
                        size_t le = ls;
                        while (le + 1u < k && !(raw[le] == '\r' && raw[le + 1u] == '\n')) le++;
                        if (le == k - 1u) le = k;
                        if (le - ls > 15u && strncasecmp((const char *)(raw + ls), "Content-Length:", 15u) == 0) {
                            const char *vp = (const char *)(raw + ls + 15u);
                            size_t vlen = le - ls - 15u;
                            while (vlen > 0u && (*vp == ' ' || *vp == '\t')) { vp++; vlen--; }
                            size_t clv = 0u;
                            for (size_t ci = 0u; ci < vlen && vp[ci] >= '0' && vp[ci] <= '9'; ci++) {
                                clv = clv * 10u + (size_t)(vp[ci] - '0');
                                if (clv > max_req) { clv = max_req; break; }
                            }
                            content_len = clv;
                        }
                        ls = le + 2u;
                    }
                    break;
                }
            }
        }
    }
    if (!have_hdr) {
        free(raw);
        close(cfd);
        rep[5] = W_ERROR_INVALID_DATA;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    // Parse request line: METHOD SP URL SP HTTP/M.m
    size_t rl_end = 0u;
    while (rl_end + 1u < hdr_end && !(raw[rl_end] == '\r' && raw[rl_end + 1u] == '\n')) rl_end++;
    size_t sp1 = 0u;
    while (sp1 < rl_end && raw[sp1] != ' ') sp1++;
    size_t sp2 = sp1 + 1u;
    while (sp2 < rl_end && raw[sp2] != ' ') sp2++;
    if (sp1 == 0u || sp2 >= rl_end) {
        free(raw);
        close(cfd);
        rep[5] = W_ERROR_INVALID_DATA;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    uint16_t vmaj = 1u, vmin = 1u;
    if (rl_end - (sp2 + 1u) >= 8u && memcmp(raw + sp2 + 1u, "HTTP/", 5u) == 0) {
        vmaj = (uint16_t)(raw[sp2 + 6u] - '0');
        vmin = (uint16_t)(raw[sp2 + 8u] - '0');
    }
    // Allocate conn token.
    pthread_mutex_lock(&g_mu);
    uint64_t tok = 0u;
    for (uint32_t i = 0u; i < D_MAX_HTTP_CONNS; i++) {
        if (!g_http_c[i].used) {
            g_http_c[i].used = 1;
            g_http_c[i].fd = cfd;
            g_http_c[i].gen = (uint16_t)(g_http_c[i].gen + 1u);
            if (g_http_c[i].gen == 0u) g_http_c[i].gen = 1u;
            g_http_c[i].owner = owner;
            tok = (0x4854ULL << 24u) | ((uint64_t)g_http_c[i].gen << 8u) | (uint64_t)i;
            break;
        }
    }
    pthread_mutex_unlock(&g_mu);
    if (tok == 0u) {
        free(raw);
        close(cfd);
        rep[5] = W_ERROR_NOT_ENOUGH_MEMORY;
        return ASPF_NET_MIB_NOT_SUPPORTED;
    }
    ByteBuf b = {0};
    bb_u64(&b, tok);
    bb_u16(&b, lport);
    bb_u16(&b, vmaj);
    bb_u16(&b, vmin);
    bb_u8(&b, is_https);
    bb_u8(&b, 0u);
    bb_u64(&b, (uint64_t)rlen);
    bb_lp32(&b, raw, sp1);
    bb_lp32(&b, raw + sp1 + 1u, sp2 - sp1 - 1u);
    size_t hcnt_pos = b.len;
    bb_u32(&b, 0u);
    uint32_t nh = 0u;
    size_t ls = rl_end + 2u;
    while (ls + 1u < hdr_end - 2u) {
        size_t le = ls;
        while (le + 1u < hdr_end && !(raw[le] == '\r' && raw[le + 1u] == '\n')) le++;
        size_t col = ls;
        while (col < le && raw[col] != ':') col++;
        if (col < le && col > ls) {
            size_t vs = col + 1u;
            while (vs < le && (raw[vs] == ' ' || raw[vs] == '\t')) vs++;
            bb_lp32(&b, raw + ls, col - ls);
            bb_lp32(&b, raw + vs, le - vs);
            nh++;
        }
        ls = le + 2u;
    }
    if (!b.oom && hcnt_pos + 4u <= b.len) wr_u32_le(b.data + hcnt_pos, nh);
    size_t blen = rlen > hdr_end ? rlen - hdr_end : 0u;
    if (content_len > 0u && blen > content_len) blen = content_len;
    bb_lp32(&b, raw + hdr_end, blen);
    struct sockaddr_in lsa, rsa;
    socklen_t lsl = (socklen_t)sizeof(lsa), rsl = (socklen_t)sizeof(rsa);
    memset(&lsa, 0, sizeof(lsa));
    memset(&rsa, 0, sizeof(rsa));
    (void)getsockname(cfd, (struct sockaddr *)&lsa, &lsl);
    (void)getpeername(cfd, (struct sockaddr *)&rsa, &rsl);
    uint8_t wlsa[16] = {0}, wrsa[16] = {0};
    wr_u16_le(wlsa, (uint16_t)D_WIN_AF_INET);
    memcpy(wlsa + 2u, &lsa.sin_port, 2u);
    memcpy(wlsa + 4u, &lsa.sin_addr, 4u);
    wr_u16_le(wrsa, (uint16_t)D_WIN_AF_INET);
    memcpy(wrsa + 2u, &rsa.sin_port, 2u);
    memcpy(wrsa + 4u, &rsa.sin_addr, 4u);
    bb_lp32(&b, wlsa, 16u);
    bb_lp32(&b, wrsa, 16u);
    free(raw);
    int32_t rc = finish_buf(&b, out_buf, out_cap, rep);
    if (rc != ASPF_NET_MIB_OK) {
        // Caller failed to fit output; close the accepted token to avoid leaking.
        uint32_t ci = (uint32_t)(tok & 0xFFu);
        pthread_mutex_lock(&g_mu);
        if (ci < D_MAX_HTTP_CONNS && g_http_c[ci].used && g_http_c[ci].fd == cfd) {
            g_http_c[ci].used = 0;
            g_http_c[ci].fd = -1;
        }
        pthread_mutex_unlock(&g_mu);
        close(cfd);
    }
    bb_free(&b);
    return rc;
}

static int32_t op_http_write(
    uint64_t tok,
    int close_after,
    uint64_t owner,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep
) {
    if ((tok >> 24u) != 0x4854u) {
        rep[5] = W_ERROR_INVALID_HANDLE;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    uint32_t idx = (uint32_t)(tok & 0xFFu);
    uint16_t gen = (uint16_t)((tok >> 8u) & 0xFFFFu);
    int fd = -1;
    pthread_mutex_lock(&g_mu);
    if (idx < D_MAX_HTTP_CONNS && g_http_c[idx].used && g_http_c[idx].gen == gen &&
        (owner == 0u || g_http_c[idx].owner == owner)) {
        fd = g_http_c[idx].fd;
    }
    pthread_mutex_unlock(&g_mu);
    if (fd < 0) {
        rep[5] = W_ERROR_INVALID_HANDLE;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    size_t sent = 0u;
    uint32_t werr = W_ERROR_SUCCESS;
    while (sent < (size_t)in_len && in_buf != NULL) {
        ssize_t n = send(fd, in_buf + sent, (size_t)in_len - sent, MSG_DONTWAIT);
        if (n > 0) {
            sent += (size_t)n;
        } else if (n < 0 && errno == EINTR) {
            continue;
        } else if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            struct pollfd p = {fd, POLLOUT, 0};
            if (poll(&p, 1u, 2000) <= 0) { werr = W_ERROR_TIMEOUT; break; }
        } else {
            werr = errno_to_win32(n < 0 ? errno : EPIPE);
            break;
        }
    }
    if (close_after) {
        pthread_mutex_lock(&g_mu);
        if (idx < D_MAX_HTTP_CONNS && g_http_c[idx].used && g_http_c[idx].gen == gen) {
            g_http_c[idx].used = 0;
            g_http_c[idx].fd = -1;
        }
        pthread_mutex_unlock(&g_mu);
        (void)shutdown(fd, SHUT_WR);
        close(fd);
    }
    rep[0] = (uint64_t)sent;
    rep[5] = werr;
    return werr == W_ERROR_SUCCESS ? ASPF_NET_MIB_OK : ASPF_NET_MIB_NOT_SUPPORTED;
}

static int32_t op_http_close(uint64_t tok, uint64_t owner, uint64_t *rep) {
    if ((tok >> 24u) != 0x4854u) {
        rep[5] = W_ERROR_INVALID_HANDLE;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    uint32_t idx = (uint32_t)(tok & 0xFFu);
    uint16_t gen = (uint16_t)((tok >> 8u) & 0xFFFFu);
    int fd = -1;
    pthread_mutex_lock(&g_mu);
    if (idx < D_MAX_HTTP_CONNS && g_http_c[idx].used && g_http_c[idx].gen == gen &&
        (owner == 0u || g_http_c[idx].owner == owner)) {
        fd = g_http_c[idx].fd;
        g_http_c[idx].used = 0;
        g_http_c[idx].fd = -1;
    }
    pthread_mutex_unlock(&g_mu);
    if (fd >= 0) {
        (void)shutdown(fd, SHUT_RDWR);
        close(fd);
    }
    rep[5] = fd >= 0 ? W_ERROR_SUCCESS : W_ERROR_INVALID_HANDLE;
    return fd >= 0 ? ASPF_NET_MIB_OK : ASPF_NET_MIB_NOT_FOUND;
}

// ---------------------------------------------------------------------------
// Subops 70..=73: Raw WebSocket TCP stream table + Subop 99: owner cleanup
// ---------------------------------------------------------------------------

static int32_t op_ws_stream(
    uint32_t subop,
    uint64_t stream_id,
    uint64_t a1,
    uint64_t a2,
    uint64_t owner,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep
) {
    if ((stream_id >> 24u) != 0x5753u) {
        rep[5] = W_ERROR_INVALID_HANDLE;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    uint32_t idx = (uint32_t)(stream_id & 0xFFu);
    uint16_t gen = (uint16_t)((stream_id >> 8u) & 0xFFFFu);
    int fd = -1;
    pthread_mutex_lock(&g_mu);
    if (idx < D_MAX_WS_STREAMS && g_ws[idx].used && g_ws[idx].gen == gen &&
        (owner == 0u || g_ws[idx].owner == owner)) {
        fd = g_ws[idx].fd;
        if (subop == 73u) {
            g_ws[idx].used = 0;
            g_ws[idx].fd = -1;
        }
    }
    pthread_mutex_unlock(&g_mu);
    if (fd < 0) {
        rep[5] = W_ERROR_INVALID_HANDLE;
        return ASPF_NET_MIB_NOT_FOUND;
    }
    if (subop == 72u) {
        (void)shutdown(fd, SHUT_RDWR);
        rep[5] = W_ERROR_SUCCESS;
        return ASPF_NET_MIB_OK;
    }
    if (subop == 73u) {
        (void)shutdown(fd, SHUT_RDWR);
        close(fd);
        rep[5] = W_ERROR_SUCCESS;
        return ASPF_NET_MIB_OK;
    }
    if (subop == 70u) {
        uint64_t exact = a1;
        int32_t timeout_ms = (int32_t)(uint32_t)a2;
        if (exact > (uint64_t)out_cap || exact > D_MAX_IO) {
            rep[4] = exact;
            rep[5] = W_ERROR_INSUFFICIENT_BUFFER;
            return ASPF_NET_MIB_BUFFER_TOO_SMALL;
        }
        size_t got = 0u;
        uint64_t t0 = mono_ns();
        while (got < (size_t)exact) {
            int rem = -1;
            if (timeout_ms >= 0) {
                uint64_t el = (mono_ns() - t0) / 1000000ULL;
                if (el >= (uint64_t)timeout_ms) {
                    rep[5] = W_ERROR_TIMEOUT;
                    return ASPF_NET_MIB_NOT_SUPPORTED;
                }
                rem = (int)((uint64_t)timeout_ms - el);
            }
            struct pollfd p = {fd, POLLIN, 0};
            int pr = poll(&p, 1u, rem);
            if (pr == 0) { rep[5] = W_ERROR_TIMEOUT; return ASPF_NET_MIB_NOT_SUPPORTED; }
            if (pr < 0 && errno == EINTR) continue;
            if (pr < 0) { rep[5] = errno_to_win32(errno); return ASPF_NET_MIB_NOT_SUPPORTED; }
            ssize_t n = recv(fd, out_buf + got, (size_t)exact - got, MSG_DONTWAIT);
            if (n == 0) { rep[5] = 38u; return ASPF_NET_MIB_NOT_FOUND; }
            if (n < 0) {
                if (errno == EINTR || errno == EAGAIN) continue;
                rep[5] = errno_to_win32(errno);
                return ASPF_NET_MIB_NOT_SUPPORTED;
            }
            got += (size_t)n;
        }
        rep[4] = (uint64_t)got;
        rep[5] = W_ERROR_SUCCESS;
        return ASPF_NET_MIB_OK;
    }
    if (subop == 71u) {
        size_t sent = 0u;
        while (sent < (size_t)in_len && in_buf != NULL) {
            ssize_t n = send(fd, in_buf + sent, (size_t)in_len - sent, MSG_DONTWAIT);
            if (n > 0) sent += (size_t)n;
            else if (n < 0 && errno == EINTR) continue;
            else if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
                struct pollfd p = {fd, POLLOUT, 0};
                if (poll(&p, 1u, 5000) <= 0) { rep[5] = W_ERROR_TIMEOUT; return ASPF_NET_MIB_NOT_SUPPORTED; }
            } else {
                rep[5] = errno_to_win32(n < 0 ? errno : EPIPE);
                return ASPF_NET_MIB_NOT_SUPPORTED;
            }
        }
        rep[0] = (uint64_t)sent;
        rep[5] = W_ERROR_SUCCESS;
        return ASPF_NET_MIB_OK;
    }
    return ASPF_NET_MIB_UNAVAILABLE;
}

static int32_t op_cleanup_owner(uint64_t owner, uint64_t *rep) {
    if (owner == 0u) return ASPF_NET_MIB_OK;
    pthread_mutex_lock(&g_mu);
    for (uint32_t i = 0u; i < D_MAX_ICMP; i++) {
        if (g_icmp[i].used && g_icmp[i].owner == owner) {
            if (g_icmp[i].first_fd >= 0) close(g_icmp[i].first_fd);
            g_icmp[i].first_fd = -1;
            g_icmp[i].used = 0;
            g_icmp[i].owner = 0u;
        }
    }
    for (uint32_t i = 0u; i < D_MAX_HTTP_LISTENERS; i++) {
        if (g_http_l[i].used && g_http_l[i].owner == owner) {
            if (g_http_l[i].fd >= 0) close(g_http_l[i].fd);
            memset(&g_http_l[i], 0, sizeof(g_http_l[i]));
            g_http_l[i].fd = -1;
        }
    }
    for (uint32_t i = 0u; i < D_MAX_HTTP_CONNS; i++) {
        if (g_http_c[i].used && g_http_c[i].owner == owner) {
            if (g_http_c[i].fd >= 0) {
                (void)shutdown(g_http_c[i].fd, SHUT_RDWR);
                close(g_http_c[i].fd);
            }
            g_http_c[i].fd = -1;
            g_http_c[i].used = 0;
            g_http_c[i].owner = 0u;
        }
    }
    for (uint32_t i = 0u; i < D_MAX_WS_STREAMS; i++) {
        if (g_ws[i].used && g_ws[i].owner == owner) {
            if (g_ws[i].fd >= 0) {
                (void)shutdown(g_ws[i].fd, SHUT_RDWR);
                close(g_ws[i].fd);
            }
            g_ws[i].fd = -1;
            g_ws[i].used = 0;
            g_ws[i].owner = 0u;
        }
    }
    pthread_mutex_unlock(&g_mu);
    rep[5] = W_ERROR_SUCCESS;
    return ASPF_NET_MIB_OK;
}

// ---------------------------------------------------------------------------
// Public entry point (sole exported symbol)
// ---------------------------------------------------------------------------

int32_t aspf_runner_net_mib_dispatch(
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    (void)a4;
    (void)a5;
    (void)a6;
    uint64_t local_rep[6] = {0u, 0u, 0u, 0u, 0u, 0u};
    uint64_t *rep = rep_u64 != NULL ? rep_u64 : local_rep;
    for (int i = 0; i < 6; i++) rep[i] = 0u;

    switch (subop) {
        case 0u: return op_sysctl_query(a0, in_buf, in_len, out_buf, out_cap, rep);
        case 1u: return op_enum_interfaces(out_buf, out_cap, rep);
        case 2u: return op_anycast_v6(out_buf, out_cap, rep);
        case 3u: return op_ipv4_routes(out_buf, out_cap, rep);
        case 4u: return op_netio_neighbours(a0, out_buf, out_cap, rep);
        case 5u: return op_netio_routes(a0, out_buf, out_cap, rep);
        case 6u: return op_icmp_stats(a0, out_buf, out_cap, rep);
        case 7u: return op_ip_stats(a0, a1, out_buf, out_cap, rep);
        case 8u: return op_tcp_stats(a0, out_buf, out_cap, rep);
        case 9u: return op_udp_stats(a0, out_buf, out_cap, rep);
        case 10u: return op_endpoints(1, a0, a1, out_buf, out_cap, rep);
        case 11u: return op_endpoints(0, 0u, a1, out_buf, out_cap, rep);
        case 12u: return op_tcp_match_fd(in_buf, in_len, 1, out_buf, out_cap, rep);
        case 13u: return op_tcp_match_fd(in_buf, in_len, 0, out_buf, out_cap, rep);
        case 14u: {
            uint32_t v4 = 0u, v6 = 0u;
            count_own_endpoints(a0 != 0u, &v4, &v6);
            rep[0] = v4;
            rep[1] = v6;
            rep[5] = W_ERROR_SUCCESS;
            return ASPF_HAS_LIBPROC ? ASPF_NET_MIB_OK : ASPF_NET_MIB_UNAVAILABLE;
        }
        case 15u: {
            char name[IFNAMSIZ];
            int ok = (a0 > 0u && a0 <= 0xFFFFFFFFu && if_indextoname((unsigned)a0, name) != NULL);
            rep[0] = ok ? 1u : 0u;
            rep[5] = ok ? W_ERROR_SUCCESS : W_ERROR_DEV_NOT_EXIST;
            return ASPF_NET_MIB_OK;
        }
        case 16u: return op_igmp_groups(a0, out_buf, out_cap, rep);
        case 20u: return op_icmp_open(a0 != 0u, a7, rep);
        case 21u: return op_icmp_close(a0, a7, rep);
        case 22u: return op_icmp_echo(a0, a1 != 0u, a2, a3, a7, in_buf, in_len, out_buf, out_cap, rep);
        case 35u: {
            int ttl = read_sysctl_i32("net.inet.ip.ttl", 64);
            if (ttl < 1 || ttl > 255) ttl = 64;
            rep[0] = (uint64_t)(uint32_t)ttl;
            rep[5] = W_ERROR_SUCCESS;
            return ASPF_NET_MIB_OK;
        }
        case 41u: return op_resolv_v6(out_buf, out_cap, rep);
        case 42u: return op_posix_user_info(out_buf, out_cap, rep);
        case 43u: return op_wlan_enum_interfaces(out_buf, out_cap, rep);
        case 60u: return op_http_bind(a0, a1, a7, in_buf, in_len, rep);
        case 61u: return op_http_unbind(a7, in_buf, in_len, rep);
        case 62u: return op_http_accept(a0, a1, a7, out_buf, out_cap, rep);
        case 63u: return op_http_write(a0, a1 != 0u, a7, in_buf, in_len, rep);
        case 64u: return op_http_close(a0, a7, rep);
        case 70u:
        case 71u:
        case 72u:
        case 73u: return op_ws_stream(subop, a0, a1, a2, a7, in_buf, in_len, out_buf, out_cap, rep);
        case 99u: return op_cleanup_owner(a7, rep);
        default:
            return ASPF_NET_MIB_UNAVAILABLE;
    }
}
