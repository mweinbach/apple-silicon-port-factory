// Verified Win64 dynamic guest test for:
//   - user32!#2619 (QueryDisplayConfig2, unnamed ordinal, user32 26100 RVA 0x5ef60,
//     thin 5-arg wrapper -> win32u!NtUserQueryDisplayConfig -> ntdll!RtlNtStatusToDosError;
//     win32kbase 26100 NtUserQueryDisplayConfig RVA 0x366f0, DrvQueryDisplayConfig RVA 0x11a9b0)
//   - user32!#2618 (SetDisplayConfig2, unnamed ordinal, user32 26100 RVA 0x6e690,
//     thin 5-arg wrapper -> win32u!NtUserSetDisplayConfig -> ntdll!RtlNtStatusToDosError;
//     win32kbase 26100 NtUserSetDisplayConfig RVA 0x188630, xxxUserSetDisplayConfig RVA 0x188e50,
//     DrvSetDisplayConfigValidateParams RVA 0x1dffcc)
//
// Exercises:
//   - Ordinal privacy & export visibility: user32!#2618, #2619, #2620 resolve only by ordinal
//     (named exports and "#NNNN" strings all absent)
//   - Live guest active query via user32!#2619 QueryDisplayConfig2(QDC_ONLY_ACTIVE_PATHS, ...)
//     verified field-for-field against public QueryDisplayConfig / GetDisplayConfigBufferSizes /
//     DisplayConfigGetDeviceInfo as independent oracle, plus over-provisioned capacity shrink,
//     short-buffer rejection, and trailing sentinel preservation
//   - Positive QDC_DATABASE_CURRENT query with topology ID and 28-byte state token comparing
//     gdi32!GdiEntry13 / gdi32!#1016 / gdi32!#1004 and 16 trailing zero bytes
//   - Multi-display-safe validation via user32!#2618 SetDisplayConfig2 using full masked #2619
//     paths (plus single-path #2620 FunctionalizeDisplayConfig roundtrip conditioned on
//     q2_count == 1), SDC_TOPOLOGY_SUPPLIED strict 0x800CF00000000000 flag mask, live/sentinel/
//     stale tokens, unsupported SDC_APPLY & valid broker rejection, read-only input acceptance,
//     and no display state mutation
//   - Negative validation across invalid QDC/SDC flags, broker/0x10000 pairing, null pointers,
//     zero/overflow counts, 4-byte alignment checks, 16 KiB PAGE_NOACCESS / PAGE_READONLY guard
//     boundaries (with win32kbase 0x188db6 stale-token override 0xC0262337 + LastError 998 on
//     faulty #2618 state_token probes mis_tok/straddle_tok; 87 + 998 on all other probes),
//     per-path fields, pinned timing, wire format/color space, clip, flags2, and duplicate clone
//     rejection.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p_##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress((mod), MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#define PAGE_STRIDE                 0x4000u
#define PATH_PUBLIC_SIZE            72u
#define MODE_PUBLIC_SIZE            64u
#define PATH_INTERNAL_SIZE          0xD8u
#define STATE_TOKEN_SIZE            0x1Cu
#define MAX_PATH_COUNT              0x400u

// win32kbase 26100 SEH filters 25456e, 2545a0 and 255110 call
// SetLastNtError for the fault, leaving STATUS_INVALID_PARAMETER as result.
#define CHECK_PROBE(call) do { \
    SetLastError(0x4242u); \
    CHECK((call) == ERROR_INVALID_PARAMETER); \
    CHECK(GetLastError() == ERROR_NOACCESS); \
} while (0)

// win32kbase 26100 NtUserSetDisplayConfig SEH filter 255110 sets LastError = ERROR_NOACCESS (998)
// and sets status = STATUS_INVALID_PARAMETER, then failure exit 188db6 checks the zero-filled
// local 28-byte token when caller state_token != NULL, overriding the return to
// STATUS_GRAPHICS_STALE_VIDPN_TOPOLOGY -> 0xC0262337.
#define CHECK_SET_TOKEN_PROBE(call) do { \
    SetLastError(0x4242u); \
    CHECK((call) == G_ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY); \
    CHECK(GetLastError() == ERROR_NOACCESS); \
} while (0)

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS               0u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED         50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER     87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER   122u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS              998u
#endif

#define G_ERROR_BAD_CONFIGURATION             1610u
#define G_ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY 0xC0262337u

#define G_QDC_ALL_PATHS                 0x00000001u
#define G_QDC_ONLY_ACTIVE_PATHS         0x00000002u
#define G_QDC_DATABASE_CURRENT          0x00000004u
#define G_QDC_VIRTUAL_MODE_AWARE        0x00000010u
#define G_QDC_VIRTUAL_REFRESH_AWARE     0x00000040u

#define G_SDC_TOPOLOGY_INTERNAL         0x00000001u
#define G_SDC_TOPOLOGY_CLONE            0x00000002u
#define G_SDC_TOPOLOGY_EXTEND           0x00000004u
#define G_SDC_TOPOLOGY_EXTERNAL         0x00000008u
#define G_SDC_TOPOLOGY_SUPPLIED         0x00000010u
#define G_SDC_USE_SUPPLIED              0x00000020u
#define G_SDC_VALIDATE                  0x00000040u
#define G_SDC_APPLY                     0x00000080u
#define G_SDC_NO_OPTIMIZATION           0x00000100u
#define G_SDC_ALLOW_CHANGES             0x00000400u
#define G_SDC_PATH_PERSIST_IF_REQ       0x00000800u
#define G_SDC_ALLOW_PATH_ORDER_CHANGES  0x00002000u
#define G_SDC_VIRTUAL_MODE_AWARE        0x00008000u
#define G_SDC_USE_BROKER                0x00010000u
#define G_SDC_VIRTUAL_REFRESH_AWARE     0x00020000u

#define G_TOPOLOGY_INTERNAL             1u
#define G_TOPOLOGY_EXTEND               4u
#define G_TOPOLOGY_EXTERNAL             8u
#define G_TOPOLOGY_FORCE_UINT32         0xFFFFFFFFu

#define G_DEVINFO_GET_BASE_TYPE         6u
#define G_DEVINFO_GET_VIRT_RES          7u

#define G_MODE_TYPE_SOURCE              1u
#define G_MODE_TYPE_TARGET              2u
#define G_MODE_TYPE_DESKTOP_IMAGE       3u

#define F_TARGET_ACTIVE_TOTAL           (1ULL << 0)
#define F_TARGET_VSYNC                  (1ULL << 1)
#define F_TARGET_SCANLINE               (1ULL << 2)
#define F_WIRE_FORMAT                   (1ULL << 3)
#define F_TARGET_SIGNAL_EXT             (1ULL << 7)
#define F_TARGET_SIGNAL_ALL             (F_TARGET_ACTIVE_TOTAL | F_TARGET_VSYNC | F_TARGET_SCANLINE | F_TARGET_SIGNAL_EXT)
#define F_SOURCE_MODE                   (1ULL << 8)
#define F_ROTATION                      (1ULL << 9)
#define F_POSITION                      (1ULL << 11)
#define F_SCALING                       (1ULL << 16)
#define F_CONTENT_SIZE                  (1ULL << 17)
#define F_DESKTOP_IMAGE_CLIP            (1ULL << 23)
#define F_VIRTUAL_REFRESH               (1ULL << 24)
#define F_SKIP_CLIP_VALIDATE            (1ULL << 36)
#define F_PIXEL_FORMAT_ONLY             (1ULL << 39)
#define F_EFFECTIVE_SCALING             (1ULL << 42)
#define F_ADAPTER_LUID                  (1ULL << 44)
#define F_SOURCE_ID                     (1ULL << 45)
#define F_TARGET_ID                     (1ULL << 46)
#define F_OUTPUT_TECH                   (1ULL << 47)
#define F_CLONE_GROUP                   (1ULL << 50)
#define F_VIRTUALIZATION                (1ULL << 51)
#define F_ACTIVE                        (1ULL << 63)

#define F_REQUIRED                      0x8004700000000000ULL
#define F_ALLOWED_IN                    0x802CF19001830F8FULL
#define F_ALLOWED_TOPO_SUPPLIED         0x800CF00000000000ULL
#define F_QUERY_CORE_REQUIRED \
    (F_ACTIVE | F_CLONE_GROUP | F_OUTPUT_TECH | F_TARGET_ID | F_SOURCE_ID | \
     F_ADAPTER_LUID | F_CONTENT_SIZE | F_POSITION | F_ROTATION | F_SOURCE_MODE | \
     F_TARGET_SIGNAL_ALL)

typedef DWORD (WINAPI *PFN_QueryDisplayConfig2)(
    UINT32 flags,
    UINT32 *num_paths,
    void *paths,
    UINT32 *topology_id,
    void *state_token
);

typedef DWORD (WINAPI *PFN_SetDisplayConfig2)(
    UINT32 num_paths,
    const void *paths,
    UINT32 flags,
    const void *state_token,
    HANDLE broker_handle
);

typedef DWORD (WINAPI *PFN_FunctionalizeDisplayConfig)(
    UINT32 flags,
    UINT32 *num_paths,
    void *paths,
    const void *state_token,
    HANDLE broker_handle,
    UINT32 *out_topology_id
);

typedef LONG (WINAPI *PFN_GetDisplayConfigBufferSizes)(UINT32 flags, UINT32 *np, UINT32 *nm);
typedef LONG (WINAPI *PFN_QueryDisplayConfig)(
    UINT32 flags, UINT32 *np, void *paths, UINT32 *nm, void *modes, UINT32 *topo
);
typedef LONG (WINAPI *PFN_DisplayConfigGetDeviceInfo)(void *pkt);
typedef UINT32 (WINAPI *PFN_GdiCounter)(void);

typedef struct {
    uint64_t align_anchor;
    uint8_t  raw[PATH_INTERNAL_SIZE];
} AlignedPathBuf;

typedef struct {
    uint64_t align_anchor;
    uint8_t  raw[STATE_TOKEN_SIZE + 8u];
} AlignedTokenBuf;

static uint32_t rd_u32(const uint8_t *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static int32_t rd_i32(const uint8_t *p, size_t off) {
    int32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const uint8_t *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(uint8_t *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(uint8_t *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(uint8_t *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void init_minimal_path(uint8_t *p, uint64_t luid, uint32_t src_id, uint32_t tgt_id, uint32_t clone_grp) {
    memset(p, 0, PATH_INTERNAL_SIZE);
    wr_u64(p, 0x00, F_REQUIRED);
    wr_u64(p, 0x10, luid);
    wr_u32(p, 0x18, src_id);
    wr_u32(p, 0x1C, tgt_id);
    wr_u32(p, 0x9C, clone_grp);
}

static uint32_t public_pixfmt_to_d3dddi(uint32_t pub_fmt) {
    switch (pub_fmt) {
    case 1u: return 41u; // DISPLAYCONFIG_PIXELFORMAT_8BPP  -> D3DDDIFMT_P8
    case 2u: return 23u; // DISPLAYCONFIG_PIXELFORMAT_16BPP -> D3DDDIFMT_R5G6B5
    case 3u: return 20u; // DISPLAYCONFIG_PIXELFORMAT_24BPP -> D3DDDIFMT_R8G8B8
    case 4u: return 21u; // DISPLAYCONFIG_PIXELFORMAT_32BPP -> D3DDDIFMT_A8R8G8B8
    default: return 0u;
    }
}

static int query_devinfo_u32(
    PFN_DisplayConfigGetDeviceInfo p_get,
    uint32_t type,
    uint64_t luid,
    uint32_t id,
    uint32_t *out_val
) {
    uint8_t pkt[24];
    memset(pkt, 0, sizeof(pkt));
    wr_u32(pkt, 0, type);
    wr_u32(pkt, 4, 24u);
    wr_u64(pkt, 8, luid);
    wr_u32(pkt, 16, id);
    if (p_get(pkt) != 0) {
        return 0;
    }
    *out_val = rd_u32(pkt, 20);
    return 1;
}

static int all_bytes_eq(const uint8_t *buf, size_t len, uint8_t val) {
    for (size_t i = 0; i < len; ++i) {
        if (buf[i] != val) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    HMODULE h_user32 = LoadLibraryA("user32.dll");
    HMODULE h_gdi32 = LoadLibraryA("gdi32.dll");
    CHECK(h_user32 != NULL);
    CHECK(h_gdi32 != NULL);

    // 1. Export visibility & ordinal privacy for user32!#2618, #2619, #2620.
    BIND_ORD(h_user32, 2618, p_SetDisplayConfig2, PFN_SetDisplayConfig2);
    BIND_ORD(h_user32, 2619, p_QueryDisplayConfig2, PFN_QueryDisplayConfig2);
    BIND_ORD(h_user32, 2620, p_FunctionalizeDisplayConfig, PFN_FunctionalizeDisplayConfig);

    CHECK(GetProcAddress(h_user32, "SetDisplayConfig2") == NULL);
    CHECK(GetProcAddress(h_user32, "#2618") == NULL);
    CHECK(GetProcAddress(h_user32, "QueryDisplayConfig2") == NULL);
    CHECK(GetProcAddress(h_user32, "#2619") == NULL);
    CHECK(GetProcAddress(h_user32, "FunctionalizeDisplayConfig") == NULL);
    CHECK(GetProcAddress(h_user32, "#2620") == NULL);

    BIND(h_user32, GetDisplayConfigBufferSizes, PFN_GetDisplayConfigBufferSizes);
    BIND(h_user32, QueryDisplayConfig, PFN_QueryDisplayConfig);
    BIND(h_user32, DisplayConfigGetDeviceInfo, PFN_DisplayConfigGetDeviceInfo);

    BIND(h_gdi32, GdiEntry13, PFN_GdiCounter);
    BIND_ORD(h_gdi32, 1016, p_DrvQueryMonitorUniqueness, PFN_GdiCounter);
    BIND_ORD(h_gdi32, 1004, p_DrvQueryAdapterPopulationUniqueness, PFN_GdiCounter);

    CHECK((uintptr_t)p_SetDisplayConfig2 != (uintptr_t)p_QueryDisplayConfig2);
    CHECK((uintptr_t)p_SetDisplayConfig2 != (uintptr_t)p_FunctionalizeDisplayConfig);
    CHECK((uintptr_t)p_QueryDisplayConfig2 != (uintptr_t)p_FunctionalizeDisplayConfig);
    CHECK((uintptr_t)p_QueryDisplayConfig2 != (uintptr_t)p_QueryDisplayConfig);

    // 2. Capture live guest display state via public QueryDisplayConfig as independent oracle.
    UINT32 q_flags = G_QDC_ONLY_ACTIVE_PATHS | G_QDC_VIRTUAL_MODE_AWARE;
    UINT32 q_np = 0u, q_nm = 0u;
    CHECK(p_GetDisplayConfigBufferSizes(q_flags, &q_np, &q_nm) == 0);
    CHECK(q_np >= 1u && q_nm >= 2u);

    uint8_t *q_paths = (uint8_t *)VirtualAlloc(NULL, (size_t)q_np * PATH_PUBLIC_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *q_modes = (uint8_t *)VirtualAlloc(NULL, (size_t)q_nm * MODE_PUBLIC_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(q_paths != NULL && q_modes != NULL);
    CHECK(p_QueryDisplayConfig(q_flags, &q_np, q_paths, &q_nm, q_modes, NULL) == 0);
    CHECK(q_np >= 1u && q_nm >= 2u);

    // 3. Positive test: user32!#2619 QueryDisplayConfig2(QDC_ONLY_ACTIVE_PATHS, &count, paths, NULL, NULL).
    size_t q2_slots = (size_t)q_np + 1u;
    size_t q2_bytes = (size_t)q_np * PATH_INTERNAL_SIZE;
    uint8_t *q2_buf = (uint8_t *)VirtualAlloc(NULL, q2_slots * PATH_INTERNAL_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *q2_buf2 = (uint8_t *)VirtualAlloc(NULL, q2_slots * PATH_INTERNAL_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *db_buf = (uint8_t *)VirtualAlloc(NULL, q2_slots * PATH_INTERNAL_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *full_masked = (uint8_t *)VirtualAlloc(NULL, q2_bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *full_snapshot = (uint8_t *)VirtualAlloc(NULL, q2_bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *topo_paths = (uint8_t *)VirtualAlloc(NULL, q2_bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *bad_paths = (uint8_t *)VirtualAlloc(NULL, q2_slots * PATH_INTERNAL_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(q2_buf != NULL && q2_buf2 != NULL && db_buf != NULL);
    CHECK(full_masked != NULL && full_snapshot != NULL && topo_paths != NULL && bad_paths != NULL);
    memset(q2_buf, 0xA5, q2_slots * PATH_INTERNAL_SIZE);

    UINT32 q2_count = q_np;
    SetLastError(0x1357u);
    DWORD werr = p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &q2_count, q2_buf, NULL, NULL);
    CHECK(werr == ERROR_SUCCESS);
    CHECK(GetLastError() == 0x1357u);
    CHECK(q2_count == q_np);
    CHECK(all_bytes_eq(q2_buf + q2_bytes, PATH_INTERNAL_SIZE, 0xA5u));

    // Over-provisioned capacity shrinks *num_paths to live active count without touching trailing slot.
    memset(q2_buf2, 0x5A, q2_slots * PATH_INTERNAL_SIZE);
    UINT32 q2_over = q_np + 1u;
    SetLastError(0x2468u);
    werr = p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &q2_over, q2_buf2, NULL, NULL);
    CHECK(werr == ERROR_SUCCESS);
    CHECK(GetLastError() == 0x2468u);
    CHECK(q2_over == q_np);
    CHECK(memcmp(q2_buf2, q2_buf, q2_bytes) == 0);
    CHECK(all_bytes_eq(q2_buf2 + q2_bytes, PATH_INTERNAL_SIZE, 0x5Au));

    if (q_np > 1u) {
        UINT32 q2_small = q_np - 1u;
        CHECK(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &q2_small, q2_buf2, NULL, NULL) == ERROR_INSUFFICIENT_BUFFER);
    }

    // Cross-check every returned 0xD8 path against the public QueryDisplayConfig + GetDeviceInfo oracle.
    for (UINT32 i = 0u; i < q2_count; ++i) {
        const uint8_t *e = q2_buf + (size_t)i * PATH_INTERNAL_SIZE;
        uint64_t f = rd_u64(e, 0x00);
        uint64_t f2 = rd_u64(e, 0x08);
        uint64_t e_luid = rd_u64(e, 0x10);
        uint32_t e_src = rd_u32(e, 0x18);
        uint32_t e_tgt = rd_u32(e, 0x1C);

        CHECK((f & F_QUERY_CORE_REQUIRED) == F_QUERY_CORE_REQUIRED);
        CHECK((f & (F_SCALING | F_EFFECTIVE_SCALING)) != 0ULL);
        CHECK(f2 == 0ULL);

        // Locate matching public path by (adapterLuid, sourceId, targetId).
        const uint8_t *pi = NULL;
        for (UINT32 j = 0u; j < q_np; ++j) {
            const uint8_t *cand = q_paths + (size_t)j * PATH_PUBLIC_SIZE;
            if (rd_u64(cand, 0x00) == e_luid && rd_u32(cand, 0x08) == e_src && rd_u32(cand, 0x1C) == e_tgt) {
                pi = cand;
                break;
            }
        }
        CHECK(pi != NULL);

        uint32_t src_idx = rd_u32(pi, 0x0C) >> 16;
        uint32_t tgt_idx = rd_u32(pi, 0x20) >> 16;
        uint32_t desk_idx = rd_u32(pi, 0x20) & 0xFFFFu;
        CHECK(src_idx < q_nm && tgt_idx < q_nm);

        const uint8_t *sm = q_modes + (size_t)src_idx * MODE_PUBLIC_SIZE;
        const uint8_t *tm = q_modes + (size_t)tgt_idx * MODE_PUBLIC_SIZE;
        CHECK(rd_u32(sm, 0x00) == G_MODE_TYPE_SOURCE);
        CHECK(rd_u32(tm, 0x00) == G_MODE_TYPE_TARGET);

        uint32_t q_tech = rd_u32(pi, 0x24);
        uint32_t q_rot = rd_u32(pi, 0x28);
        uint32_t q_scale = rd_u32(pi, 0x2C);
        uint32_t src_w = rd_u32(sm, 0x10);
        uint32_t src_h = rd_u32(sm, 0x14);
        uint32_t src_fmt = rd_u32(sm, 0x18);
        int32_t pos_x = rd_i32(sm, 0x1C);
        int32_t pos_y = rd_i32(sm, 0x20);
        uint32_t exp_d3d_fmt = public_pixfmt_to_d3dddi(src_fmt);
        uint32_t exp_cx = (q_rot == 2u || q_rot == 4u) ? src_h : src_w;
        uint32_t exp_cy = (q_rot == 2u || q_rot == 4u) ? src_w : src_h;

        uint32_t base_tech = 0u, virt_disabled = 0u;
        CHECK(query_devinfo_u32(p_DisplayConfigGetDeviceInfo, G_DEVINFO_GET_BASE_TYPE, e_luid, e_tgt, &base_tech));
        CHECK(query_devinfo_u32(p_DisplayConfigGetDeviceInfo, G_DEVINFO_GET_VIRT_RES, e_luid, e_tgt, &virt_disabled));

        CHECK(memcmp(e + 0x20, tm + 0x10, 48u) == 0);
        CHECK(rd_u32(e, 0x50) == q_tech);
        CHECK(rd_u32(e, 0x54) == base_tech);
        CHECK(rd_u32(e, 0x58) == src_w);
        CHECK(rd_u32(e, 0x5C) == src_h);
        if (exp_d3d_fmt != 0u) {
            CHECK(rd_u32(e, 0x60) == exp_d3d_fmt);
        }
        CHECK(e[0x64] == 0u);
        if ((f & F_VIRTUALIZATION) != 0ULL) {
            CHECK(e[0x65] == (virt_disabled ? 0u : 1u));
        }
        CHECK(rd_u32(e, 0x68) == q_rot);
        if ((f & F_EFFECTIVE_SCALING) != 0ULL) {
            CHECK(rd_u32(e, 0x6C) == q_scale);
        }
        if ((f & F_SCALING) != 0ULL) {
            CHECK(rd_u32(e, 0x70) == q_scale);
        }
        CHECK(rd_i32(e, 0x74) == pos_x);
        CHECK(rd_i32(e, 0x78) == pos_y);
        CHECK(rd_u32(e, 0x7C) == exp_cx);
        CHECK(rd_u32(e, 0x80) == exp_cy);
        if ((f & F_DESKTOP_IMAGE_CLIP) != 0ULL && desk_idx < q_nm) {
            const uint8_t *dm = q_modes + (size_t)desk_idx * MODE_PUBLIC_SIZE;
            if (rd_u32(dm, 0x00) == G_MODE_TYPE_DESKTOP_IMAGE) {
                CHECK(memcmp(e + 0x8C, dm + 0x28, 16u) == 0);
            }
        }
        CHECK(rd_u32(e, 0xBC) == 0u);
        if ((f & F_VIRTUAL_REFRESH) != 0ULL) {
            CHECK(memcmp(e + 0xC4, pi + 0x30, 8u) == 0);
            CHECK(rd_u32(e, 0xD4) >= 1u);
        }
    }

    // 3b. Positive QDC_DATABASE_CURRENT query with topology ID and 28-byte state token
    //     (GdiEntry13, gdi32!#1016, gdi32!#1004, and 16 zeroed ActivityId GUID bytes).
    uint64_t luid0 = rd_u64(q2_buf, 0x10);
    uint32_t src0 = rd_u32(q2_buf, 0x18);
    uint32_t tgt0 = rd_u32(q2_buf, 0x1C);
    uint32_t src_w0 = rd_u32(q2_buf, 0x58);
    uint32_t src_h0 = rd_u32(q2_buf, 0x5C);
    uint32_t base_tech0 = 0u, virt0_disabled = 0u;
    CHECK(query_devinfo_u32(p_DisplayConfigGetDeviceInfo, G_DEVINFO_GET_BASE_TYPE, luid0, tgt0, &base_tech0));
    CHECK(query_devinfo_u32(p_DisplayConfigGetDeviceInfo, G_DEVINFO_GET_VIRT_RES, luid0, tgt0, &virt0_disabled));

    UINT32 c_settings = p_GdiEntry13();
    UINT32 c_monitor = p_DrvQueryMonitorUniqueness();
    UINT32 c_adapter = p_DrvQueryAdapterPopulationUniqueness();

    memset(db_buf, 0xA5, q2_slots * PATH_INTERNAL_SIZE);
    AlignedTokenBuf live_tok;
    memset(live_tok.raw, 0xEE, sizeof(live_tok.raw));
    UINT32 db_count = q_np + 1u;
    UINT32 db_topo = 0xDEADBEEFu;
    UINT32 db_flags = G_QDC_DATABASE_CURRENT | G_QDC_VIRTUAL_MODE_AWARE | G_QDC_VIRTUAL_REFRESH_AWARE;
    SetLastError(0x2718u);
    werr = p_QueryDisplayConfig2(db_flags, &db_count, db_buf, &db_topo, live_tok.raw);
    CHECK(werr == ERROR_SUCCESS);
    CHECK(GetLastError() == 0x2718u);
    CHECK(db_count == q2_count);
    CHECK(all_bytes_eq(db_buf + q2_bytes, PATH_INTERNAL_SIZE, 0xA5u));
    CHECK(all_bytes_eq(live_tok.raw + STATE_TOKEN_SIZE, 8u, 0xEEu));

    UINT32 expected_topo = (db_count > 1u)
        ? G_TOPOLOGY_EXTEND
        : (base_tech0 == 0x80000000u ? G_TOPOLOGY_INTERNAL : G_TOPOLOGY_EXTERNAL);
    CHECK(db_topo == expected_topo);
    CHECK(rd_u32(live_tok.raw, 0x00) == c_settings);
    CHECK(rd_u32(live_tok.raw, 0x04) == c_monitor);
    CHECK(rd_u32(live_tok.raw, 0x08) == c_adapter);
    CHECK(all_bytes_eq(live_tok.raw + 0x0Cu, 16u, 0u));
    CHECK(p_GdiEntry13() == c_settings);
    CHECK(p_DrvQueryMonitorUniqueness() == c_monitor);
    CHECK(p_DrvQueryAdapterPopulationUniqueness() == c_adapter);

    for (UINT32 i = 0u; i < db_count; ++i) {
        const uint8_t *de = db_buf + (size_t)i * PATH_INTERNAL_SIZE;
        const uint8_t *ae = q2_buf + (size_t)i * PATH_INTERNAL_SIZE;
        CHECK((rd_u64(de, 0x00) & F_QUERY_CORE_REQUIRED) == F_QUERY_CORE_REQUIRED);
        CHECK(rd_u64(de, 0x08) == 0ULL);
        CHECK(rd_u64(de, 0x10) == rd_u64(ae, 0x10));
        CHECK(rd_u32(de, 0x18) == rd_u32(ae, 0x18));
        CHECK(rd_u32(de, 0x1C) == rd_u32(ae, 0x1C));
        CHECK(rd_u32(de, 0x40) == 0u && rd_u32(de, 0x44) == 0u);
    }

    if (q_np > 1u) {
        AlignedTokenBuf short_tok;
        memset(short_tok.raw, 0xCC, sizeof(short_tok.raw));
        UINT32 db_small = q_np - 1u;
        UINT32 short_topo = 0x12345678u;
        CHECK(p_QueryDisplayConfig2(db_flags, &db_small, q2_buf2, &short_topo, short_tok.raw) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(db_small == q_np - 1u);
        CHECK(short_topo == G_TOPOLOGY_FORCE_UINT32);
        CHECK(rd_u32(short_tok.raw, 0x00) == c_settings);
        CHECK(rd_u32(short_tok.raw, 0x04) == c_monitor);
        CHECK(rd_u32(short_tok.raw, 0x08) == c_adapter);
        CHECK(all_bytes_eq(short_tok.raw + 0x0Cu, 16u, 0u));
        CHECK(all_bytes_eq(short_tok.raw + STATE_TOKEN_SIZE, 8u, 0xCCu));
    }

    // 4. Positive SetDisplayConfig2 validation: full masked #2619 paths (multi-display safe),
    //    single-path #2620 roundtrip when q2_count == 1, SDC_TOPOLOGY_SUPPLIED 0x800CF00000000000
    //    mask, live/sentinel/stale tokens, and unsupported SDC_APPLY / valid broker rejection.
    memcpy(full_masked, q2_buf, q2_bytes);
    for (UINT32 i = 0u; i < q2_count; ++i) {
        uint8_t *p = full_masked + (size_t)i * PATH_INTERNAL_SIZE;
        wr_u64(p, 0x00, rd_u64(p, 0x00) & F_ALLOWED_IN);
    }
    memcpy(full_snapshot, full_masked, q2_bytes);

    UINT32 sdc_validate_supplied = G_SDC_VALIDATE | G_SDC_USE_SUPPLIED;
    UINT32 sdc_validate_supplied_aware =
        sdc_validate_supplied | G_SDC_VIRTUAL_MODE_AWARE | G_SDC_VIRTUAL_REFRESH_AWARE;
    UINT32 sdc_relaxed = sdc_validate_supplied | G_SDC_ALLOW_CHANGES;

    // Unmasked #2619 output retains read-only status/effective-scaling bits -> rejected with 87.
    CHECK(p_SetDisplayConfig2(q2_count, q2_buf, sdc_validate_supplied, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

    // Full masked active path set validates cleanly with NULL and live state token.
    SetLastError(0x3579u);
    werr = p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied, NULL, NULL);
    CHECK(werr == ERROR_SUCCESS);
    CHECK(GetLastError() == 0x3579u);
    CHECK(memcmp(full_masked, full_snapshot, q2_bytes) == 0);
    CHECK(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied_aware, live_tok.raw, NULL) == ERROR_SUCCESS);

    // Condition single-path #2620 FunctionalizeDisplayConfig -> #2618 validation on q2_count == 1.
    if (q2_count == 1u) {
        AlignedPathBuf func_buf, compat_buf, compat_snapshot;
        init_minimal_path(func_buf.raw, luid0, src0, tgt0, 0x00000000u);
        UINT32 func_count = 1u, func_topo = 0u;
        CHECK(p_FunctionalizeDisplayConfig(0u, &func_count, func_buf.raw, NULL, NULL, &func_topo) == ERROR_SUCCESS);
        CHECK(func_count == 1u);

        // Retail DrvSetDisplayConfigValidateParams (win32kbase 0x1e0ba5) enforces ALLOWED_INPUT_FLAGS
        // (0x802CF19001830F8F), excluding output-only bit 42 (F_EFFECTIVE_SCALING) emitted by #2620.
        memcpy(compat_buf.raw, func_buf.raw, PATH_INTERNAL_SIZE);
        wr_u64(compat_buf.raw, 0x00, rd_u64(compat_buf.raw, 0x00) & F_ALLOWED_IN);
        memcpy(compat_snapshot.raw, compat_buf.raw, PATH_INTERNAL_SIZE);

        SetLastError(0x357Au);
        CHECK(p_SetDisplayConfig2(1u, compat_buf.raw, sdc_validate_supplied, live_tok.raw, NULL) == ERROR_SUCCESS);
        CHECK(GetLastError() == 0x357Au);
        CHECK(memcmp(compat_buf.raw, compat_snapshot.raw, PATH_INTERNAL_SIZE) == 0);
    }

    // 4b. SDC_VALIDATE | SDC_TOPOLOGY_SUPPLIED strict 0x800CF00000000000 flag mask & DB topology.
    memcpy(topo_paths, full_masked, q2_bytes);
    for (UINT32 i = 0u; i < q2_count; ++i) {
        uint8_t *p = topo_paths + (size_t)i * PATH_INTERNAL_SIZE;
        wr_u64(p, 0x00, rd_u64(p, 0x00) & F_ALLOWED_TOPO_SUPPLIED);
    }

    // Full supplied flags contain bits outside 0x800CF00000000000 -> rejected under SDC_TOPOLOGY_SUPPLIED.
    CHECK(p_SetDisplayConfig2(q2_count, full_masked, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(p_SetDisplayConfig2(q2_count, topo_paths, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED, live_tok.raw, NULL) == ERROR_SUCCESS);
    CHECK(p_SetDisplayConfig2(q2_count, topo_paths, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED | G_SDC_ALLOW_PATH_ORDER_CHANGES, live_tok.raw, NULL) == ERROR_SUCCESS);
    CHECK(p_SetDisplayConfig2(0u, NULL, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

    // Adding a single disallowed bit outside 0x800CF00000000000 or non-zero flags2 fails topology supplied.
    memcpy(bad_paths, topo_paths, q2_bytes);
    wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_POSITION);
    CHECK(p_SetDisplayConfig2(q2_count, bad_paths, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

    memcpy(bad_paths, topo_paths, q2_bytes);
    wr_u64(bad_paths, 0x08, F_POSITION);
    CHECK(p_SetDisplayConfig2(q2_count, bad_paths, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED | G_SDC_ALLOW_PATH_ORDER_CHANGES, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

    if (q2_count >= 2u) {
        // Reversed topology path order requires SDC_ALLOW_PATH_ORDER_CHANGES.
        memcpy(bad_paths, topo_paths, q2_bytes);
        memcpy(bad_paths, topo_paths + PATH_INTERNAL_SIZE, PATH_INTERNAL_SIZE);
        memcpy(bad_paths + PATH_INTERNAL_SIZE, topo_paths, PATH_INTERNAL_SIZE);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED | G_SDC_ALLOW_PATH_ORDER_CHANGES, live_tok.raw, NULL) == ERROR_SUCCESS);
    }

    // Database topology validation (SDC_VALIDATE | db_topo) succeeds with 0/NULL and rejects paths.
    CHECK(p_SetDisplayConfig2(0u, NULL, G_SDC_VALIDATE | db_topo, live_tok.raw, NULL) == ERROR_SUCCESS);
    CHECK(p_SetDisplayConfig2(q2_count, full_masked, G_SDC_VALIDATE | db_topo, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(p_SetDisplayConfig2(0u, NULL, G_SDC_VALIDATE | G_SDC_TOPOLOGY_CLONE, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);

    // 4c. Sentinel (0xFFFFFFFF x 3) and stale display state tokens (DrvNeedDisplayStateCheck 0x193280 /
    //     DrvIsDisplayStateCurrent 0x19d414 -> 0xC0262337).
    {
        AlignedTokenBuf sentinel_tok, partial_sentinel, zero_tok, stale_tok;
        memset(sentinel_tok.raw, 0, sizeof(sentinel_tok.raw));
        memset(sentinel_tok.raw, 0xFF, 12u);
        SetLastError(0x6161u);
        CHECK(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied, sentinel_tok.raw, NULL) == ERROR_SUCCESS);
        CHECK(GetLastError() == 0x6161u);
        CHECK(p_SetDisplayConfig2(q2_count, topo_paths, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED, sentinel_tok.raw, NULL) == ERROR_SUCCESS);

        // Only 2 of 3 sentinel dwords set -> still checked -> stale topology 0xC0262337.
        memset(partial_sentinel.raw, 0, sizeof(partial_sentinel.raw));
        memset(partial_sentinel.raw, 0xFF, 8u);
        CHECK(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied, partial_sentinel.raw, NULL) == G_ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY);

        // Zero token -> stale topology 0xC0262337 with LastError preserved.
        memset(zero_tok.raw, 0, sizeof(zero_tok.raw));
        SetLastError(0x7331u);
        CHECK(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied, zero_tok.raw, NULL) == G_ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY);
        CHECK(GetLastError() == 0x7331u);

        // Perturbing each of the 3 counter dwords individually (GdiEntry13, #1016, #1004) -> stale.
        for (size_t d = 0u; d < 3u; ++d) {
            memcpy(stale_tok.raw, live_tok.raw, STATE_TOKEN_SIZE);
            uint32_t cur = rd_u32(stale_tok.raw, d * 4u);
            wr_u32(stale_tok.raw, d * 4u, (cur == 0xFFFFFFFFu) ? 0xFFFFFFFEu : (cur ^ 1u));
            CHECK(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied, stale_tok.raw, NULL) == G_ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY);
        }
    }

    // 4d. Unsupported SDC_APPLY & valid broker rejection (ERROR_NOT_SUPPORTED = 50).
    CHECK(p_SetDisplayConfig2(q2_count, full_masked, G_SDC_APPLY | G_SDC_USE_SUPPLIED, live_tok.raw, NULL) == ERROR_NOT_SUPPORTED);
    CHECK(p_SetDisplayConfig2(q2_count, topo_paths, G_SDC_APPLY | G_SDC_TOPOLOGY_SUPPLIED, live_tok.raw, NULL) == ERROR_NOT_SUPPORTED);
    CHECK(p_SetDisplayConfig2(0u, NULL, G_SDC_APPLY | db_topo, live_tok.raw, NULL) == ERROR_NOT_SUPPORTED);
    CHECK(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied | G_SDC_USE_BROKER, live_tok.raw, (HANDLE)(uintptr_t)0x10u) == ERROR_NOT_SUPPORTED);
    CHECK(p_SetDisplayConfig2(0u, NULL, G_SDC_VALIDATE | G_SDC_TOPOLOGY_INTERNAL | G_SDC_USE_BROKER, live_tok.raw, (HANDLE)(uintptr_t)0x10u) == ERROR_NOT_SUPPORTED);
    CHECK(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied | G_SDC_USE_BROKER | 0x00004000u, live_tok.raw, (HANDLE)(uintptr_t)0x10u) == ERROR_INVALID_PARAMETER);

    // 5. Negative tests for user32!#2619 QueryDisplayConfig2: invalid flags, topology, null, alignment.
    {
        UINT32 cnt = 1u;
        UINT32 topo_canary = 0x55AA55AAu;
        AlignedPathBuf scratch;
        memset(scratch.raw, 0, PATH_INTERNAL_SIZE);

        // Invalid QDC flags (win32kbase 0x367b0..0x367d8: mask ~0x77 rejected, low 3 bits must be 1/2/4).
        const UINT32 bad_qdc_flags[] = {
            0u,
            G_QDC_ALL_PATHS | G_QDC_ONLY_ACTIVE_PATHS,
            G_QDC_ALL_PATHS | G_QDC_DATABASE_CURRENT,
            G_QDC_ONLY_ACTIVE_PATHS | G_QDC_DATABASE_CURRENT,
            G_QDC_ALL_PATHS | G_QDC_ONLY_ACTIVE_PATHS | G_QDC_DATABASE_CURRENT,
            G_QDC_ONLY_ACTIVE_PATHS | 0x00000008u,
            G_QDC_ONLY_ACTIVE_PATHS | 0x00000080u,
            G_QDC_ONLY_ACTIVE_PATHS | 0x80000000u,
        };
        for (size_t k = 0u; k < sizeof(bad_qdc_flags) / sizeof(bad_qdc_flags[0]); ++k) {
            cnt = 1u;
            SetLastError(0x4242u);
            CHECK(p_QueryDisplayConfig2(bad_qdc_flags[k], &cnt, scratch.raw, NULL, NULL) == ERROR_INVALID_PARAMETER);
            CHECK(GetLastError() == 0x4242u);
        }

        // Non-null topology_id with QDC_ONLY_ACTIVE_PATHS -> ERROR_INVALID_PARAMETER (0x3698c..0x369ac).
        cnt = q_np;
        CHECK(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &cnt, q2_buf2, &topo_canary, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(topo_canary == 0x55AA55AAu);

        // Null or misaligned topology_id with QDC_DATABASE_CURRENT -> probe 87 + 998.
        cnt = q_np;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_DATABASE_CURRENT, &cnt, q2_buf2, NULL, NULL));
        uint64_t mis_topo_mem[2] = {0u, 0u};
        cnt = q_np;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_DATABASE_CURRENT, &cnt, q2_buf2, (UINT32 *)(((uint8_t *)mis_topo_mem) + 1u), NULL));

        // Null pointers & zero count (0x36817..0x36866).
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, NULL, scratch.raw, NULL, NULL));
        UINT32 zero_cnt = 0u;
        CHECK(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &zero_cnt, scratch.raw, NULL, NULL) == ERROR_INVALID_PARAMETER);
        cnt = 1u;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &cnt, NULL, NULL, NULL));

        // 4-byte alignment checks on paths (+1, +2) and state_token (+1) (0x3683e..0x36866, 0x369d5..0x369f6).
        uint64_t mis_paths_mem[(PATH_INTERNAL_SIZE + 16u) / 8u];
        memset(mis_paths_mem, 0, sizeof(mis_paths_mem));
        cnt = 1u;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &cnt, ((uint8_t *)mis_paths_mem) + 1u, NULL, NULL));
        cnt = 1u;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &cnt, ((uint8_t *)mis_paths_mem) + 2u, NULL, NULL));

        uint64_t mis_tok_mem[(STATE_TOKEN_SIZE + 16u) / 8u];
        memset(mis_tok_mem, 0, sizeof(mis_tok_mem));
        cnt = q_np;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &cnt, q2_buf2, NULL, ((uint8_t *)mis_tok_mem) + 1u));
    }

    // 6. Negative tests for user32!#2618 SetDisplayConfig2: invalid flags, broker/0x10000,
    //    null, count bounds, alignment, per-path validation, pinned timing, wire space, clip,
    //    flags2, and duplicate clone rejection.
    {
        // Invalid SDC flags (win32kbase 0x188fd6, 0x1e0523..0x1e0a80).
        const UINT32 bad_sdc_flags[] = {
            0u,
            G_SDC_USE_SUPPLIED,
            G_SDC_VALIDATE,
            G_SDC_VALIDATE | G_SDC_APPLY | G_SDC_USE_SUPPLIED,
            G_SDC_VALIDATE | G_SDC_USE_SUPPLIED | G_SDC_TOPOLOGY_INTERNAL,
            G_SDC_VALIDATE | G_SDC_USE_SUPPLIED | G_SDC_NO_OPTIMIZATION,
            G_SDC_VALIDATE | G_SDC_USE_SUPPLIED | G_SDC_PATH_PERSIST_IF_REQ,
            G_SDC_VALIDATE | G_SDC_USE_SUPPLIED | G_SDC_ALLOW_PATH_ORDER_CHANGES,
            G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED | G_SDC_ALLOW_CHANGES,
            G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED | G_SDC_USE_SUPPLIED,
            G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED | G_SDC_TOPOLOGY_INTERNAL,
            G_SDC_VALIDATE | G_SDC_USE_SUPPLIED | 0x00004000u,
            G_SDC_VALIDATE | G_SDC_USE_SUPPLIED | 0x00040000u,
            G_SDC_VALIDATE | G_SDC_USE_SUPPLIED | G_SDC_USE_BROKER, // 0x10000 without broker_handle
        };
        for (size_t k = 0u; k < sizeof(bad_sdc_flags) / sizeof(bad_sdc_flags[0]); ++k) {
            SetLastError(0x5151u);
            CHECK(p_SetDisplayConfig2(q2_count, full_masked, bad_sdc_flags[k], NULL, NULL) == ERROR_INVALID_PARAMETER);
            CHECK(GetLastError() == 0x5151u);
        }

        // Non-null broker_handle without SDC_USE_BROKER (0x10000) -> ERROR_INVALID_PARAMETER (0x188fd6).
        CHECK(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied, NULL, (HANDLE)(uintptr_t)0x10u) == ERROR_INVALID_PARAMETER);

        // Count bounds & null pointers (0x1887d4..0x188861, 0x1e0a94).
        CHECK(p_SetDisplayConfig2(0u, NULL, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(p_SetDisplayConfig2(0u, full_masked, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(p_SetDisplayConfig2(MAX_PATH_COUNT + 1u, full_masked, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);
        CHECK_PROBE(p_SetDisplayConfig2(1u, NULL, sdc_validate_supplied, NULL, NULL));

        // 4-byte alignment checks on paths (+1, +2) -> 87 + 998;
        // misaligned state_token (+1, mis_tok) -> 0xC0262337 + 998 (win32kbase 0x188db6).
        uint64_t mis_paths_mem[(PATH_INTERNAL_SIZE + 16u) / 8u];
        uint8_t *mis_p1 = ((uint8_t *)mis_paths_mem) + 1u;
        uint8_t *mis_p2 = ((uint8_t *)mis_paths_mem) + 2u;
        memcpy(mis_p1, full_masked, PATH_INTERNAL_SIZE);
        CHECK_PROBE(p_SetDisplayConfig2(1u, mis_p1, sdc_validate_supplied, NULL, NULL));
        memcpy(mis_p2, full_masked, PATH_INTERNAL_SIZE);
        CHECK_PROBE(p_SetDisplayConfig2(1u, mis_p2, sdc_validate_supplied, NULL, NULL));

        uint64_t mis_tok_mem[(STATE_TOKEN_SIZE + 16u) / 8u];
        memset(mis_tok_mem, 0, sizeof(mis_tok_mem));
        CHECK_SET_TOKEN_PROBE(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied, ((uint8_t *)mis_tok_mem) + 1u, NULL));

        // Per-path validation (DrvSetDisplayConfigValidateParams 0x1e0ba5..0x1e148a).
        // Inactive paths (bit 63 cleared on all paths -> active_count == 0 -> ERROR_INVALID_PARAMETER).
        memcpy(bad_paths, full_masked, q2_bytes);
        for (UINT32 i = 0u; i < q2_count; ++i) {
            uint8_t *p = bad_paths + (size_t)i * PATH_INTERNAL_SIZE;
            wr_u64(p, 0x00, rd_u64(p, 0x00) & ~F_ACTIVE);
        }
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        // Missing required bit (F_CLONE_GROUP).
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) & ~F_CLONE_GROUP);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        // Disallowed flag bit (bit 62).
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | (1ULL << 62));
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        // flags2 checks: not a subset of flags; disallowed flags2 bits even when set in flags;
        // valid live flags2 subset accepted.
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) & ~F_WIRE_FORMAT);
        wr_u64(bad_paths, 0x08, F_WIRE_FORMAT);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_SCALING);
        wr_u64(bad_paths, 0x08, F_SCALING);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x08, F_ACTIVE);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x08, F_SOURCE_MODE | F_POSITION);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, live_tok.raw, NULL) == ERROR_SUCCESS);

        // Bad adapter LUID and unknown target ID.
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x10, luid0 ^ 0x55ULL);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u32(bad_paths, 0x1C, 999u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        // No active path at desktop origin (0, 0) when F_POSITION is set on every path.
        memcpy(bad_paths, full_masked, q2_bytes);
        for (UINT32 i = 0u; i < q2_count; ++i) {
            uint8_t *p = bad_paths + (size_t)i * PATH_INTERNAL_SIZE;
            wr_u64(p, 0x00, rd_u64(p, 0x00) | F_POSITION);
            if (rd_i32(p, 0x74) == 0 && rd_i32(p, 0x78) == 0) {
                wr_i32(p, 0x74, 32);
            }
        }
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        // Mutual exclusion: F_SOURCE_MODE | F_PIXEL_FORMAT_ONLY.
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_SOURCE_MODE | F_PIXEL_FORMAT_ONLY);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        // Invalid vSync (0/0), scanline ordering (4), virtual refresh divider (0), bad scaling.
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_TARGET_VSYNC);
        wr_u32(bad_paths, 0x30, 0u);
        wr_u32(bad_paths, 0x34, 0u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_TARGET_SCANLINE);
        wr_u32(bad_paths, 0x4C, 4u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_VIRTUAL_REFRESH);
        wr_u32(bad_paths, 0xD4, 0u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_SCALING);
        wr_u32(bad_paths, 0x70, 99u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        // Clip validation: F_DESKTOP_IMAGE_CLIP without F_SOURCE_MODE, inverted/negative/OOB clip,
        // and non-full sub-clip rejected even with F_SKIP_CLIP_VALIDATE.
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, (rd_u64(bad_paths, 0x00) & ~(F_SOURCE_MODE | F_SKIP_CLIP_VALIDATE)) | F_DESKTOP_IMAGE_CLIP);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

        if (virt0_disabled == 0u) {
            memcpy(bad_paths, full_masked, q2_bytes);
            wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_SOURCE_MODE | F_DESKTOP_IMAGE_CLIP);
            wr_i32(bad_paths, 0x8C, 16);
            wr_i32(bad_paths, 0x90, 0);
            wr_i32(bad_paths, 0x94, 8);
            wr_i32(bad_paths, 0x98, 16);
            CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

            memcpy(bad_paths, full_masked, q2_bytes);
            wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_SOURCE_MODE | F_DESKTOP_IMAGE_CLIP);
            wr_i32(bad_paths, 0x8C, -1);
            wr_i32(bad_paths, 0x90, 0);
            wr_i32(bad_paths, 0x94, 8);
            wr_i32(bad_paths, 0x98, 16);
            CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

            memcpy(bad_paths, full_masked, q2_bytes);
            wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_SOURCE_MODE | F_DESKTOP_IMAGE_CLIP);
            wr_i32(bad_paths, 0x8C, 0);
            wr_i32(bad_paths, 0x90, 0);
            wr_i32(bad_paths, 0x94, (int32_t)(src_w0 + 1u));
            wr_i32(bad_paths, 0x98, (int32_t)src_h0);
            CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, NULL, NULL) == ERROR_INVALID_PARAMETER);

            if (src_w0 > 1u) {
                const uint64_t skip_bits[2] = { 0ULL, F_SKIP_CLIP_VALIDATE };
                for (size_t s = 0u; s < 2u; ++s) {
                    memcpy(bad_paths, full_masked, q2_bytes);
                    wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_SOURCE_MODE | F_DESKTOP_IMAGE_CLIP | skip_bits[s]);
                    wr_i32(bad_paths, 0x8C, 1);
                    wr_i32(bad_paths, 0x90, 0);
                    wr_i32(bad_paths, 0x94, (int32_t)src_w0);
                    wr_i32(bad_paths, 0x98, (int32_t)src_h0);
                    CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);
                }
            }
        }

        // Wire format & wire color space checks (win32kbase 0x1590d8..0x1592ef).
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x00, rd_u64(bad_paths, 0x00) | F_WIRE_FORMAT);
        wr_u32(bad_paths, 0xB0, 0u);  // RGB
        wr_u32(bad_paths, 0xB4, 8u);  // 8 bpc
        wr_u32(bad_paths, 0xB8, 0u);  // RGB_FULL_G22_NONE_P709
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == ERROR_SUCCESS);

        wr_u32(bad_paths, 0xB8, 12u); // valid HDR enum, unsupported on 8bpc SDR -> 1610
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);

        wr_u32(bad_paths, 0xB8, 999u); // invalid wire color space enum -> 87
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

        wr_u32(bad_paths, 0xB8, 0u);
        wr_u32(bad_paths, 0xB4, 7u);  // invalid bpc -> 87
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

        wr_u32(bad_paths, 0xB4, 10u); // valid 10 bpc, unsupported -> 1610
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);

        wr_u32(bad_paths, 0xB4, 8u);
        wr_u32(bad_paths, 0xB0, 5u);  // invalid color encoding -> 87
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

        // Pinned timing checks: unpinned activeSize mismatch relaxes under SDC_ALLOW_CHANGES,
        // while pinning via flags2 forces rejection with ERROR_BAD_CONFIGURATION (1610).
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u32(bad_paths, 0x38, src_w0 + 16u);
        wr_u32(bad_paths, 0x40, src_w0 + 16u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == ERROR_SUCCESS);
        wr_u64(bad_paths, 0x08, F_TARGET_ACTIVE_TOTAL);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);

        // Pinned vSync, content size, virtual refresh divider, and extended signal timing.
        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x08, F_TARGET_VSYNC);
        wr_u32(bad_paths, 0x30, 999u);
        wr_u32(bad_paths, 0x34, 1u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x08, F_CONTENT_SIZE);
        wr_u32(bad_paths, 0x7C, src_w0 + 16u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x08, F_VIRTUAL_REFRESH);
        wr_u32(bad_paths, 0xD4, 2u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);

        memcpy(bad_paths, full_masked, q2_bytes);
        wr_u64(bad_paths, 0x08, F_TARGET_SIGNAL_EXT);
        wr_u32(bad_paths, 0x28, rd_u32(full_masked, 0x28) + 1u);
        wr_u32(bad_paths, 0x2C, 1u);
        CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_relaxed, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);

        // Duplicate clone rejection (win32kbase 0x1aa33d / 0x1e0f26 / duplicate clone group).
        // 1) Same (adapterLuid, sourceId) with conflicting clone_group_id -> ERROR_INVALID_PARAMETER.
        memcpy(bad_paths, full_masked, q2_bytes);
        memcpy(bad_paths + q2_bytes, full_masked, PATH_INTERNAL_SIZE);
        wr_u32(bad_paths + q2_bytes, 0x9C, rd_u32(full_masked, 0x9C) ^ 0x40000000u);
        CHECK(p_SetDisplayConfig2(q2_count + 1u, bad_paths, sdc_validate_supplied, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

        // 2) Same clone_group_id with mismatched virtualization flags -> ERROR_INVALID_PARAMETER.
        memcpy(bad_paths, full_masked, q2_bytes);
        memcpy(bad_paths + q2_bytes, full_masked, PATH_INTERNAL_SIZE);
        wr_u64(bad_paths + q2_bytes, 0x00, rd_u64(full_masked, 0x00) ^ F_VIRTUALIZATION);
        CHECK(p_SetDisplayConfig2(q2_count + 1u, bad_paths, sdc_validate_supplied, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

        // 3) Duplicate clone path (same clone_group_id and matching virtualization) -> ERROR_BAD_CONFIGURATION.
        memcpy(bad_paths, full_masked, q2_bytes);
        memcpy(bad_paths + q2_bytes, full_masked, PATH_INTERNAL_SIZE);
        CHECK(p_SetDisplayConfig2(q2_count + 1u, bad_paths, sdc_validate_supplied, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);

        // 4) Duplicate clone under SDC_TOPOLOGY_SUPPLIED.
        memcpy(bad_paths, topo_paths, q2_bytes);
        memcpy(bad_paths + q2_bytes, topo_paths, PATH_INTERNAL_SIZE);
        CHECK(p_SetDisplayConfig2(q2_count + 1u, bad_paths, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED, live_tok.raw, NULL) == G_ERROR_BAD_CONFIGURATION);
        wr_u32(bad_paths + q2_bytes, 0x9C, rd_u32(topo_paths, 0x9C) ^ 0x40000000u);
        CHECK(p_SetDisplayConfig2(q2_count + 1u, bad_paths, G_SDC_VALIDATE | G_SDC_TOPOLOGY_SUPPLIED, live_tok.raw, NULL) == ERROR_INVALID_PARAMETER);

        if (q2_count >= 2u) {
            // Distinct targets sharing clone_group_id 0 rejected (87 if virt differs, 1610 if same).
            memcpy(bad_paths, full_masked, q2_bytes);
            wr_u32(bad_paths + PATH_INTERNAL_SIZE, 0x9C, rd_u32(full_masked, 0x9C));
            uint64_t v0 = rd_u64(full_masked, 0x00) & F_VIRTUALIZATION;
            uint64_t v1 = rd_u64(full_masked + PATH_INTERNAL_SIZE, 0x00) & F_VIRTUALIZATION;
            int same_virt = (v0 == v1) && (v0 == 0ULL || full_masked[0x65] == full_masked[PATH_INTERNAL_SIZE + 0x65]);
            DWORD exp_dup = same_virt ? G_ERROR_BAD_CONFIGURATION : ERROR_INVALID_PARAMETER;
            CHECK(p_SetDisplayConfig2(q2_count, bad_paths, sdc_validate_supplied, live_tok.raw, NULL) == exp_dup);
        }
    }

    // 7. 16 KiB PAGE_NOACCESS / PAGE_READONLY guard boundary checks for both #2619 and #2618.
    {
        size_t ro_pages = (q2_bytes + 0x200u + PAGE_STRIDE - 1u) / PAGE_STRIDE;
        size_t rw_size = ro_pages * PAGE_STRIDE;
        uint8_t *region = (uint8_t *)VirtualAlloc(NULL, rw_size + PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(region != NULL);
        DWORD old_prot = 0u;
        CHECK(VirtualProtect(region + rw_size, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

        uint8_t *straddle_path = region + rw_size - (PATH_INTERNAL_SIZE - 4u);
        uint8_t *straddle_tok = region + rw_size - (STATE_TOKEN_SIZE - 4u);
        memcpy(straddle_path, full_masked, PATH_INTERNAL_SIZE - 4u);

        UINT32 cnt = 1u;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &cnt, straddle_path, NULL, NULL));
        cnt = q_np;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &cnt, q2_buf2, NULL, straddle_tok));

        CHECK_PROBE(p_SetDisplayConfig2(1u, straddle_path, sdc_validate_supplied, NULL, NULL));
        CHECK_SET_TOKEN_PROBE(p_SetDisplayConfig2(q2_count, full_masked, sdc_validate_supplied, straddle_tok, NULL));

        // PAGE_READONLY checks: #2619 requires write access to paths, num_paths, topology_id,
        // and state_token; #2618 accepts read-only paths and read-only state_token input.
        size_t off_cnt = (q2_bytes + 0x1Fu) & ~(size_t)0x1Fu;
        size_t off_topo = off_cnt + 0x20u;
        size_t off_tok = off_topo + 0x20u;
        memcpy(region, full_masked, q2_bytes);
        wr_u32(region, off_cnt, q_np);
        wr_u32(region, off_topo, 0u);
        memcpy(region + off_tok, live_tok.raw, STATE_TOKEN_SIZE);
        CHECK(VirtualProtect(region, rw_size, PAGE_READONLY, &old_prot) == TRUE);

        cnt = 1u;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &cnt, region, NULL, NULL));
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, (UINT32 *)(region + off_cnt), q2_buf2, NULL, NULL));
        cnt = q_np;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_ONLY_ACTIVE_PATHS, &cnt, q2_buf2, NULL, region + off_tok));
        cnt = q_np;
        CHECK_PROBE(p_QueryDisplayConfig2(G_QDC_DATABASE_CURRENT, &cnt, q2_buf2, (UINT32 *)(region + off_topo), NULL));

        CHECK(p_SetDisplayConfig2(q2_count, region, sdc_validate_supplied, NULL, NULL) == ERROR_SUCCESS);
        CHECK(p_SetDisplayConfig2(q2_count, region, sdc_validate_supplied, region + off_tok, NULL) == ERROR_SUCCESS);

        CHECK(VirtualFree(region, 0u, MEM_RELEASE) == TRUE);
    }

    // 8. Verify no guest display configuration mutation occurred.
    {
        UINT32 q2_np = q_np, q2_nm = q_nm;
        uint8_t *q_paths2 = (uint8_t *)VirtualAlloc(NULL, (size_t)q_np * PATH_PUBLIC_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        uint8_t *q_modes2 = (uint8_t *)VirtualAlloc(NULL, (size_t)q_nm * MODE_PUBLIC_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(q_paths2 != NULL && q_modes2 != NULL);
        CHECK(p_QueryDisplayConfig(q_flags, &q2_np, q_paths2, &q2_nm, q_modes2, NULL) == 0);
        CHECK(q2_np == q_np && q2_nm == q_nm);
        CHECK(memcmp(q_paths2, q_paths, (size_t)q_np * PATH_PUBLIC_SIZE) == 0);
        CHECK(memcmp(q_modes2, q_modes, (size_t)q_nm * MODE_PUBLIC_SIZE) == 0);
        CHECK(VirtualFree(q_paths2, 0u, MEM_RELEASE) == TRUE);
        CHECK(VirtualFree(q_modes2, 0u, MEM_RELEASE) == TRUE);
    }

    CHECK(VirtualFree(bad_paths, 0u, MEM_RELEASE) == TRUE);
    CHECK(VirtualFree(topo_paths, 0u, MEM_RELEASE) == TRUE);
    CHECK(VirtualFree(full_snapshot, 0u, MEM_RELEASE) == TRUE);
    CHECK(VirtualFree(full_masked, 0u, MEM_RELEASE) == TRUE);
    CHECK(VirtualFree(db_buf, 0u, MEM_RELEASE) == TRUE);
    CHECK(VirtualFree(q2_buf2, 0u, MEM_RELEASE) == TRUE);
    CHECK(VirtualFree(q2_buf, 0u, MEM_RELEASE) == TRUE);
    CHECK(VirtualFree(q_modes, 0u, MEM_RELEASE) == TRUE);
    CHECK(VirtualFree(q_paths, 0u, MEM_RELEASE) == TRUE);

    puts("PASS zero_ccd410");
    return 0;
}
