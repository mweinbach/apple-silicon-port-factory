// Dynamic Win64 guest test for win32u WDDM 2.3 monitor color space transform:
//   - NtGdiDdDDISetMonitorColorSpaceTransform (D3DKMT_SET_COLORSPACE_TRANSFORM)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtConstFn)(const void *);
typedef LONG (WINAPI *KmtMutFn)(void *);
typedef HDC  (WINAPI *CreateDCWFn)(LPCWSTR, LPCWSTR, LPCWSTR, const void *);
typedef BOOL (WINAPI *DeleteDCFn)(HDC);
typedef BOOL (WINAPI *GetDeviceGammaRampFn)(HDC, LPVOID);
typedef BOOL (WINAPI *SetPrivateGammaFn)(HDC, const WORD *, BOOL);
typedef BOOL (WINAPI *GetAppliedGammaFn)(HDC, WORD *);
typedef LONG (WINAPI *GetDisplayConfigBufferSizesFn)(UINT32, UINT32 *, UINT32 *);
typedef LONG (WINAPI *QueryDisplayConfigFn)(UINT32, UINT32 *, void *, UINT32 *, void *, void *);

#define INVALID_PARAM   ((LONG)0xc000000d)
#define ACCESS_DENIED   ((LONG)0xc0000022)
#define NOT_SUPPORTED   ((LONG)0xc00000bb)
#define INVALID_TARGET  ((LONG)0xc01e0333)
#define ARM64_PAGE      0x4000u

#define GAMMARAMP_DEFAULT       1u
#define GAMMARAMP_RGB256X3X16   2u
#define GAMMARAMP_DXGI_1        3u
#define GAMMARAMP_MATRIX_3X4    4u
#define GAMMARAMP_MATRIX_V2     5u
#define LUT_LEN                 4096u

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress((mod), #sym); CHECK((var) != NULL)

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} AdapterInfo;

typedef struct {
    UINT count;
    AdapterInfo *items;
} EnumAdapters2Desc;

typedef struct {
    union {
        UINT adapter;
        void *pointer;
    };
    UINT flags;
    UINT device;
    void *commands;
    UINT size;
    void *allocations;
    UINT count;
    void *patches;
    UINT entries;
} CreateDeviceDesc;

typedef struct {
    UINT hDevice;
    UINT *pType;
    UINT *pVidPnSourceId;
    UINT VidPnSourceCount;
} SetVidPnOwnerDesc;

typedef struct {
    UINT hDevice;
    UINT VidPnSourceId;
    UINT Type;
    const WORD *pGammaRampRgb256x3x16;
    UINT Size;
} SetGammaRampDesc;

typedef struct {
    float Red;
    float Green;
    float Blue;
} DxgiRgbF;

typedef struct {
    float ColorMatrix3x4[3][4];
    float ScalarMultiplier;
    DxgiRgbF LookupTable1D[LUT_LEN];
} Transform3x4;

typedef struct {
    LUID AdapterLuid;
    UINT VidPnTargetId;
    UINT Type;
    UINT Size;
    union {
        const Transform3x4 *pColorSpaceTransform;
    };
} SetColorSpaceTransformDesc;

_Static_assert(sizeof(DxgiRgbF) == 12, "D3DDDI_DXGI_RGB size");
_Static_assert(sizeof(Transform3x4) == 0xc034, "D3DKMDT_3x4_COLORSPACE_TRANSFORM size");
_Static_assert(offsetof(Transform3x4, ColorMatrix3x4) == 0, "ColorMatrix3x4 offset");
_Static_assert(offsetof(Transform3x4, ScalarMultiplier) == 48, "ScalarMultiplier offset");
_Static_assert(offsetof(Transform3x4, LookupTable1D) == 52, "LookupTable1D offset");
_Static_assert(sizeof(SetColorSpaceTransformDesc) == 32, "D3DKMT_SET_COLORSPACE_TRANSFORM size");
_Static_assert(offsetof(SetColorSpaceTransformDesc, AdapterLuid) == 0, "AdapterLuid offset");
_Static_assert(offsetof(SetColorSpaceTransformDesc, VidPnTargetId) == 8, "VidPnTargetId offset");
_Static_assert(offsetof(SetColorSpaceTransformDesc, Type) == 12, "Type offset");
_Static_assert(offsetof(SetColorSpaceTransformDesc, Size) == 16, "Size offset");
_Static_assert(offsetof(SetColorSpaceTransformDesc, pColorSpaceTransform) == 24, "pColorSpaceTransform offset");

static float f32_from_bits(uint32_t bits) {
    float v = 0.0f;
    memcpy(&v, &bits, sizeof(v));
    return v;
}

static void fill_identity_ramp(WORD ramp[768]) {
    for (int ch = 0; ch < 3; ++ch) {
        for (int i = 0; i < 256; ++i) {
            ramp[ch * 256 + i] = (WORD)(i << 8);
        }
    }
}

static void fill_identity_3x4(Transform3x4 *t) {
    memset(t, 0, sizeof(*t));
    t->ColorMatrix3x4[0][0] = 1.0f;
    t->ColorMatrix3x4[1][1] = 1.0f;
    t->ColorMatrix3x4[2][2] = 1.0f;
    t->ScalarMultiplier = 1.0f;
    for (UINT i = 0; i < LUT_LEN; ++i) {
        float v = (float)i / (float)(LUT_LEN - 1u);
        t->LookupTable1D[i].Red = v;
        t->LookupTable1D[i].Green = v;
        t->LookupTable1D[i].Blue = v;
    }
}

static void eval_3x4_ref(const Transform3x4 *t, WORD out[768]) {
    double s = (double)t->ScalarMultiplier;
    for (int ch = 0; ch < 3; ++ch) {
        double diag = s * (double)t->ColorMatrix3x4[ch][ch];
        double bias = s * (double)t->ColorMatrix3x4[ch][3];
        int start = ch * 256;
        for (int i = 0; i < 256; ++i) {
            double x = (double)i / 255.0;
            double u = diag * x + bias;
            if (u < 0.0) u = 0.0;
            if (u > 1.0) u = 1.0;
            double pos = u * (double)(LUT_LEN - 1u);
            UINT lo = (UINT)pos;
            if (lo >= LUT_LEN) lo = LUT_LEN - 1u;
            UINT hi = (lo + 1u < LUT_LEN) ? (lo + 1u) : (LUT_LEN - 1u);
            double frac = pos - (double)lo;
            double lo_v = (ch == 0) ? (double)t->LookupTable1D[lo].Red
                        : (ch == 1) ? (double)t->LookupTable1D[lo].Green
                                    : (double)t->LookupTable1D[lo].Blue;
            double hi_v = (ch == 0) ? (double)t->LookupTable1D[hi].Red
                        : (ch == 1) ? (double)t->LookupTable1D[hi].Green
                                    : (double)t->LookupTable1D[hi].Blue;
            double y = lo_v * (1.0 - frac) + hi_v * frac;
            if (y < 0.0) y = 0.0;
            if (y > 1.0) y = 1.0;
            out[start + i] = (WORD)(y * 65535.0 + 0.5);
        }
    }
}

static void compose_ramps_ref(const WORD pub_r[768], const WORD priv_r[768], WORD out[768]) {
    for (int ch = 0; ch < 3; ++ch) {
        int start = ch * 256;
        for (int i = 0; i < 256; ++i) {
            unsigned idx = (unsigned)(pub_r[start + i] >> 8);
            out[start + i] = priv_r[start + idx];
        }
    }
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE gdi32 = LoadLibraryW(L"gdi32.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(win32u != NULL && gdi32 != NULL && user32 != NULL);
    CHECK(is_port_builtin(win32u) && is_port_builtin(gdi32) && is_port_builtin(user32));

    GET(win32u, KmtConstFn, set_transform, NtGdiDdDDISetMonitorColorSpaceTransform);
    GET(win32u, KmtMutFn, enum2, NtGdiDdDDIEnumAdapters2);
    GET(win32u, KmtConstFn, close_adapter, NtGdiDdDDICloseAdapter);
    GET(win32u, KmtMutFn, create_device, NtGdiDdDDICreateDevice);
    GET(win32u, KmtConstFn, destroy_device, NtGdiDdDDIDestroyDevice);
    GET(win32u, KmtConstFn, set_owner, NtGdiDdDDISetVidPnSourceOwner);
    GET(win32u, KmtConstFn, set_gamma, NtGdiDdDDISetGammaRamp);
    GET(win32u, SetPrivateGammaFn, set_private_gamma, NtGdiSetPrivateDeviceGammaRamp);
    GET(win32u, GetAppliedGammaFn, get_applied_gamma, NtGdiGetAppliedDeviceGammaRamp);

    GET(gdi32, CreateDCWFn, pCreateDCW, CreateDCW);
    GET(gdi32, DeleteDCFn, pDeleteDC, DeleteDC);
    GET(gdi32, GetDeviceGammaRampFn, pGetDeviceGammaRamp, GetDeviceGammaRamp);

    GET(user32, GetDisplayConfigBufferSizesFn, pGetDisplayConfigBufferSizes, GetDisplayConfigBufferSizes);
    GET(user32, QueryDisplayConfigFn, pQueryDisplayConfig, QueryDisplayConfig);

    // 1. Null, unmapped, and ARM64 guard-page straddling packet rejections preserve LastError.
    SetLastError(0x5275u);
    CHECK(set_transform(NULL) == INVALID_PARAM);
    CHECK(set_transform((const void *)(uintptr_t)0x1000u) == INVALID_PARAM);
    CHECK(GetLastError() == 0x5275u);

    BYTE *pkt_guard = (BYTE *)VirtualAlloc(NULL, ARM64_PAGE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pkt_guard != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pkt_guard + ARM64_PAGE, ARM64_PAGE, PAGE_NOACCESS, &old_prot) != 0);
    CHECK(set_transform(pkt_guard + ARM64_PAGE - 16) == INVALID_PARAM);

    // 2. Zero and bogus AdapterLuid in unaligned buffer with sentinel bytes.
    BYTE raw[sizeof(SetColorSpaceTransformDesc) + 2];
    memset(raw, 0x5au, sizeof(raw));
    SetColorSpaceTransformDesc pkt;
    memset(&pkt, 0, sizeof(pkt));
    pkt.Type = GAMMARAMP_DEFAULT;
    memcpy(raw + 1, &pkt, sizeof(pkt));
    CHECK(set_transform(raw + 1) == INVALID_PARAM);
    pkt.AdapterLuid.LowPart = 0xdeadbeefu;
    pkt.AdapterLuid.HighPart = 0;
    memcpy(raw + 1, &pkt, sizeof(pkt));
    CHECK(set_transform(raw + 1) == INVALID_PARAM);
    CHECK(raw[0] == 0x5au && raw[sizeof(raw) - 1] == 0x5au);

    AdapterInfo adapter_info;
    memset(&adapter_info, 0, sizeof(adapter_info));
    EnumAdapters2Desc e2 = { 1, &adapter_info };
    CHECK(enum2(&e2) == 0);

    if (e2.count == 1) {
        CHECK(adapter_info.handle != 0);

        // Real producer #1: QueryDisplayConfig active path supplies (AdapterLuid, VidPnTargetId).
        UINT32 path_count = 0, mode_count = 0;
        CHECK(pGetDisplayConfigBufferSizes(2u /* QDC_ONLY_ACTIVE_PATHS */, &path_count, &mode_count) == 0);
        CHECK(path_count >= 1u && mode_count >= 2u);
        BYTE *paths = (BYTE *)VirtualAlloc(NULL, (SIZE_T)path_count * 72u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        BYTE *modes = (BYTE *)VirtualAlloc(NULL, (SIZE_T)mode_count * 64u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(paths != NULL && modes != NULL);
        CHECK(pQueryDisplayConfig(2u, &path_count, paths, &mode_count, modes, NULL) == 0);

        LUID target_luid;
        UINT target_id = 0;
        memcpy(&target_luid, paths + 20, sizeof(target_luid));
        memcpy(&target_id, paths + 28, sizeof(target_id));
        CHECK(target_luid.LowPart == adapter_info.luid.LowPart &&
              target_luid.HighPart == adapter_info.luid.HighPart);
        CHECK(VirtualFree(modes, 0, MEM_RELEASE) != 0);
        CHECK(VirtualFree(paths, 0, MEM_RELEASE) != 0);

        HDC dc = pCreateDCW(L"DISPLAY", NULL, NULL, NULL);
        HDC dc2 = pCreateDCW(L"DISPLAY", NULL, NULL, NULL);
        CHECK(dc != NULL && dc2 != NULL);

        // 3. Out-of-range VidPnTargetId -> STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_TARGET.
        memset(&pkt, 0, sizeof(pkt));
        pkt.AdapterLuid = target_luid;
        pkt.VidPnTargetId = 0xffffu;
        pkt.Type = GAMMARAMP_DEFAULT;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == INVALID_TARGET);

        // 4. Payload buffer with trailing ARM64 guard page (5 * 0x4000 = 0x14000).
        BYTE *payload_pages = (BYTE *)VirtualAlloc(NULL, ARM64_PAGE * 5u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(payload_pages != NULL);
        CHECK(VirtualProtect(payload_pages + ARM64_PAGE * 4u, ARM64_PAGE, PAGE_NOACCESS, &old_prot) != 0);
        Transform3x4 *xform = (Transform3x4 *)(void *)payload_pages;
        fill_identity_3x4(xform);

        // Payload straddling guard page (offset 0x4000 + 0xc034 = 0x10034 > 0x10000) -> INVALID.
        pkt.VidPnTargetId = target_id;
        pkt.Type = GAMMARAMP_MATRIX_3X4;
        pkt.Size = sizeof(Transform3x4);
        pkt.pColorSpaceTransform = (const Transform3x4 *)(const void *)(payload_pages + ARM64_PAGE);
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == INVALID_PARAM);

        // 5. Type / size / null contract checks.
        pkt.Type = 0u; pkt.Size = 0u; pkt.pColorSpaceTransform = NULL;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == INVALID_PARAM);

        pkt.Type = 6u;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == INVALID_PARAM);

        pkt.Type = GAMMARAMP_DEFAULT; pkt.Size = 4u; pkt.pColorSpaceTransform = NULL;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == INVALID_PARAM);

        pkt.Type = GAMMARAMP_DEFAULT; pkt.Size = 0u; pkt.pColorSpaceTransform = xform;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == INVALID_PARAM);

        pkt.Type = GAMMARAMP_MATRIX_3X4; pkt.Size = sizeof(Transform3x4) - 1u; pkt.pColorSpaceTransform = xform;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == INVALID_PARAM);

        pkt.Type = GAMMARAMP_MATRIX_3X4; pkt.Size = sizeof(Transform3x4); pkt.pColorSpaceTransform = NULL;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == INVALID_PARAM);

        const UINT unsup_types[3] = { GAMMARAMP_RGB256X3X16, GAMMARAMP_DXGI_1, GAMMARAMP_MATRIX_V2 };
        for (size_t i = 0; i < 3; ++i) {
            pkt.Type = unsup_types[i]; pkt.Size = 0u; pkt.pColorSpaceTransform = NULL;
            memcpy(raw + 1, &pkt, sizeof(pkt));
            CHECK(set_transform(raw + 1) == NOT_SUPPORTED);
        }

        // 6. Non-finite floats in matrix, scalar, and LUT -> INVALID_PARAM.
        const float f_nan  = f32_from_bits(0x7fc00000u);
        const float f_pinf = f32_from_bits(0x7f800000u);
        const float f_ninf = f32_from_bits(0xff800000u);

        pkt.Type = GAMMARAMP_MATRIX_3X4;
        pkt.Size = sizeof(Transform3x4);
        pkt.pColorSpaceTransform = xform;
        memcpy(raw + 1, &pkt, sizeof(pkt));

        xform->ScalarMultiplier = f_nan;
        CHECK(set_transform(raw + 1) == INVALID_PARAM);
        xform->ScalarMultiplier = 1.0f;

        xform->ColorMatrix3x4[0][3] = f_pinf;
        CHECK(set_transform(raw + 1) == INVALID_PARAM);
        xform->ColorMatrix3x4[0][3] = 0.0f;

        xform->LookupTable1D[LUT_LEN - 1u].Blue = f_ninf;
        CHECK(set_transform(raw + 1) == INVALID_PARAM);
        xform->LookupTable1D[LUT_LEN - 1u].Blue = 1.0f;

        // 7. All 6 cross-channel off-diagonal matrix entries -> STATUS_NOT_SUPPORTED.
        const int off_rc[6][2] = { {0,1}, {0,2}, {1,0}, {1,2}, {2,0}, {2,1} };
        for (int i = 0; i < 6; ++i) {
            fill_identity_3x4(xform);
            xform->ColorMatrix3x4[off_rc[i][0]][off_rc[i][1]] = 0.25f;
            CHECK(set_transform(raw + 1) == NOT_SUPPORTED);
        }

        // 8. Positive diagonal 3x4 transform on read-only guest pages -> observed by both DCs.
        BYTE *ro_payload_mem = (BYTE *)VirtualAlloc(NULL, ARM64_PAGE * 4u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_payload_mem != NULL);
        Transform3x4 *ro_xform = (Transform3x4 *)(void *)ro_payload_mem;
        memset(ro_xform, 0, sizeof(*ro_xform));
        ro_xform->ColorMatrix3x4[0][0] = 0.75f; ro_xform->ColorMatrix3x4[0][3] = 0.05f;
        ro_xform->ColorMatrix3x4[1][1] = 0.50f; ro_xform->ColorMatrix3x4[1][3] = 0.10f;
        ro_xform->ColorMatrix3x4[2][2] = 0.90f; ro_xform->ColorMatrix3x4[2][3] = 0.00f;
        ro_xform->ScalarMultiplier = 1.1f;
        for (UINT i = 0; i < LUT_LEN; ++i) {
            float t = (float)i / (float)(LUT_LEN - 1u);
            ro_xform->LookupTable1D[i].Red   = t * t;
            ro_xform->LookupTable1D[i].Green = 0.5f * t + 0.25f * t * t;
            ro_xform->LookupTable1D[i].Blue  = 0.8f * t + 0.1f;
        }
        WORD expected[768], observed[768], observed2[768], identity[768];
        fill_identity_ramp(identity);
        eval_3x4_ref(ro_xform, expected);

        CHECK(VirtualProtect(ro_payload_mem, ARM64_PAGE * 4u, PAGE_READONLY, &old_prot) != 0);

        SetColorSpaceTransformDesc ro_pkt;
        memset(&ro_pkt, 0, sizeof(ro_pkt));
        ro_pkt.AdapterLuid = target_luid;
        ro_pkt.VidPnTargetId = target_id;
        ro_pkt.Type = GAMMARAMP_MATRIX_3X4;
        ro_pkt.Size = sizeof(Transform3x4);
        ro_pkt.pColorSpaceTransform = ro_xform;
        memcpy(pkt_guard, &ro_pkt, sizeof(ro_pkt));
        CHECK(VirtualProtect(pkt_guard, ARM64_PAGE, PAGE_READONLY, &old_prot) != 0);

        SetLastError(0x7275u);
        CHECK(set_transform(pkt_guard) == 0);
        CHECK(GetLastError() == 0x7275u);

        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(pGetDeviceGammaRamp(dc2, observed2) != 0);
        CHECK(memcmp(observed, expected, sizeof(expected)) == 0);
        CHECK(memcmp(observed2, expected, sizeof(expected)) == 0);

        // Failed call leaves active monitor transform untouched.
        pkt.Size = 4u;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == INVALID_PARAM);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, expected, sizeof(expected)) == 0);

        // 9. Real consumer #2: NtGdiGetAppliedDeviceGammaRamp composes with private ramp.
        WORD priv_ramp[768], applied[768], expected_comp[768];
        for (int ch = 0; ch < 3; ++ch) {
            for (int i = 0; i < 256; ++i) {
                unsigned v = (unsigned)i * 220u + 2048u;
                priv_ramp[ch * 256 + i] = (WORD)(v > 65535u ? 65535u : v);
            }
        }
        CHECK(set_private_gamma(dc, priv_ramp, TRUE) != 0);
        CHECK(get_applied_gamma(dc, applied) != 0);
        compose_ramps_ref(expected, priv_ramp, expected_comp);
        CHECK(memcmp(applied, expected_comp, sizeof(expected_comp)) == 0);

        CHECK(set_private_gamma(dc, identity, FALSE) != 0);
        CHECK(get_applied_gamma(dc, applied) != 0);
        CHECK(memcmp(applied, expected, sizeof(expected)) == 0);

        // 10. Exclusive VidPN ownership gating + KMT ramp precedence + restore on release.
        CreateDeviceDesc dev_desc;
        memset(&dev_desc, 0, sizeof(dev_desc));
        dev_desc.adapter = adapter_info.handle;
        CHECK(create_device(&dev_desc) == 0 && dev_desc.device != 0);

        UINT owner_type = 4u, src_id = target_id;
        SetVidPnOwnerDesc own = { dev_desc.device, &owner_type, &src_id, 1u };
        CHECK(set_owner(&own) == 0);
        CHECK(set_transform(pkt_guard) == 0);
        owner_type = 0u;
        CHECK(set_owner(&own) == 0);

        owner_type = 2u;
        CHECK(set_owner(&own) == 0);
        CHECK(set_transform(pkt_guard) == ACCESS_DENIED);
        pkt.Type = GAMMARAMP_DEFAULT;
        pkt.Size = 0u;
        pkt.pColorSpaceTransform = NULL;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == ACCESS_DENIED);

        WORD excl_ramp[768];
        for (int ch = 0; ch < 3; ++ch) {
            for (int i = 0; i < 256; ++i) {
                excl_ramp[ch * 256 + i] = (WORD)(i * 128);
            }
        }
        SetGammaRampDesc sg = { dev_desc.device, target_id, 2u, excl_ramp, sizeof(excl_ramp) };
        CHECK(set_gamma(&sg) == 0);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, excl_ramp, sizeof(excl_ramp)) == 0);

        owner_type = 0u;
        CHECK(set_owner(&own) == 0);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, expected, sizeof(expected)) == 0);

        // 11. ScalarMultiplier == 0.0f zeroes off-diagonal coupling and outputs LUT[0].
        fill_identity_3x4(xform);
        xform->ColorMatrix3x4[0][1] = 3.0f;
        xform->ScalarMultiplier = 0.0f;
        pkt.Type = GAMMARAMP_MATRIX_3X4;
        pkt.Size = sizeof(Transform3x4);
        pkt.pColorSpaceTransform = xform;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == 0);

        WORD zeros[768];
        memset(zeros, 0, sizeof(zeros));
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, zeros, sizeof(zeros)) == 0);

        // 12. GAMMARAMP_DEFAULT resets monitor calibration back to identity on both consumers.
        pkt.Type = GAMMARAMP_DEFAULT;
        pkt.Size = 0u;
        pkt.pColorSpaceTransform = NULL;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(set_transform(raw + 1) == 0);
        CHECK(raw[0] == 0x5au && raw[sizeof(raw) - 1] == 0x5au);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, identity, sizeof(identity)) == 0);
        CHECK(get_applied_gamma(dc, applied) != 0);
        CHECK(memcmp(applied, identity, sizeof(identity)) == 0);

        CHECK(destroy_device(&dev_desc.device) == 0);
        CHECK(close_adapter(&adapter_info.handle) == 0);
        CHECK(VirtualFree(ro_payload_mem, 0, MEM_RELEASE) != 0);
        CHECK(VirtualFree(payload_pages, 0, MEM_RELEASE) != 0);
        CHECK(pDeleteDC(dc2) != 0);
        CHECK(pDeleteDC(dc) != 0);
    }

    CHECK(VirtualFree(pkt_guard, 0, MEM_RELEASE) != 0);
    puts("PASS zero_transform275");
    return 0;
}
