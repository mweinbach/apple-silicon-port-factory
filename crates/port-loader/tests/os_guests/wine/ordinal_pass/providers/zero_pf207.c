// Dynamic Win64 guest test for the 11 newly wired iphlpapi.dll _Pf* decorated
// packet-filter exports (crates/win32-rt/src/misc/iphlpapi/pf207.rs) and their
// backing local interface lifetime/binding engine (pf.rs):
//   _PfAddFiltersToInterface@24
//   _PfAddGlobalFilterToInterface@8
//   _PfDeleteLog@0
//   _PfGetInterfaceStatistics@16
//   _PfMakeLog@4
//   _PfRebindFilters@8
//   _PfRemoveFilterHandles@12
//   _PfRemoveFiltersFromInterface@20
//   _PfRemoveGlobalFilterFromInterface@8
//   _PfSetLogBuffer@28
//   _PfTestPacket@20
// Plus core lifecycle/binding exports:
//   _PfCreateInterface@24, _PfDeleteInterface@4,
//   _PfBindInterfaceToIPAddress@12, _PfBindInterfaceToIndex@16,
//   _PfUnBindInterface@4.
// Strictly offline process-local packet evaluation and logging; zero host
// network modifications or traffic.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define Z_PAGE_STRIDE 0x4000u

#define Z_ERROR_ALREADY_ASSIGNED      85u
#define Z_ERROR_MAPPED_ALIGNMENT      1132u
#define Z_PFERROR_NO_PF_INTERFACE     23000u
#define Z_PFERROR_NO_FILTERS_GIVEN    23001u
#define Z_PFERROR_BUFFER_TOO_SMALL    23002u
#define Z_ERROR_IPV6_NOT_IMPLEMENTED  23003u

#define Z_PF_ACTION_FORWARD           0u
#define Z_PF_ACTION_DROP              1u
#define Z_PF_IPV4                     0u
#define Z_PF_IPV6                     1u

#define Z_GF_FRAGMENTS                2u
#define Z_GF_STRONGHOST               8u
#define Z_GF_FRAGCACHE                9u

#define Z_FILTER_PROTO_ANY            0u
#define Z_FILTER_PROTO_ICMP           1u
#define Z_FILTER_PROTO_TCP            6u
#define Z_FILTER_PROTO_UDP            17u

#define Z_FD_FLAGS_NOSYN              0x1u

#define Z_LB_SRC_ADDR_USE_SRCADDR     0x00000001u
#define Z_LB_SRC_ADDR_USE_DSTADDR     0x00000002u
#define Z_LB_DST_ADDR_USE_SRCADDR     0x00000004u
#define Z_LB_DST_ADDR_USE_DSTADDR     0x00000008u
#define Z_LB_SRC_MASK_LATE            0x00000010u
#define Z_LB_DST_MASK_LATE            0x00000020u

#define Z_PFFT_FILTER                 1u
#define Z_PFFT_FRAG                   2u
#define Z_PFFT_SPOOF                  3u

typedef PVOID Z_INTERFACE_HANDLE;
typedef PVOID Z_FILTER_HANDLE;

typedef struct _Z_PF_FILTER_DESCRIPTOR {
    DWORD dwFilterFlags;
    DWORD dwRule;
    DWORD pfatType;
    PBYTE SrcAddr;
    PBYTE SrcMask;
    PBYTE DstAddr;
    PBYTE DstMask;
    DWORD dwProtocol;
    DWORD fLateBound;
    WORD  wSrcPort;
    WORD  wDstPort;
    WORD  wSrcPortHighRange;
    WORD  wDstPortHighRange;
} Z_PF_FILTER_DESCRIPTOR;

typedef struct _Z_PF_FILTER_STATS {
    DWORD dwNumPacketsFiltered;
    Z_PF_FILTER_DESCRIPTOR info;
} Z_PF_FILTER_STATS;

typedef struct _Z_PF_INTERFACE_STATS {
    PVOID pvDriverContext;
    DWORD dwFlags;
    DWORD dwInDrops;
    DWORD dwOutDrops;
    DWORD eaInAction;
    DWORD eaOutAction;
    DWORD dwNumInFilters;
    DWORD dwNumOutFilters;
    DWORD dwFrag;
    DWORD dwSpoof;
    DWORD dwReserved1;
    DWORD dwReserved2;
    LARGE_INTEGER liSYN;
    LARGE_INTEGER liTotalLogged;
    DWORD dwLostLogEntries;
    Z_PF_FILTER_STATS FilterInfo[1];
} Z_PF_INTERFACE_STATS;

typedef struct _Z_PF_LATEBIND_INFO {
    PBYTE SrcAddr;
    PBYTE DstAddr;
    PBYTE Mask;
} Z_PF_LATEBIND_INFO;

typedef struct _Z_PFLOGFRAME {
    LARGE_INTEGER Timestamp;
    DWORD pfeTypeOfFrame;
    DWORD dwTotalSizeUsed;
    DWORD dwFilterRule;
    WORD  wSizeOfAdditionalData;
    WORD  wSizeOfIpHeader;
    DWORD dwInterfaceName;
    DWORD dwIPIndex;
    BYTE  bPacketData[1];
} Z_PFLOGFRAME;

/* Win64 LLP64 layout verification against SDK fltdefs.h */
_Static_assert(sizeof(Z_PF_FILTER_DESCRIPTOR) == 64, "PF_FILTER_DESCRIPTOR Win64 size");
_Static_assert(offsetof(Z_PF_FILTER_DESCRIPTOR, SrcAddr) == 16, "PF_FILTER_DESCRIPTOR.SrcAddr");
_Static_assert(offsetof(Z_PF_FILTER_DESCRIPTOR, dwProtocol) == 48, "PF_FILTER_DESCRIPTOR.dwProtocol");
_Static_assert(offsetof(Z_PF_FILTER_DESCRIPTOR, wSrcPort) == 56, "PF_FILTER_DESCRIPTOR.wSrcPort");
_Static_assert(offsetof(Z_PF_FILTER_DESCRIPTOR, wDstPortHighRange) == 62, "PF_FILTER_DESCRIPTOR.wDstPortHighRange");
_Static_assert(sizeof(Z_PF_FILTER_STATS) == 72, "PF_FILTER_STATS Win64 size");
_Static_assert(offsetof(Z_PF_FILTER_STATS, info) == 8, "PF_FILTER_STATS.info");
_Static_assert(sizeof(Z_PF_INTERFACE_STATS) == 152, "PF_INTERFACE_STATS Win64 size");
_Static_assert(offsetof(Z_PF_INTERFACE_STATS, liSYN) == 56, "PF_INTERFACE_STATS.liSYN");
_Static_assert(offsetof(Z_PF_INTERFACE_STATS, liTotalLogged) == 64, "PF_INTERFACE_STATS.liTotalLogged");
_Static_assert(offsetof(Z_PF_INTERFACE_STATS, dwLostLogEntries) == 72, "PF_INTERFACE_STATS.dwLostLogEntries");
_Static_assert(offsetof(Z_PF_INTERFACE_STATS, FilterInfo) == 80, "PF_INTERFACE_STATS.FilterInfo");
_Static_assert(sizeof(Z_PF_LATEBIND_INFO) == 24, "PF_LATEBIND_INFO Win64 size");
_Static_assert(offsetof(Z_PF_LATEBIND_INFO, DstAddr) == 8, "PF_LATEBIND_INFO.DstAddr");
_Static_assert(offsetof(Z_PF_LATEBIND_INFO, Mask) == 16, "PF_LATEBIND_INFO.Mask");
_Static_assert(sizeof(Z_PFLOGFRAME) == 40, "PFLOGFRAME Win64 size");
_Static_assert(offsetof(Z_PFLOGFRAME, dwTotalSizeUsed) == 12, "PFLOGFRAME.dwTotalSizeUsed");
_Static_assert(offsetof(Z_PFLOGFRAME, dwInterfaceName) == 24, "PFLOGFRAME.dwInterfaceName");
_Static_assert(offsetof(Z_PFLOGFRAME, bPacketData) == 32, "PFLOGFRAME.bPacketData");

typedef DWORD (WINAPI *fn_PfCreateInterface)(DWORD, DWORD, DWORD, BOOL, BOOL, Z_INTERFACE_HANDLE *);
typedef DWORD (WINAPI *fn_PfDeleteInterface)(Z_INTERFACE_HANDLE);
typedef DWORD (WINAPI *fn_PfBindInterfaceToIPAddress)(Z_INTERFACE_HANDLE, DWORD, const BYTE *);
typedef DWORD (WINAPI *fn_PfBindInterfaceToIndex)(Z_INTERFACE_HANDLE, DWORD, DWORD, const BYTE *);
typedef DWORD (WINAPI *fn_PfUnBindInterface)(Z_INTERFACE_HANDLE);
typedef DWORD (WINAPI *fn_PfAddFiltersToInterface)(Z_INTERFACE_HANDLE, DWORD, const void *, DWORD, const void *, Z_FILTER_HANDLE *);
typedef DWORD (WINAPI *fn_PfRemoveFiltersFromInterface)(Z_INTERFACE_HANDLE, DWORD, const void *, DWORD, const void *);
typedef DWORD (WINAPI *fn_PfRemoveFilterHandles)(Z_INTERFACE_HANDLE, DWORD, const Z_FILTER_HANDLE *);
typedef DWORD (WINAPI *fn_PfAddGlobalFilterToInterface)(Z_INTERFACE_HANDLE, DWORD);
typedef DWORD (WINAPI *fn_PfRemoveGlobalFilterFromInterface)(Z_INTERFACE_HANDLE, DWORD);
typedef DWORD (WINAPI *fn_PfRebindFilters)(Z_INTERFACE_HANDLE, const void *);
typedef DWORD (WINAPI *fn_PfMakeLog)(HANDLE);
typedef DWORD (WINAPI *fn_PfSetLogBuffer)(BYTE *, DWORD, DWORD, DWORD, DWORD *, DWORD *, DWORD *);
typedef DWORD (WINAPI *fn_PfDeleteLog)(void);
typedef DWORD (WINAPI *fn_PfGetInterfaceStatistics)(Z_INTERFACE_HANDLE, void *, DWORD *, BOOL);
typedef DWORD (WINAPI *fn_PfTestPacket)(Z_INTERFACE_HANDLE, Z_INTERFACE_HANDLE, DWORD, const BYTE *, DWORD *);

#define BIND_DEC(dll, type, var, sym)                                  \
    type var = (type)(void *)GetProcAddress((dll), (sym));             \
    CHECK((var) != NULL)

static uint16_t z_htons(uint16_t v) {
    return (uint16_t)(((v & 0x00FFu) << 8) | ((v & 0xFF00u) >> 8));
}

static void build_ipv4_tcp(
    BYTE pkt[40],
    const BYTE src[4],
    const BYTE dst[4],
    uint16_t sport,
    uint16_t dport,
    BYTE tcp_flags,
    uint16_t ip_id,
    uint16_t frag_word
) {
    memset(pkt, 0, 40);
    pkt[0] = 0x45;
    pkt[2] = 0;
    pkt[3] = 40;
    pkt[4] = (BYTE)(ip_id >> 8);
    pkt[5] = (BYTE)(ip_id & 0xFFu);
    pkt[6] = (BYTE)(frag_word >> 8);
    pkt[7] = (BYTE)(frag_word & 0xFFu);
    pkt[8] = 64;
    pkt[9] = (BYTE)Z_FILTER_PROTO_TCP;
    memcpy(pkt + 12, src, 4);
    memcpy(pkt + 16, dst, 4);
    pkt[20] = (BYTE)(sport >> 8);
    pkt[21] = (BYTE)(sport & 0xFFu);
    pkt[22] = (BYTE)(dport >> 8);
    pkt[23] = (BYTE)(dport & 0xFFu);
    pkt[32] = 0x50;
    pkt[33] = tcp_flags;
}

static void build_ipv4_udp(
    BYTE pkt[28],
    const BYTE src[4],
    const BYTE dst[4],
    uint16_t sport,
    uint16_t dport
) {
    memset(pkt, 0, 28);
    pkt[0] = 0x45;
    pkt[2] = 0;
    pkt[3] = 28;
    pkt[8] = 64;
    pkt[9] = (BYTE)Z_FILTER_PROTO_UDP;
    memcpy(pkt + 12, src, 4);
    memcpy(pkt + 16, dst, 4);
    pkt[20] = (BYTE)(sport >> 8);
    pkt[21] = (BYTE)(sport & 0xFFu);
    pkt[22] = (BYTE)(dport >> 8);
    pkt[23] = (BYTE)(dport & 0xFFu);
    pkt[25] = 8;
}

static void build_ipv4_icmp(
    BYTE pkt[28],
    const BYTE src[4],
    const BYTE dst[4],
    BYTE icmp_type,
    BYTE icmp_code
) {
    memset(pkt, 0, 28);
    pkt[0] = 0x45;
    pkt[2] = 0;
    pkt[3] = 28;
    pkt[8] = 64;
    pkt[9] = (BYTE)Z_FILTER_PROTO_ICMP;
    memcpy(pkt + 12, src, 4);
    memcpy(pkt + 16, dst, 4);
    pkt[20] = icmp_type;
    pkt[21] = icmp_code;
}

static Z_PF_FILTER_DESCRIPTOR make_desc(
    DWORD flags,
    DWORD rule,
    DWORD family,
    BYTE *src,
    BYTE *smask,
    BYTE *dst,
    BYTE *dmask,
    DWORD proto,
    DWORD late_bound,
    WORD sport,
    WORD dport,
    WORD sport_hi,
    WORD dport_hi
) {
    Z_PF_FILTER_DESCRIPTOR d;
    memset(&d, 0, sizeof(d));
    d.dwFilterFlags = flags;
    d.dwRule = rule;
    d.pfatType = family;
    d.SrcAddr = src;
    d.SrcMask = smask;
    d.DstAddr = dst;
    d.DstMask = dmask;
    d.dwProtocol = proto;
    d.fLateBound = late_bound;
    d.wSrcPort = sport;
    d.wDstPort = dport;
    d.wSrcPortHighRange = sport_hi;
    d.wDstPortHighRange = dport_hi;
    return d;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    CHECK(k32 != NULL && ip != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ip));

    BIND_DEC(ip, fn_PfCreateInterface, pCreate, "_PfCreateInterface@24");
    BIND_DEC(ip, fn_PfDeleteInterface, pDelete, "_PfDeleteInterface@4");
    BIND_DEC(ip, fn_PfBindInterfaceToIPAddress, pBindIp, "_PfBindInterfaceToIPAddress@12");
    BIND_DEC(ip, fn_PfBindInterfaceToIndex, pBindIdx, "_PfBindInterfaceToIndex@16");
    BIND_DEC(ip, fn_PfUnBindInterface, pUnBind, "_PfUnBindInterface@4");
    BIND_DEC(ip, fn_PfAddFiltersToInterface, pAddFilters, "_PfAddFiltersToInterface@24");
    BIND_DEC(ip, fn_PfRemoveFiltersFromInterface, pRemFilters, "_PfRemoveFiltersFromInterface@20");
    BIND_DEC(ip, fn_PfRemoveFilterHandles, pRemHandles, "_PfRemoveFilterHandles@12");
    BIND_DEC(ip, fn_PfAddGlobalFilterToInterface, pAddGlobal, "_PfAddGlobalFilterToInterface@8");
    BIND_DEC(ip, fn_PfRemoveGlobalFilterFromInterface, pRemGlobal, "_PfRemoveGlobalFilterFromInterface@8");
    BIND_DEC(ip, fn_PfRebindFilters, pRebind, "_PfRebindFilters@8");
    BIND_DEC(ip, fn_PfMakeLog, pMakeLog, "_PfMakeLog@4");
    BIND_DEC(ip, fn_PfSetLogBuffer, pSetLogBuf, "_PfSetLogBuffer@28");
    BIND_DEC(ip, fn_PfDeleteLog, pDeleteLog, "_PfDeleteLog@0");
    BIND_DEC(ip, fn_PfGetInterfaceStatistics, pGetStats, "_PfGetInterfaceStatistics@16");
    BIND_DEC(ip, fn_PfTestPacket, pTestPacket, "_PfTestPacket@20");

    /* Allocate 0x4000-stride guard pages for negative memory boundary tests. */
    BYTE *guard_block = (BYTE *)VirtualAlloc(NULL, 3u * Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_block != NULL);
    BYTE *ro_page = guard_block + Z_PAGE_STRIDE;
    BYTE *no_page = guard_block + 2u * Z_PAGE_STRIDE;
    memset(ro_page, 0x5Au, Z_PAGE_STRIDE);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(no_page, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    /* 1. Log setup before interface creation (bUseLog = TRUE attaches to active log). */
    CHECK(pDeleteLog() == ERROR_INVALID_HANDLE);
    CHECK(pMakeLog((HANDLE)(uintptr_t)0x1234u) == ERROR_INVALID_HANDLE);
    HANDLE h_mutex = CreateMutexW(NULL, FALSE, NULL);
    CHECK(h_mutex != NULL);
    CHECK(pMakeLog(h_mutex) == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(h_mutex));

    HANDLE log_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(log_event != NULL);
    HANDLE wait_only = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), log_event, GetCurrentProcess(),
                          &wait_only, SYNCHRONIZE, FALSE, 0));
    CHECK(pMakeLog(wait_only) == ERROR_ACCESS_DENIED);
    CHECK(CloseHandle(wait_only));
    CHECK(pMakeLog(log_event) == NO_ERROR);
    CHECK(pMakeLog(log_event) == Z_ERROR_ALREADY_ASSIGNED);

    /* PfSetLogBuffer validation: size < 40, alignment, threshold, entries, RO/NOACCESS. */
    BYTE *log_buf1 = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *log_buf2 = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(log_buf1 != NULL && log_buf2 != NULL);
    BYTE out_odd[24];
    memset(out_odd, 0xCC, sizeof(out_odd));
    DWORD *p_logged = (DWORD *)(void *)(out_odd + 1);
    DWORD *p_lost   = (DWORD *)(void *)(out_odd + 7);
    DWORD *p_used   = (DWORD *)(void *)(out_odd + 13);

    CHECK(pSetLogBuf(log_buf1, 32, 40, 1, p_logged, p_lost, p_used) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(pSetLogBuf(log_buf1 + 1, 64, 40, 1, p_logged, p_lost, p_used) == Z_ERROR_MAPPED_ALIGNMENT);
    CHECK(pSetLogBuf(log_buf1, 68, 40, 1, p_logged, p_lost, p_used) == Z_ERROR_MAPPED_ALIGNMENT);
    CHECK(pSetLogBuf(log_buf1, 64, 32, 1, p_logged, p_lost, p_used) == ERROR_INVALID_PARAMETER);
    CHECK(pSetLogBuf(log_buf1, 64, 128, 1, p_logged, p_lost, p_used) == ERROR_INVALID_PARAMETER);
    CHECK(pSetLogBuf(log_buf1, 64, 40, 2, p_logged, p_lost, p_used) == ERROR_INVALID_PARAMETER);
    CHECK(pSetLogBuf(ro_page, 128, 40, 2, p_logged, p_lost, p_used) == ERROR_INVALID_PARAMETER);
    CHECK(pSetLogBuf(no_page, 128, 40, 2, p_logged, p_lost, p_used) == ERROR_INVALID_PARAMETER);
    CHECK(pSetLogBuf(log_buf1, 128, 40, 2, (DWORD *)(void *)ro_page, p_lost, p_used) == ERROR_INVALID_PARAMETER);
    CHECK(pSetLogBuf(log_buf1, 128, 40, 2, (DWORD *)(void *)(log_buf1 + 1), p_lost, p_used) == ERROR_INVALID_PARAMETER);
    CHECK(pSetLogBuf(log_buf1, 128, 40, 2, p_logged, p_logged, p_used) == ERROR_INVALID_PARAMETER);

    /* Attach log_buf1 with threshold 40, max 16 entries, odd-aligned output pointers. */
    CHECK(pSetLogBuf(log_buf1, 2048, 40, 16, p_logged, p_lost, p_used) == NO_ERROR);
    DWORD logged_v = 99, lost_v = 99, used_v = 99;
    memcpy(&logged_v, p_logged, 4);
    memcpy(&lost_v, p_lost, 4);
    memcpy(&used_v, p_used, 4);
    CHECK(logged_v == 0 && lost_v == 0 && used_v == 0);
    CHECK(out_odd[0] == 0xCCu);

    /* 2. Interface creation, uniqueness, unaligned ppInterface, and local loopback bind. */
    BYTE iface_slot[sizeof(Z_INTERFACE_HANDLE) + 2];
    memset(iface_slot, 0xA5, sizeof(iface_slot));
    CHECK(pCreate(0x20701u, Z_PF_ACTION_FORWARD, 2, TRUE, TRUE, (Z_INTERFACE_HANDLE *)(void *)(iface_slot + 1)) == ERROR_INVALID_PARAMETER);
    CHECK(pCreate(0x20701u, Z_PF_ACTION_FORWARD, Z_PF_ACTION_FORWARD, TRUE, TRUE, (Z_INTERFACE_HANDLE *)(void *)ro_page) == ERROR_INVALID_PARAMETER);
    CHECK(pCreate(0x20701u, Z_PF_ACTION_FORWARD, Z_PF_ACTION_FORWARD, TRUE, TRUE, (Z_INTERFACE_HANDLE *)(void *)(iface_slot + 1)) == NO_ERROR);
    CHECK(iface_slot[0] == 0xA5u && iface_slot[sizeof(Z_INTERFACE_HANDLE) + 1] == 0xA5u);
    Z_INTERFACE_HANDLE h_in = NULL;
    memcpy(&h_in, iface_slot + 1, sizeof(h_in));
    CHECK(h_in != NULL);

    Z_INTERFACE_HANDLE h_dup = (Z_INTERFACE_HANDLE)(uintptr_t)0xDEADBEEFu;
    CHECK(pCreate(0x20701u, Z_PF_ACTION_FORWARD, Z_PF_ACTION_FORWARD, FALSE, TRUE, &h_dup) == ERROR_ALREADY_EXISTS);
    CHECK(h_dup == (Z_INTERFACE_HANDLE)(uintptr_t)0xDEADBEEFu);

    Z_INTERFACE_HANDLE h_out = NULL;
    CHECK(pCreate(0x20702u, Z_PF_ACTION_FORWARD, Z_PF_ACTION_FORWARD, FALSE, TRUE, &h_out) == NO_ERROR);
    CHECK(h_out != NULL && h_out != h_in);

    BYTE ip_lo[4] = { 127, 0, 0, 1 };
    BYTE ip_bogus[4] = { 203, 0, 113, 250 };
    CHECK(pUnBind(h_in) == ERROR_INVALID_PARAMETER);
    CHECK(pBindIp(h_in, Z_PF_IPV6, ip_lo) == Z_ERROR_IPV6_NOT_IMPLEMENTED);
    CHECK(pBindIp(h_in, Z_PF_IPV4, ip_bogus) == ERROR_NOT_FOUND);
    CHECK(pBindIp(h_in, Z_PF_IPV4, no_page) == ERROR_INVALID_PARAMETER);
    CHECK(pBindIp(h_in, Z_PF_IPV4, ip_lo) == NO_ERROR);
    CHECK(pBindIp(h_in, Z_PF_IPV4, ip_lo) == ERROR_INVALID_PARAMETER);
    CHECK(pBindIdx(h_out, 0, Z_PF_IPV4, NULL) == ERROR_INVALID_PARAMETER);

    /* 3. Add inbound + outbound filters via odd-aligned descriptor/handle arrays. */
    BYTE ip_zero[4] = { 0, 0, 0, 0 };
    BYTE ip_full[4] = { 255, 255, 255, 255 };
    BYTE src_a[4]   = { 10, 0, 1, 10 };
    BYTE dst_a[4]   = { 127, 0, 0, 1 };

    /* In[0]: TCP dst port range 8000..=8010, NOSYN, late-bound dst+mask, rule 77. */
    Z_PF_FILTER_DESCRIPTOR d_in0 = make_desc(
        Z_FD_FLAGS_NOSYN, 77, Z_PF_IPV4,
        ip_zero, ip_zero, dst_a, ip_full,
        Z_FILTER_PROTO_TCP, Z_LB_DST_ADDR_USE_DSTADDR | Z_LB_DST_MASK_LATE,
        0, 8000, 0, 8010
    );
    /* In[1]: UDP wire-order exact dst port htons(5353), HighRange == 0, rule 88. */
    Z_PF_FILTER_DESCRIPTOR d_in1 = make_desc(
        0, 88, Z_PF_IPV4,
        ip_zero, ip_zero, ip_zero, ip_zero,
        Z_FILTER_PROTO_UDP, 0,
        0, z_htons(5353), 0, 0
    );
    /* Out[0] on h_out: ICMP type 8 code 0, rule 99. */
    Z_PF_FILTER_DESCRIPTOR d_out0 = make_desc(
        0, 99, Z_PF_IPV4,
        ip_zero, ip_zero, ip_zero, ip_zero,
        Z_FILTER_PROTO_ICMP, 0,
        8, 0, 0, 0
    );

    BYTE in_arr_raw[2 * sizeof(Z_PF_FILTER_DESCRIPTOR) + 2];
    memset(in_arr_raw, 0x33, sizeof(in_arr_raw));
    memcpy(in_arr_raw + 1, &d_in0, sizeof(d_in0));
    memcpy(in_arr_raw + 1 + sizeof(d_in0), &d_in1, sizeof(d_in1));

    BYTE fh_raw[2 * sizeof(Z_FILTER_HANDLE) + 2];
    memset(fh_raw, 0x77, sizeof(fh_raw));

    /* Negative filter checks first. */
    CHECK(pAddFilters(h_in, 0, NULL, 0, NULL, NULL) == Z_PFERROR_NO_FILTERS_GIVEN);
    CHECK(pAddFilters(h_in, 1, in_arr_raw + 1, 0, NULL, (Z_FILTER_HANDLE *)(void *)ro_page) == ERROR_INVALID_PARAMETER);
    CHECK(pAddFilters(h_in, 1, no_page, 0, NULL, NULL) == ERROR_INVALID_PARAMETER);
    Z_PF_FILTER_DESCRIPTOR d_v6 = d_in0;
    d_v6.pfatType = Z_PF_IPV6;
    CHECK(pAddFilters(h_in, 1, &d_v6, 0, NULL, NULL) == Z_ERROR_IPV6_NOT_IMPLEMENTED);
    Z_PF_FILTER_DESCRIPTOR d_bad_range = d_in0;
    d_bad_range.wDstPort = 9000;
    d_bad_range.wDstPortHighRange = 8000;
    CHECK(pAddFilters(h_in, 1, &d_bad_range, 0, NULL, NULL) == ERROR_INVALID_PARAMETER);
    Z_PF_FILTER_DESCRIPTOR d_null_addr = d_in0;
    d_null_addr.SrcAddr = NULL;
    CHECK(pAddFilters(h_in, 1, &d_null_addr, 0, NULL, NULL) == ERROR_INVALID_PARAMETER);

    /* Positive filter add on h_in and h_out. */
    CHECK(pAddFilters(h_in, 2, in_arr_raw + 1, 0, NULL, (Z_FILTER_HANDLE *)(void *)(fh_raw + 1)) == NO_ERROR);
    CHECK(fh_raw[0] == 0x77u && fh_raw[2 * sizeof(Z_FILTER_HANDLE) + 1] == 0x77u);
    Z_FILTER_HANDLE fh_in0 = NULL, fh_in1 = NULL;
    memcpy(&fh_in0, fh_raw + 1, sizeof(fh_in0));
    memcpy(&fh_in1, fh_raw + 1 + sizeof(fh_in0), sizeof(fh_in1));
    CHECK(fh_in0 != NULL && fh_in1 != NULL && fh_in0 != fh_in1);

    Z_FILTER_HANDLE fh_out0 = NULL;
    CHECK(pAddFilters(h_out, 0, NULL, 1, &d_out0, &fh_out0) == NO_ERROR);
    CHECK(fh_out0 != NULL && fh_out0 != fh_in0);

    /* 4. Offline packet evaluation via PfTestPacket + log event signaling. */
    BYTE act_raw[6];
    memset(act_raw, 0xEE, sizeof(act_raw));
    DWORD *p_act = (DWORD *)(void *)(act_raw + 1);
    DWORD act = 99u;

    /* Both interfaces NULL -> FORWARD. */
    CHECK(pTestPacket(NULL, NULL, 0, NULL, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_FORWARD && act_raw[0] == 0xEEu && act_raw[5] == 0xEEu);

    /* Same non-NULL interface for in and out -> ERROR_INVALID_PARAMETER. */
    BYTE tcp_syn[40], tcp_ack[40], udp_hit[28], udp_miss[28], icmp_req[28], icmp_rep[28];
    build_ipv4_tcp(tcp_syn, src_a, dst_a, 50000, 8005, 0x02, 10, 0);
    build_ipv4_tcp(tcp_ack, src_a, dst_a, 50000, 8005, 0x10, 11, 0);
    build_ipv4_udp(udp_hit, src_a, dst_a, 40000, 5353);
    build_ipv4_udp(udp_miss, src_a, dst_a, 40000, 5354);
    build_ipv4_icmp(icmp_req, src_a, dst_a, 8, 0);
    build_ipv4_icmp(icmp_rep, src_a, dst_a, 0, 0);

    CHECK(pTestPacket(h_in, h_in, sizeof(tcp_ack), tcp_ack, p_act) == ERROR_INVALID_PARAMETER);
    CHECK(pTestPacket(h_in, NULL, 12, tcp_ack, p_act) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(pTestPacket(h_in, NULL, 0x10000u, tcp_ack, p_act) == ERROR_INVALID_PARAMETER);
    CHECK(pTestPacket(h_in, NULL, sizeof(tcp_ack), no_page, p_act) == ERROR_INVALID_PARAMETER);
    CHECK(pTestPacket(h_in, NULL, sizeof(tcp_ack), tcp_ack, (DWORD *)(void *)ro_page) == ERROR_INVALID_PARAMETER);

    /* Pure TCP SYN misses FD_FLAGS_NOSYN -> FORWARD (and event not signaled yet). */
    CHECK(WaitForSingleObject(log_event, 0) == WAIT_TIMEOUT);
    CHECK(pTestPacket(h_in, h_out, sizeof(tcp_syn), tcp_syn, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_FORWARD);
    CHECK(WaitForSingleObject(log_event, 0) == WAIT_TIMEOUT);

    /* Established TCP ACK hits In[0] (rule 77) -> DROP and signals log_event! */
    CHECK(pTestPacket(h_in, h_out, sizeof(tcp_ack), tcp_ack, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);
    CHECK(WaitForSingleObject(log_event, 0) == WAIT_OBJECT_0);

    /* UDP exact wire port 5353 hits In[1] -> DROP; 5354 -> FORWARD. */
    CHECK(pTestPacket(h_in, NULL, sizeof(udp_hit), udp_hit, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);
    CHECK(pTestPacket(h_in, NULL, sizeof(udp_miss), udp_miss, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_FORWARD);

    /* Inbound h_in forwards ICMP, outbound h_out drops ICMP echo request (type 8, code 0). */
    CHECK(pTestPacket(h_in, h_out, sizeof(icmp_req), icmp_req, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);
    CHECK(pTestPacket(h_in, h_out, sizeof(icmp_rep), icmp_rep, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_FORWARD);

    /* 5. Global filters: GF_FRAGMENTS, GF_STRONGHOST, GF_FRAGCACHE. */
    CHECK(pAddGlobal(h_in, 777u) == ERROR_INVALID_PARAMETER);
    CHECK(pRemGlobal(h_in, 777u) == ERROR_INVALID_PARAMETER);
    CHECK(pRemGlobal(h_in, Z_GF_FRAGMENTS) == ERROR_NOT_FOUND);

    /* Refcounted GF_FRAGMENTS */
    CHECK(pAddGlobal(h_in, Z_GF_FRAGMENTS) == NO_ERROR);
    CHECK(pAddGlobal(h_in, Z_GF_FRAGMENTS) == NO_ERROR);
    BYTE frag0[40], frag1[40];
    build_ipv4_tcp(frag0, src_a, dst_a, 50001, 443, 0x10, 0x4455, 0x2000);
    build_ipv4_tcp(frag1, src_a, dst_a, 1, 2, 0x10, 0x4455, 0x0003);
    CHECK(pTestPacket(h_in, NULL, sizeof(frag0), frag0, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);
    /* First remove still leaves refcount == 1 -> still drops non-initial fragment too. */
    CHECK(pRemGlobal(h_in, Z_GF_FRAGMENTS) == NO_ERROR);
    CHECK(pTestPacket(h_in, NULL, sizeof(frag1), frag1, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);
    /* Second remove deactivates GF_FRAGMENTS; third returns ERROR_NOT_FOUND. */
    CHECK(pRemGlobal(h_in, Z_GF_FRAGMENTS) == NO_ERROR);
    CHECK(pRemGlobal(h_in, Z_GF_FRAGMENTS) == ERROR_NOT_FOUND);

    /* GF_STRONGHOST against bound 127.0.0.1: non-local dst 10.99.0.1 drops as spoof. */
    CHECK(pAddGlobal(h_in, Z_GF_STRONGHOST) == NO_ERROR);
    BYTE spoof_dst[4] = { 10, 99, 0, 1 };
    BYTE spoof_pkt[40];
    build_ipv4_tcp(spoof_pkt, src_a, spoof_dst, 50002, 443, 0x10, 20, 0);
    CHECK(pTestPacket(h_in, NULL, sizeof(spoof_pkt), spoof_pkt, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);
    CHECK(pRemGlobal(h_in, Z_GF_STRONGHOST) == NO_ERROR);

    /* GF_FRAGCACHE: initial fragment to blocked port 8005 caches port; trailing fragment drops. */
    CHECK(pAddGlobal(h_in, Z_GF_FRAGCACHE) == NO_ERROR);
    BYTE fc0[40], fc1[40];
    build_ipv4_tcp(fc0, src_a, dst_a, 50003, 8005, 0x10, 0x7788, 0x2000);
    build_ipv4_tcp(fc1, src_a, dst_a, 11, 22, 0x02, 0x7788, 0x0003);
    CHECK(pTestPacket(h_in, NULL, sizeof(fc0), fc0, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);
    CHECK(pTestPacket(h_in, NULL, sizeof(fc1), fc1, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);
    CHECK(pRemGlobal(h_in, Z_GF_FRAGCACHE) == NO_ERROR);
    CHECK(pTestPacket(h_in, NULL, sizeof(fc1), fc1, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_FORWARD);

    /* 6. Swap log buffer and parse logged PFLOGFRAME records from log_buf1! */
    CHECK(pSetLogBuf(log_buf2, 2048, 40, 16, p_logged, p_lost, p_used) == NO_ERROR);
    memcpy(&logged_v, p_logged, 4);
    memcpy(&lost_v, p_lost, 4);
    memcpy(&used_v, p_used, 4);
    /* Dropped on h_in: tcp_ack (FILTER 77), udp_hit (FILTER 88), 2x frag0 (FRAG),
       spoof_pkt (SPOOF), fc0 (FILTER 77), fc1 (FILTER 77) = 7 logged frames! */
    CHECK(logged_v == 7u && lost_v == 0u && used_v >= 7u * 40u);
    {
        DWORD off = 0;
        DWORD count = 0;
        BOOL saw_filter77 = FALSE, saw_frag = FALSE, saw_spoof = FALSE;
        while (off < used_v) {
            const Z_PFLOGFRAME *fr = (const Z_PFLOGFRAME *)(const void *)(log_buf1 + off);
            CHECK(fr->Timestamp.QuadPart > 116444736000000000LL);
            CHECK(fr->dwTotalSizeUsed >= 40u && (fr->dwTotalSizeUsed & 7u) == 0u);
            CHECK(off + fr->dwTotalSizeUsed <= used_v);
            CHECK(fr->wSizeOfIpHeader == 20u);
            CHECK(fr->dwInterfaceName == 0x20701u);
            CHECK(fr->dwIPIndex != 0u);
            if (fr->pfeTypeOfFrame == Z_PFFT_FILTER && fr->dwFilterRule == 77u) {
                saw_filter77 = TRUE;
                CHECK(memcmp(fr->bPacketData, tcp_ack, 20) == 0 ||
                      memcmp(fr->bPacketData, fc0, 20) == 0 ||
                      memcmp(fr->bPacketData, fc1, 20) == 0);
            } else if (fr->pfeTypeOfFrame == Z_PFFT_FRAG) {
                saw_frag = TRUE;
            } else if (fr->pfeTypeOfFrame == Z_PFFT_SPOOF) {
                saw_spoof = TRUE;
            }
            off += fr->dwTotalSizeUsed;
            count++;
        }
        CHECK(count == 7u && saw_filter77 && saw_frag && saw_spoof);
    }

    /* 7. Live log-buffer revalidation: protect log_buf2 as PAGE_READONLY before PfTestPacket. */
    CHECK(ResetEvent(log_event));
    CHECK(VirtualProtect(log_buf2, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(pTestPacket(h_in, NULL, sizeof(tcp_ack), tcp_ack, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);
    CHECK(WaitForSingleObject(log_event, 0) == WAIT_OBJECT_0);
    /* Swap back to log_buf1 -> must report 0 logged and 1 lost without faulting! */
    CHECK(pSetLogBuf(log_buf1, 2048, 40, 16, p_logged, p_lost, p_used) == NO_ERROR);
    memcpy(&logged_v, p_logged, 4);
    memcpy(&lost_v, p_lost, 4);
    memcpy(&used_v, p_used, 4);
    CHECK(logged_v == 0u && lost_v == 1u && used_v == 0u);
    CHECK(VirtualProtect(log_buf2, Z_PAGE_STRIDE, PAGE_READWRITE, &old_prot));

    /* 8. PfRebindFilters (odd-aligned PF_LATEBIND_INFO) updates late-bound In[0]. */
    BYTE new_src[4] = { 192, 168, 77, 1 };
    BYTE new_dst[4] = { 192, 168, 77, 42 };
    BYTE new_msk[4] = { 255, 255, 255, 255 };
    Z_PF_LATEBIND_INFO lb;
    lb.SrcAddr = new_src;
    lb.DstAddr = new_dst;
    lb.Mask = new_msk;
    BYTE lb_raw[sizeof(Z_PF_LATEBIND_INFO) + 2];
    memcpy(lb_raw + 1, &lb, sizeof(lb));

    CHECK(pRebind(h_in, no_page) == ERROR_INVALID_PARAMETER);
    Z_PF_LATEBIND_INFO lb_bad = lb;
    lb_bad.Mask = no_page;
    CHECK(pRebind(h_in, &lb_bad) == ERROR_INVALID_PARAMETER);
    CHECK(pRebind(h_in, lb_raw + 1) == NO_ERROR);

    /* Old dst_a now forwards; new_dst drops! */
    CHECK(pTestPacket(h_in, NULL, sizeof(tcp_ack), tcp_ack, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_FORWARD);
    BYTE tcp_rebound[40];
    build_ipv4_tcp(tcp_rebound, src_a, new_dst, 50000, 8005, 0x10, 30, 0);
    CHECK(pTestPacket(h_in, NULL, sizeof(tcp_rebound), tcp_rebound, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_DROP);

    /* 9. PfGetInterfaceStatistics: size probe, header-only, full odd-aligned + reset. */
    DWORD stats_sz = 0;
    CHECK(pGetStats(h_in, NULL, &stats_sz, FALSE) == Z_PFERROR_BUFFER_TOO_SMALL);
    CHECK(stats_sz == 80u + 2u * (72u + 16u));
    CHECK(pGetStats(h_in, ro_page, &stats_sz, FALSE) == ERROR_INVALID_PARAMETER);
    CHECK(pGetStats(h_in, log_buf2, (DWORD *)(void *)ro_page, FALSE) == ERROR_INVALID_PARAMETER);

    BYTE hdr_buf[80];
    DWORD hdr_sz = 80u;
    CHECK(pGetStats(h_in, hdr_buf, &hdr_sz, TRUE) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(hdr_sz == stats_sz);
    {
        Z_PF_INTERFACE_STATS hdr;
        memcpy(&hdr, hdr_buf, 80);
        CHECK(hdr.pvDriverContext != NULL);
        CHECK(hdr.dwInDrops == 9u);
        CHECK(hdr.dwNumInFilters == 2u && hdr.dwNumOutFilters == 0u);
        CHECK(hdr.dwFrag == 2u && hdr.dwSpoof == 1u);
        CHECK(hdr.dwLostLogEntries == 1u);
        CHECK(hdr.liTotalLogged.QuadPart == 8LL);
    }

    BYTE *full_raw = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(full_raw != NULL);
    BYTE *stats_odd = full_raw + 1;
    DWORD full_sz = stats_sz;
    CHECK(pGetStats(h_in, stats_odd, &full_sz, TRUE) == NO_ERROR);
    CHECK(full_sz == stats_sz);
    {
        Z_PF_FILTER_STATS fs0, fs1;
        memcpy(&fs0, stats_odd + 80u, sizeof(fs0));
        memcpy(&fs1, stats_odd + 80u + 72u, sizeof(fs1));
        CHECK(fs0.info.dwRule == 77u && fs0.dwNumPacketsFiltered == 5u);
        CHECK(fs1.info.dwRule == 88u && fs1.dwNumPacketsFiltered == 1u);
        /* Self-contained pointers inside caller buffer reflect rebound DstAddr 192.168.77.42. */
        CHECK(fs0.info.DstAddr >= stats_odd && fs0.info.DstAddr + 4 <= stats_odd + stats_sz);
        CHECK(memcmp(fs0.info.DstAddr, new_dst, 4) == 0);
        CHECK(memcmp(fs0.info.DstMask, new_msk, 4) == 0);
    }
    /* Counters were reset by fResetCounters = TRUE. */
    CHECK(pGetStats(h_in, stats_odd, &full_sz, FALSE) == NO_ERROR);
    {
        DWORD drops_after = 99u;
        memcpy(&drops_after, stats_odd + 12u, 4);
        CHECK(drops_after == 0u);
    }

    /* 10. Filter removal by handle (isolation + transactional dup) and by descriptor. */
    CHECK(pRemHandles(h_out, 1, &fh_in0) == ERROR_INVALID_HANDLE);
    Z_FILTER_HANDLE dup_h[2] = { fh_in0, fh_in0 };
    CHECK(pRemHandles(h_in, 2, dup_h) == ERROR_INVALID_HANDLE);
    CHECK(pRemHandles(h_in, 1, &fh_in0) == NO_ERROR);
    CHECK(pRemHandles(h_in, 1, &fh_in0) == ERROR_INVALID_HANDLE);
    /* Rebound TCP filter is gone -> tcp_rebound now forwards! */
    CHECK(pTestPacket(h_in, NULL, sizeof(tcp_rebound), tcp_rebound, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_FORWARD);

    /* Remove remaining UDP filter by descriptor -> udp_hit now forwards, second remove fails. */
    CHECK(pRemFilters(h_in, 0, NULL, 0, NULL) == Z_PFERROR_NO_FILTERS_GIVEN);
    CHECK(pRemFilters(h_in, 1, &d_in1, 0, NULL) == NO_ERROR);
    CHECK(pRemFilters(h_in, 1, &d_in1, 0, NULL) == ERROR_NOT_FOUND);
    CHECK(pTestPacket(h_in, NULL, sizeof(udp_hit), udp_hit, p_act) == NO_ERROR);
    memcpy(&act, p_act, 4);
    CHECK(act == Z_PF_ACTION_FORWARD);

    /* 11. Teardown & post-delete handle rejection across all interface APIs. */
    CHECK(pUnBind(h_in) == NO_ERROR);
    CHECK(pDelete(h_in) == NO_ERROR);
    CHECK(pDelete(h_out) == NO_ERROR);
    CHECK(pDelete(h_in) == Z_PFERROR_NO_PF_INTERFACE);
    CHECK(pAddFilters(h_in, 1, &d_in1, 0, NULL, NULL) == Z_PFERROR_NO_PF_INTERFACE);
    CHECK(pRemFilters(h_in, 1, &d_in1, 0, NULL) == Z_PFERROR_NO_PF_INTERFACE);
    CHECK(pRemHandles(h_in, 1, &fh_in1) == Z_PFERROR_NO_PF_INTERFACE);
    CHECK(pAddGlobal(h_in, Z_GF_FRAGMENTS) == Z_PFERROR_NO_PF_INTERFACE);
    CHECK(pRemGlobal(h_in, Z_GF_FRAGMENTS) == Z_PFERROR_NO_PF_INTERFACE);
    CHECK(pRebind(h_in, &lb) == Z_PFERROR_NO_PF_INTERFACE);
    CHECK(pGetStats(h_in, stats_odd, &full_sz, FALSE) == Z_PFERROR_NO_PF_INTERFACE);
    CHECK(pTestPacket(h_in, NULL, sizeof(udp_hit), udp_hit, p_act) == Z_PFERROR_NO_PF_INTERFACE);

    CHECK(pDeleteLog() == NO_ERROR);
    CHECK(pDeleteLog() == ERROR_INVALID_HANDLE);
    CHECK(pSetLogBuf(log_buf1, 2048, 40, 16, p_logged, p_lost, p_used) == ERROR_INVALID_HANDLE);

    CHECK(CloseHandle(log_event));
    CHECK(VirtualFree(full_raw, 0, MEM_RELEASE));
    CHECK(VirtualFree(log_buf2, 0, MEM_RELEASE));
    CHECK(VirtualFree(log_buf1, 0, MEM_RELEASE));
    CHECK(VirtualFree(guard_block, 0, MEM_RELEASE));
    CHECK(FreeLibrary(ip));
    puts("PASS zero_pf207");
    return 0;
}
