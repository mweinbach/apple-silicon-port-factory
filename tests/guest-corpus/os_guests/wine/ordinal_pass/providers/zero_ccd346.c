// Verified Win64 dynamic guest test for:
//   - win32u!NtUserFunctionalizeDisplayConfig (win32kbase 26100 RVA 0xccf0,
//     DrvFunctionalizeDisplayConfig 0xc964, ConvertDisplayConfigPathIntoExistingPathModalityAtIdx 0x15862c)
//   - user32!#2620 (FunctionalizeDisplayConfig, unnamed ordinal, user32 26100 RVA 0x65ad0)
//
// Exercises:
//   - Export visibility: win32u!NtUserFunctionalizeDisplayConfig present; user32!#2620
//     present only by ordinal (named "FunctionalizeDisplayConfig" and "#2620" absent)
//   - Positive functionalization of minimal required-only DISPLAYCONFIG_PATH_INFO_INTERNAL (0xD8)
//     verified field-for-field against live guest QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS |
//     QDC_VIRTUAL_MODE_AWARE) and DisplayConfigGetDeviceInfo
//   - Proven reverse-conversion output flags (dxgkrnl 0x2ae79c): 0x800CF40001830B87 with virtual
//     resolution enabled, 0x800CF40001030B87 when disabled via DisplayConfigSetDeviceInfo,
//     flags2 zeroed, optional bits 3/10/36 preserved, bits 39/40/53 folded/cleared
//   - Negative validation across pointers, alignment, count bounds, flags, broker/token scope limits,
//     required/allowed/flags2 masks, LUID/target/source, position, vSync, scanline, virtual refresh,
//     desktop image clip, rotation, scaling, wire format, and 16 KiB PAGE_NOACCESS / PAGE_READONLY
//     guard boundaries.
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
#define PATH_INTERNAL_SIZE          0xD8u
#define STATE_TOKEN_SIZE            0x1Cu
#define MAX_PATH_COUNT              0x400u

#define G_STATUS_SUCCESS            ((LONG)0x00000000L)
#define G_STATUS_MISALIGNED         ((LONG)0x80000002L)
#define G_STATUS_ACCESS_VIOLATION   ((LONG)0xC0000005L)
#define G_STATUS_INVALID_PARAMETER  ((LONG)0xC000000DL)
#define G_STATUS_NOT_SUPPORTED      ((LONG)0xC00000BBL)
#define G_STATUS_INVALID_PARAM_2    ((LONG)0xC00000F0L)
#define G_STATUS_INVALID_PARAM_4    ((LONG)0xC00000F2L)

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS               0u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED         50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER     87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS              998u
#endif

#define G_QDC_ONLY_ACTIVE_PATHS     0x00000002u
#define G_QDC_VIRTUAL_MODE_AWARE    0x00000010u

#define G_DEVINFO_GET_BASE_TYPE     6u
#define G_DEVINFO_GET_VIRT_RES      7u
#define G_DEVINFO_SET_VIRT_RES      8u

#define G_TOPOLOGY_INTERNAL         1u
#define G_TOPOLOGY_FORCE_UINT32     0xFFFFFFFFu

#define G_D3DDDIFMT_A8R8G8B8        21u
#define G_ROTATION_IDENTITY         1u
#define G_SCALING_IDENTITY          1u
#define G_SCALING_PREFERRED         128u
#define G_SCANLINE_PROGRESSIVE      1u

#define F_TARGET_ACTIVE_TOTAL       (1ULL << 0)
#define F_TARGET_VSYNC              (1ULL << 1)
#define F_TARGET_SCANLINE           (1ULL << 2)
#define F_WIRE_FORMAT               (1ULL << 3)
#define F_TARGET_SIGNAL_EXT         (1ULL << 7)
#define F_SOURCE_MODE               (1ULL << 8)
#define F_ROTATION                  (1ULL << 9)
#define F_SOURCE_META               (1ULL << 10)
#define F_POSITION                  (1ULL << 11)
#define F_SCALING                   (1ULL << 16)
#define F_CONTENT_SIZE              (1ULL << 17)
#define F_DESKTOP_IMAGE_CLIP        (1ULL << 23)
#define F_VIRTUAL_REFRESH           (1ULL << 24)
#define F_SKIP_CLIP_VALIDATE        (1ULL << 36)
#define F_PIXEL_FORMAT_ONLY         (1ULL << 39)
#define F_STEREO_ONLY               (1ULL << 40)
#define F_EFFECTIVE_SCALING         (1ULL << 42)
#define F_ADAPTER_LUID              (1ULL << 44)
#define F_SOURCE_ID                 (1ULL << 45)
#define F_TARGET_ID                 (1ULL << 46)
#define F_OUTPUT_TECH               (1ULL << 47)
#define F_CLONE_GROUP               (1ULL << 50)
#define F_VIRTUALIZATION            (1ULL << 51)
#define F_CONTENT_OVERRIDE          (1ULL << 53)
#define F_ACTIVE                    (1ULL << 63)

#define F_REQUIRED                  0x8004700000000000ULL
#define F_BASE_OUT                  0x800CF40001030B87ULL
#define F_BASE_OUT_VIRT             0x800CF40001830B87ULL

typedef LONG (WINAPI *PFN_NtUserFunctionalizeDisplayConfig)(
    UINT32 flags,
    UINT32 *num_paths,
    void *paths,
    const void *state_token,
    HANDLE broker_handle,
    UINT32 *out_topology_id
);

typedef DWORD (WINAPI *PFN_User32FunctionalizeDisplayConfig)(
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
typedef LONG (WINAPI *PFN_DisplayConfigSetDeviceInfo)(const void *pkt);

typedef struct {
    uint64_t align_anchor;
    uint8_t  raw[PATH_INTERNAL_SIZE];
} AlignedPathBuf;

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

static int set_virt_res_disabled(
    PFN_DisplayConfigSetDeviceInfo p_set,
    uint64_t luid,
    uint32_t id,
    uint32_t disabled
) {
    uint8_t pkt[24];
    memset(pkt, 0, sizeof(pkt));
    wr_u32(pkt, 0, G_DEVINFO_SET_VIRT_RES);
    wr_u32(pkt, 4, 24u);
    wr_u64(pkt, 8, luid);
    wr_u32(pkt, 16, id);
    wr_u32(pkt, 20, disabled);
    return p_set(pkt) == 0;
}

int main(void) {
    HMODULE h_win32u = LoadLibraryA("win32u.dll");
    HMODULE h_user32 = LoadLibraryA("user32.dll");
    CHECK(h_win32u != NULL);
    CHECK(h_user32 != NULL);

    // 1. Export resolution & ordinal-only check for user32!#2620.
    BIND(h_win32u, NtUserFunctionalizeDisplayConfig, PFN_NtUserFunctionalizeDisplayConfig);
    BIND_ORD(h_user32, 2620, p_User32Functionalize, PFN_User32FunctionalizeDisplayConfig);
    CHECK(GetProcAddress(h_user32, "FunctionalizeDisplayConfig") == NULL);
    CHECK(GetProcAddress(h_user32, "#2620") == NULL);

    BIND(h_user32, GetDisplayConfigBufferSizes, PFN_GetDisplayConfigBufferSizes);
    BIND(h_user32, QueryDisplayConfig, PFN_QueryDisplayConfig);
    BIND(h_user32, DisplayConfigGetDeviceInfo, PFN_DisplayConfigGetDeviceInfo);
    BIND(h_user32, DisplayConfigSetDeviceInfo, PFN_DisplayConfigSetDeviceInfo);

    // 2. Capture live guest display state from QueryDisplayConfig.
    UINT32 q_flags = G_QDC_ONLY_ACTIVE_PATHS | G_QDC_VIRTUAL_MODE_AWARE;
    UINT32 q_np = 0u, q_nm = 0u;
    CHECK(p_GetDisplayConfigBufferSizes(q_flags, &q_np, &q_nm) == 0);
    CHECK(q_np >= 1u && q_nm >= 3u);

    uint8_t *q_paths = (uint8_t *)VirtualAlloc(NULL, (size_t)q_np * 72u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *q_modes = (uint8_t *)VirtualAlloc(NULL, (size_t)q_nm * 64u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(q_paths != NULL && q_modes != NULL);
    CHECK(p_QueryDisplayConfig(q_flags, &q_np, q_paths, &q_nm, q_modes, NULL) == 0);

    uint64_t luid = rd_u64(q_paths, 0x00);
    uint32_t src_id = rd_u32(q_paths, 0x08);
    uint32_t tgt_id = rd_u32(q_paths, 0x1C);
    uint32_t q_tech = rd_u32(q_paths, 0x24);
    uint32_t q_w = rd_u32(q_modes, 0x10);
    uint32_t q_h = rd_u32(q_modes, 0x14);
    CHECK(q_w > 0u && q_h > 0u);

    uint32_t base_tech = 0u, orig_virt_disabled = 0u;
    CHECK(query_devinfo_u32(p_DisplayConfigGetDeviceInfo, G_DEVINFO_GET_BASE_TYPE, luid, tgt_id, &base_tech));
    CHECK(query_devinfo_u32(p_DisplayConfigGetDeviceInfo, G_DEVINFO_GET_VIRT_RES, luid, tgt_id, &orig_virt_disabled));
    if (orig_virt_disabled != 0u) {
        CHECK(set_virt_res_disabled(p_DisplayConfigSetDeviceInfo, luid, tgt_id, 0u));
    }

    // 3. Positive test: minimal required-only input fills all missing fields via win32u!NtUserFunctionalizeDisplayConfig.
    AlignedPathBuf abuf;
    uint8_t *entry = abuf.raw;
    uint32_t clone_grp = 0xFE510000u;
    init_minimal_path(entry, luid, src_id, tgt_id, clone_grp);
    entry[0x66] = 0xaa;
    entry[0xb0] = 0xbb;
    entry[0xcc] = 0xcc;
    UINT32 count = 1u;
    UINT32 topo = 0xDEADBEEFu;

    SetLastError(0x1357u);
    LONG st = p_NtUserFunctionalizeDisplayConfig(0u, &count, entry, NULL, NULL, &topo);
    CHECK(st == G_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x1357u);
    CHECK(count == 1u);
    CHECK(topo == (base_tech == 0x80000000u ? G_TOPOLOGY_INTERNAL : 8u));
    CHECK(entry[0x66] == 0xaa && entry[0xb0] == 0xbb && entry[0xcc] == 0xcc);

    CHECK(rd_u64(entry, 0x00) == F_BASE_OUT_VIRT);
    CHECK(rd_u64(entry, 0x08) == 0ULL);
    CHECK(rd_u64(entry, 0x10) == luid);
    CHECK(rd_u32(entry, 0x18) == src_id);
    CHECK(rd_u32(entry, 0x1C) == tgt_id);
    CHECK(memcmp(entry + 0x20, q_modes + 64u + 0x10, 48u) == 0);
    CHECK(rd_u32(entry, 0x50) == q_tech);
    CHECK(rd_u32(entry, 0x54) == base_tech);
    CHECK(rd_u32(entry, 0x58) == q_w);
    CHECK(rd_u32(entry, 0x5C) == q_h);
    CHECK(rd_u32(entry, 0x60) == G_D3DDDIFMT_A8R8G8B8);
    CHECK(entry[0x64] == 0u);
    CHECK(entry[0x65] == 1u);
    CHECK(rd_u32(entry, 0x68) == G_ROTATION_IDENTITY);
    CHECK(rd_u32(entry, 0x6C) == G_SCALING_IDENTITY);
    CHECK(rd_u32(entry, 0x70) == G_SCALING_IDENTITY);
    CHECK(rd_i32(entry, 0x74) == 0);
    CHECK(rd_i32(entry, 0x78) == 0);
    CHECK(rd_u32(entry, 0x7C) == q_w);
    CHECK(rd_u32(entry, 0x80) == q_h);
    CHECK(memcmp(entry + 0x8C, q_modes + 128u + 0x28, 16u) == 0);
    CHECK(rd_u32(entry, 0x9C) == clone_grp);
    CHECK(rd_u32(entry, 0xBC) == 0u);
    CHECK(memcmp(entry + 0xC4, q_paths + 0x30, 8u) == 0);
    CHECK(rd_u32(entry, 0xD4) == 1u);

    // 4. Positive test via user32!#2620 matches win32u output byte-for-byte.
    AlignedPathBuf abuf2;
    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, clone_grp);
    abuf2.raw[0x66] = 0xaa;
    abuf2.raw[0xb0] = 0xbb;
    abuf2.raw[0xcc] = 0xcc;
    UINT32 count2 = 1u, topo2 = 0u;
    SetLastError(0x2468u);
    DWORD werr = p_User32Functionalize(0u, &count2, abuf2.raw, NULL, NULL, &topo2);
    CHECK(werr == ERROR_SUCCESS);
    CHECK(GetLastError() == 0x2468u);
    CHECK(count2 == 1u && topo2 == topo);
    CHECK(memcmp(abuf2.raw, entry, PATH_INTERNAL_SIZE) == 0);

    // 5. Optional flags preserved/folded/cleared: wire format, SOURCE_META, CONTENT_OVERRIDE,
    //    custom clip, PREFERRED scaling, flags2 cleared, and bits 39/40 folded into bit 8.
    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0x22u);
    wr_u64(abuf2.raw, 0x00,
        F_REQUIRED | F_SOURCE_MODE | F_DESKTOP_IMAGE_CLIP | F_WIRE_FORMAT |
        F_SOURCE_META | F_SCALING | F_CONTENT_OVERRIDE | F_VIRTUALIZATION);
    wr_u64(abuf2.raw, 0x08, F_SOURCE_MODE | F_WIRE_FORMAT);
    wr_u32(abuf2.raw, 0x58, q_w);
    wr_u32(abuf2.raw, 0x5C, q_h);
    wr_u32(abuf2.raw, 0x60, G_D3DDDIFMT_A8R8G8B8);
    abuf2.raw[0x65] = 1u;
    wr_u32(abuf2.raw, 0x70, G_SCALING_PREFERRED);
    int32_t half_w = (int32_t)(q_w > 1u ? q_w / 2u : 1u);
    int32_t half_h = (int32_t)(q_h > 1u ? q_h / 2u : 1u);
    wr_i32(abuf2.raw, 0x8C, 0);
    wr_i32(abuf2.raw, 0x90, 0);
    wr_i32(abuf2.raw, 0x94, half_w);
    wr_i32(abuf2.raw, 0x98, half_h);
    wr_u32(abuf2.raw, 0xB0, 0u);
    wr_u32(abuf2.raw, 0xB4, 8u);
    wr_u32(abuf2.raw, 0xB8, 4u);
    count2 = 1u;
    topo2 = 0u;
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_SUCCESS);
    CHECK(rd_u64(abuf2.raw, 0x00) == (F_BASE_OUT_VIRT | F_WIRE_FORMAT | F_SOURCE_META));
    CHECK(rd_u64(abuf2.raw, 0x08) == 0ULL);
    CHECK(rd_i32(abuf2.raw, 0x94) == half_w && rd_i32(abuf2.raw, 0x98) == half_h);
    CHECK(rd_u32(abuf2.raw, 0xB0) == 0u && rd_u32(abuf2.raw, 0xB4) == 8u && rd_u32(abuf2.raw, 0xB8) == 4u);
    CHECK(rd_u32(abuf2.raw, 0x6C) == G_SCALING_IDENTITY && rd_u32(abuf2.raw, 0x70) == G_SCALING_IDENTITY);

    // Bits 39/40 fold into bit 8 and are cleared on output.
    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0x23u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_PIXEL_FORMAT_ONLY | F_STEREO_ONLY);
    wr_u32(abuf2.raw, 0x60, G_D3DDDIFMT_A8R8G8B8);
    abuf2.raw[0x64] = 0u;
    count2 = 1u;
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_SUCCESS);
    CHECK(rd_u64(abuf2.raw, 0x00) == F_BASE_OUT_VIRT);

    // 6. Live virtual-resolution toggle via DisplayConfigSetDeviceInfo(SET_SUPPORT_VIRTUAL_RESOLUTION).
    CHECK(set_virt_res_disabled(p_DisplayConfigSetDeviceInfo, luid, tgt_id, 1u));
    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0x33u);
    count2 = 1u;
    topo2 = 0u;
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_SUCCESS);
    CHECK(rd_u64(abuf2.raw, 0x00) == F_BASE_OUT);
    CHECK(abuf2.raw[0x65] == 0u);
    CHECK(rd_i32(abuf2.raw, 0x8C) == 0 && rd_i32(abuf2.raw, 0x94) == 0);

    // Explicit clip while virtual resolution disabled fails with STATUS_INVALID_PARAMETER_2.
    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0x33u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_SOURCE_MODE | F_DESKTOP_IMAGE_CLIP);
    wr_u32(abuf2.raw, 0x58, q_w);
    wr_u32(abuf2.raw, 0x5C, q_h);
    wr_u32(abuf2.raw, 0x60, G_D3DDDIFMT_A8R8G8B8);
    wr_i32(abuf2.raw, 0x94, (int32_t)q_w);
    wr_i32(abuf2.raw, 0x98, (int32_t)q_h);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAM_2);
    CHECK(p_User32Functionalize(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == ERROR_INVALID_PARAMETER);

    // Restore virtual resolution enabled.
    CHECK(set_virt_res_disabled(p_DisplayConfigSetDeviceInfo, luid, tgt_id, 0u));

    // 7. Negative tests: pointers, counts, alignment, scope limits, flags, masks, field validation.
    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    count2 = 1u;
    topo2 = 0x55AA55AAu;

    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, NULL, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_ACCESS_VIOLATION);
    CHECK(p_User32Functionalize(0u, NULL, abuf2.raw, NULL, NULL, &topo2) == ERROR_NOACCESS);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, NULL, NULL, NULL, &topo2) == G_STATUS_ACCESS_VIOLATION);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, NULL) == G_STATUS_INVALID_PARAMETER);
    CHECK(p_User32Functionalize(0u, &count2, abuf2.raw, NULL, NULL, NULL) == ERROR_INVALID_PARAMETER);

    UINT32 zero_cnt = 0u, over_cnt = MAX_PATH_COUNT + 1u;
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &zero_cnt, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &over_cnt, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);
    CHECK(topo2 == 0x55AA55AAu);

    // Misaligned paths (+1), out_topology_id (+1), and state_token (+1).
    uint64_t mis_paths_mem[(PATH_INTERNAL_SIZE + 16u) / 8u];
    uint8_t *mis_paths = ((uint8_t *)mis_paths_mem) + 1u;
    memcpy(mis_paths, abuf2.raw, PATH_INTERNAL_SIZE);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, mis_paths, NULL, NULL, &topo2) == G_STATUS_MISALIGNED);
    CHECK(p_User32Functionalize(0u, &count2, mis_paths, NULL, NULL, &topo2) == ERROR_NOACCESS);

    uint64_t mis_topo_mem[2] = {0, 0};
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, (UINT32 *)(((uint8_t *)mis_topo_mem) + 1u)) == G_STATUS_MISALIGNED);

    uint64_t mis_tok_mem[(STATE_TOKEN_SIZE + 16u) / 8u];
    memset(mis_tok_mem, 0, sizeof(mis_tok_mem));
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, ((uint8_t *)mis_tok_mem) + 1u, NULL, &topo2) == G_STATUS_MISALIGNED);

    // Non-null aligned token, non-null broker, valid non-zero flags, invalid flags, count > 1.
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, mis_tok_mem, NULL, &topo2) == G_STATUS_NOT_SUPPORTED);
    CHECK(p_User32Functionalize(0u, &count2, abuf2.raw, mis_tok_mem, NULL, &topo2) == ERROR_NOT_SUPPORTED);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, (HANDLE)(uintptr_t)0x10u, &topo2) == G_STATUS_NOT_SUPPORTED);
    CHECK(topo2 == G_TOPOLOGY_FORCE_UINT32);
    CHECK(p_NtUserFunctionalizeDisplayConfig(1u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_NOT_SUPPORTED);
    CHECK(p_NtUserFunctionalizeDisplayConfig(4u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_NOT_SUPPORTED);
    CHECK(p_NtUserFunctionalizeDisplayConfig(2u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);
    CHECK(p_NtUserFunctionalizeDisplayConfig(8u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    uint64_t two_paths_mem[(PATH_INTERNAL_SIZE * 2u) / 8u];
    uint8_t *two_paths = (uint8_t *)two_paths_mem;
    memcpy(two_paths, abuf2.raw, PATH_INTERNAL_SIZE);
    memcpy(two_paths + PATH_INTERNAL_SIZE, abuf2.raw, PATH_INTERNAL_SIZE);
    UINT32 cnt2 = 2u;
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &cnt2, two_paths, NULL, NULL, &topo2) == G_STATUS_NOT_SUPPORTED);

    // Inactive path, missing required bit, disallowed mask bit, bad flags2.
    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED & ~F_ACTIVE);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED & ~F_CLONE_GROUP);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | (1ULL << 62));
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x08, F_SOURCE_MODE);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    // Bad LUID, target, source, virtualization byte, position, bit-8/39 conflict, vSync, scanline, clip, wire.
    init_minimal_path(abuf2.raw, luid ^ 0x55ULL, src_id, tgt_id, 0u);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    init_minimal_path(abuf2.raw, luid, src_id, 999u, 0u);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAM_2);

    init_minimal_path(abuf2.raw, luid, src_id + 1u, tgt_id, 0u);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_VIRTUALIZATION);
    abuf2.raw[0x65] = 0u;
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_POSITION);
    wr_i32(abuf2.raw, 0x74, 32);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_SOURCE_MODE | F_PIXEL_FORMAT_ONLY);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAM_4);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_TARGET_VSYNC);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAM_4);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_TARGET_SCANLINE);
    wr_u32(abuf2.raw, 0x4C, 4u);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAM_4);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_TARGET_SCANLINE);
    wr_u32(abuf2.raw, 0x4C, 2u);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_NOT_SUPPORTED);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_VIRTUAL_REFRESH);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAM_4);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_DESKTOP_IMAGE_CLIP);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAM_2);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_SOURCE_MODE | F_DESKTOP_IMAGE_CLIP);
    wr_u32(abuf2.raw, 0x58, q_w);
    wr_u32(abuf2.raw, 0x5C, q_h);
    wr_u32(abuf2.raw, 0x60, G_D3DDDIFMT_A8R8G8B8);
    wr_i32(abuf2.raw, 0x8C, 16);
    wr_i32(abuf2.raw, 0x94, 8);
    wr_i32(abuf2.raw, 0x98, 16);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAM_4);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_SCALING);
    wr_u32(abuf2.raw, 0x70, 99u);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_SCALING);
    wr_u32(abuf2.raw, 0x70, 2u);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_NOT_SUPPORTED);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_ROTATION);
    wr_u32(abuf2.raw, 0x68, 2u);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_NOT_SUPPORTED);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_WIRE_FORMAT);
    wr_u32(abuf2.raw, 0xB4, 7u);
    CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == G_STATUS_INVALID_PARAMETER);

    init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
    wr_u64(abuf2.raw, 0x00, F_REQUIRED | F_WIRE_FORMAT);
    wr_u32(abuf2.raw, 0xB0, 0u);
    wr_u32(abuf2.raw, 0xB4, 10u);
    CHECK(p_User32Functionalize(0u, &count2, abuf2.raw, NULL, NULL, &topo2) == ERROR_NOT_SUPPORTED);

    // 8. 16 KiB PAGE_NOACCESS / PAGE_READONLY guard boundary checks.
    {
        uint8_t *region = (uint8_t *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(region != NULL);
        DWORD old_prot = 0u;
        CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

        // paths straddling into PAGE_NOACCESS (4-byte aligned, last 4 bytes in guard page).
        uint8_t *straddle_path = region + PAGE_STRIDE - (PATH_INTERNAL_SIZE - 4u);
        init_minimal_path(abuf2.raw, luid, src_id, tgt_id, 0u);
        memcpy(straddle_path, abuf2.raw, PATH_INTERNAL_SIZE - 4u);
        CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, straddle_path, NULL, NULL, &topo2) == G_STATUS_ACCESS_VIOLATION);

        // state_token straddling into PAGE_NOACCESS.
        uint8_t *straddle_tok = region + PAGE_STRIDE - (STATE_TOKEN_SIZE - 4u);
        CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, straddle_tok, NULL, &topo2) == G_STATUS_ACCESS_VIOLATION);

        // PAGE_READONLY paths, num_paths, and out_topology_id fail with STATUS_ACCESS_VIOLATION.
        memcpy(region, abuf2.raw, PATH_INTERNAL_SIZE);
        wr_u32(region, 0x100u, 1u);
        wr_u32(region, 0x104u, 0u);
        CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);
        CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, region, NULL, NULL, &topo2) == G_STATUS_ACCESS_VIOLATION);
        CHECK(p_NtUserFunctionalizeDisplayConfig(0u, (UINT32 *)(region + 0x100u), abuf2.raw, NULL, NULL, &topo2) == G_STATUS_ACCESS_VIOLATION);
        CHECK(p_NtUserFunctionalizeDisplayConfig(0u, &count2, abuf2.raw, NULL, NULL, (UINT32 *)(region + 0x104u)) == G_STATUS_ACCESS_VIOLATION);

        CHECK(VirtualFree(region, 0u, MEM_RELEASE) == TRUE);
    }

    // 9. Verify no guest display mutation occurred.
    {
        UINT32 q2_np = q_np, q2_nm = q_nm;
        uint8_t *q2_paths = (uint8_t *)VirtualAlloc(NULL, (size_t)q_np * 72u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        uint8_t *q2_modes = (uint8_t *)VirtualAlloc(NULL, (size_t)q_nm * 64u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(q2_paths != NULL && q2_modes != NULL);
        CHECK(p_QueryDisplayConfig(q_flags, &q2_np, q2_paths, &q2_nm, q2_modes, NULL) == 0);
        CHECK(q2_np == q_np && q2_nm == q_nm);
        CHECK(memcmp(q2_paths, q_paths, (size_t)q_np * 72u) == 0);
        CHECK(memcmp(q2_modes, q_modes, (size_t)q_nm * 64u) == 0);
        CHECK(VirtualFree(q2_paths, 0u, MEM_RELEASE) == TRUE);
        CHECK(VirtualFree(q2_modes, 0u, MEM_RELEASE) == TRUE);
    }

    if (orig_virt_disabled != 0u) {
        CHECK(set_virt_res_disabled(p_DisplayConfigSetDeviceInfo, luid, tgt_id, orig_virt_disabled));
    }
    CHECK(VirtualFree(q_paths, 0u, MEM_RELEASE) == TRUE);
    CHECK(VirtualFree(q_modes, 0u, MEM_RELEASE) == TRUE);

    puts("PASS zero_ccd346");
    return 0;
}
