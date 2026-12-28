// Dynamic Win64 guest test for win32u WDDM fullscreen gamma adjustment:
//   - NtGdiDdDDIAdjustFullscreenGamma (D3DKMT_ADJUSTFULLSCREENGAMMA)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtConstFn)(const void *);
typedef LONG (WINAPI *KmtMutFn)(void *);
typedef LONG (WINAPI *ReleaseOwnersFn)(HANDLE);
typedef HDC  (WINAPI *CreateDCWFn)(LPCWSTR, LPCWSTR, LPCWSTR, const void *);
typedef BOOL (WINAPI *DeleteDCFn)(HDC);
typedef BOOL (WINAPI *GetDeviceGammaRampFn)(HDC, LPVOID);
typedef BOOL (WINAPI *SetPrivateGammaFn)(HDC, const WORD *, BOOL);
typedef BOOL (WINAPI *GetAppliedGammaFn)(HDC, WORD *);

#define INVALID_PARAM   ((LONG)0xc000000d)
#define ACCESS_DENIED   ((LONG)0xc0000022)
#define INVALID_SOURCE  ((LONG)0xc01e0304)
#define ARM64_PAGE      0x4000u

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
} D3dddiDxgiRgb;

typedef struct {
    UINT hAdapter;
    UINT VidPnSourceId;
    D3dddiDxgiRgb Scale;
    D3dddiDxgiRgb Offset;
} AdjustFullscreenGammaDesc;

_Static_assert(sizeof(D3dddiDxgiRgb) == 12, "D3DDDI_DXGI_RGB size");
_Static_assert(sizeof(AdjustFullscreenGammaDesc) == 32, "D3DKMT_ADJUSTFULLSCREENGAMMA size");
_Static_assert(offsetof(AdjustFullscreenGammaDesc, hAdapter) == 0, "hAdapter offset");
_Static_assert(offsetof(AdjustFullscreenGammaDesc, VidPnSourceId) == 4, "VidPnSourceId offset");
_Static_assert(offsetof(AdjustFullscreenGammaDesc, Scale) == 8, "Scale offset");
_Static_assert(offsetof(AdjustFullscreenGammaDesc, Offset) == 20, "Offset offset");
_Static_assert(sizeof(SetGammaRampDesc) == 32, "D3DKMT_SETGAMMARAMP size");
_Static_assert(sizeof(SetVidPnOwnerDesc) == 32, "D3DKMT_SETVIDPNSOURCEOWNER size");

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

static void apply_scale_offset_ref(
    const WORD base[768],
    D3dddiDxgiRgb scale,
    D3dddiDxgiRgb offset,
    WORD out[768]
) {
    const double s[3] = { (double)scale.Red, (double)scale.Green, (double)scale.Blue };
    const double o[3] = { (double)offset.Red, (double)offset.Green, (double)offset.Blue };
    for (int ch = 0; ch < 3; ++ch) {
        int start = ch * 256;
        for (int i = 0; i < 256; ++i) {
            double norm = (double)base[start + i] / 65535.0;
            double adj = norm * s[ch] + o[ch];
            if (adj < 0.0) adj = 0.0;
            if (adj > 1.0) adj = 1.0;
            out[start + i] = (WORD)(adj * 65535.0 + 0.5);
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

static int check_monotonic(const WORD ramp[768]) {
    for (int ch = 0; ch < 3; ++ch) {
        int start = ch * 256;
        for (int i = 0; i < 255; ++i) {
            if (ramp[start + i] > ramp[start + i + 1]) return 0;
        }
    }
    return 1;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE gdi32 = LoadLibraryW(L"gdi32.dll");
    CHECK(win32u != NULL && gdi32 != NULL);
    CHECK(is_port_builtin(win32u) && is_port_builtin(gdi32));

    GET(win32u, KmtConstFn, adjust_gamma, NtGdiDdDDIAdjustFullscreenGamma);
    GET(win32u, KmtMutFn, enum2, NtGdiDdDDIEnumAdapters2);
    GET(win32u, KmtConstFn, close_adapter, NtGdiDdDDICloseAdapter);
    GET(win32u, KmtMutFn, create_device, NtGdiDdDDICreateDevice);
    GET(win32u, KmtConstFn, destroy_device, NtGdiDdDDIDestroyDevice);
    GET(win32u, KmtConstFn, mark_error, NtGdiDdDDIMarkDeviceAsError);
    GET(win32u, KmtConstFn, set_owner, NtGdiDdDDISetVidPnSourceOwner);
    GET(win32u, ReleaseOwnersFn, release_owners, NtGdiDdDDIReleaseProcessVidPnSourceOwners);
    GET(win32u, KmtConstFn, set_gamma, NtGdiDdDDISetGammaRamp);
    GET(win32u, SetPrivateGammaFn, set_private_gamma, NtGdiSetPrivateDeviceGammaRamp);
    GET(win32u, GetAppliedGammaFn, get_applied_gamma, NtGdiGetAppliedDeviceGammaRamp);

    GET(gdi32, CreateDCWFn, pCreateDCW, CreateDCW);
    GET(gdi32, DeleteDCFn, pDeleteDC, DeleteDC);
    GET(gdi32, GetDeviceGammaRampFn, pGetDeviceGammaRamp, GetDeviceGammaRamp);

    // 1. Null, unmapped, and guard-page straddling rejections (preserve LastError).
    SetLastError(0x5272u);
    CHECK(adjust_gamma(NULL) == INVALID_PARAM);
    CHECK(adjust_gamma((const void *)(uintptr_t)0x1000u) == INVALID_PARAM);
    CHECK(GetLastError() == 0x5272u);

    BYTE *guard = (BYTE *)VirtualAlloc(NULL, ARM64_PAGE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard + ARM64_PAGE, ARM64_PAGE, PAGE_NOACCESS, &old_prot) != 0);
    CHECK(adjust_gamma(guard + ARM64_PAGE - 16) == INVALID_PARAM);

    // 2. Zero/invalid adapter handle in unaligned buffer with sentinel bytes.
    BYTE raw[sizeof(AdjustFullscreenGammaDesc) + 2];
    memset(raw, 0x5au, sizeof(raw));
    AdjustFullscreenGammaDesc pkt;
    memset(&pkt, 0, sizeof(pkt));
    pkt.hAdapter = 0;
    pkt.VidPnSourceId = 0;
    pkt.Scale.Red = 1.0f; pkt.Scale.Green = 1.0f; pkt.Scale.Blue = 1.0f;
    memcpy(raw + 1, &pkt, sizeof(pkt));
    CHECK(adjust_gamma(raw + 1) == INVALID_PARAM);
    CHECK(raw[0] == 0x5au && raw[sizeof(raw) - 1] == 0x5au);

    AdapterInfo adapter_info;
    memset(&adapter_info, 0, sizeof(adapter_info));
    EnumAdapters2Desc e2 = { 1, &adapter_info };
    CHECK(enum2(&e2) == 0);

    if (e2.count == 1) {
        CHECK(adapter_info.handle != 0);

        CreateDeviceDesc d1, d2;
        memset(&d1, 0, sizeof(d1));
        memset(&d2, 0, sizeof(d2));
        d1.adapter = adapter_info.handle;
        d2.adapter = adapter_info.handle;
        CHECK(create_device(&d1) == 0 && d1.device != 0);
        CHECK(create_device(&d2) == 0 && d2.device != 0);

        HDC dc = pCreateDCW(L"DISPLAY", NULL, NULL, NULL);
        CHECK(dc != NULL);

        WORD initial[768], identity[768], observed[768], expected[768];
        fill_identity_ramp(identity);
        CHECK(pGetDeviceGammaRamp(dc, initial) != 0);

        // 3. Out-of-range VidPnSourceId -> STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_SOURCE.
        pkt.hAdapter = adapter_info.handle;
        pkt.VidPnSourceId = 0xffffu;
        pkt.Scale.Red = 1.0f; pkt.Scale.Green = 1.0f; pkt.Scale.Blue = 1.0f;
        pkt.Offset.Red = 0.0f; pkt.Offset.Green = 0.0f; pkt.Offset.Blue = 0.0f;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(adjust_gamma(raw + 1) == INVALID_SOURCE);

        // 4. NaN, +/-Inf, and negative Scale -> STATUS_INVALID_PARAMETER (even unowned).
        const float f_nan = f32_from_bits(0x7fc00000u);
        const float f_pinf = f32_from_bits(0x7f800000u);
        const float f_ninf = f32_from_bits(0xff800000u);
        const float f_neg0 = f32_from_bits(0x80000000u);

        const AdjustFullscreenGammaDesc bad_cases[] = {
            { adapter_info.handle, 0, { f_nan, 1.0f, 1.0f },  { 0.0f, 0.0f, 0.0f } },
            { adapter_info.handle, 0, { 1.0f, f_pinf, 1.0f }, { 0.0f, 0.0f, 0.0f } },
            { adapter_info.handle, 0, { 1.0f, 1.0f, f_ninf }, { 0.0f, 0.0f, 0.0f } },
            { adapter_info.handle, 0, { -0.01f, 1.0f, 1.0f }, { 0.0f, 0.0f, 0.0f } },
            { adapter_info.handle, 0, { 1.0f, -1.0f, 1.0f },  { 0.0f, 0.0f, 0.0f } },
            { adapter_info.handle, 0, { 1.0f, 1.0f, -0.5f },  { 0.0f, 0.0f, 0.0f } },
            { adapter_info.handle, 0, { 1.0f, 1.0f, 1.0f },   { f_nan, 0.0f, 0.0f } },
            { adapter_info.handle, 0, { 1.0f, 1.0f, 1.0f },   { 0.0f, f_pinf, 0.0f } },
            { adapter_info.handle, 0, { 1.0f, 1.0f, 1.0f },   { 0.0f, 0.0f, f_ninf } },
        };
        for (size_t i = 0; i < sizeof(bad_cases) / sizeof(bad_cases[0]); ++i) {
            memcpy(raw + 1, &bad_cases[i], sizeof(pkt));
            CHECK(adjust_gamma(raw + 1) == INVALID_PARAM);
        }

        // 5. Ownership gating: unowned and emulated (type 4) return ACCESS_DENIED.
        pkt.VidPnSourceId = 0;
        pkt.Scale.Red = 0.5f; pkt.Scale.Green = 0.75f; pkt.Scale.Blue = 0.25f;
        pkt.Offset.Red = 0.1f; pkt.Offset.Green = 0.0f; pkt.Offset.Blue = 0.05f;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(adjust_gamma(raw + 1) == ACCESS_DENIED);

        UINT owner_type = 4, src_id = 0;
        SetVidPnOwnerDesc own = { d1.device, &owner_type, &src_id, 1 };
        CHECK(set_owner(&own) == 0);
        CHECK(adjust_gamma(raw + 1) == ACCESS_DENIED);
        owner_type = 0;
        CHECK(set_owner(&own) == 0);

        // 6. Exclusive ownership: adjust default identity ramp from unaligned buffer.
        owner_type = 2;
        CHECK(set_owner(&own) == 0);
        SetLastError(0x7272u);
        CHECK(adjust_gamma(raw + 1) == 0);
        CHECK(GetLastError() == 0x7272u);
        CHECK(raw[0] == 0x5au && raw[sizeof(raw) - 1] == 0x5au);

        apply_scale_offset_ref(identity, pkt.Scale, pkt.Offset, expected);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, expected, sizeof(expected)) == 0);
        CHECK(check_monotonic(observed));

        // 7. Read-only guest page input packet: fade-to-black (-0.0f scale accepted as 0.0f).
        BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, ARM64_PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_page != NULL);
        AdjustFullscreenGammaDesc fade = {
            adapter_info.handle, 0, { f_neg0, 0.0f, 0.0f }, { 0.0f, 0.0f, 0.0f }
        };
        memcpy(ro_page, &fade, sizeof(fade));
        CHECK(VirtualProtect(ro_page, ARM64_PAGE, PAGE_READONLY, &old_prot) != 0);
        CHECK(adjust_gamma(ro_page) == 0);

        WORD zeros[768];
        memset(zeros, 0, sizeof(zeros));
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, zeros, sizeof(zeros)) == 0);

        // 8. Restore from fade-to-black recovers identity cleanly (non-compounding base).
        pkt.Scale.Red = 1.0f; pkt.Scale.Green = 1.0f; pkt.Scale.Blue = 1.0f;
        pkt.Offset.Red = 0.0f; pkt.Offset.Green = 0.0f; pkt.Offset.Blue = 0.0f;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(adjust_gamma(raw + 1) == 0);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, identity, sizeof(identity)) == 0);

        // 9. Custom base ramp via NtGdiDdDDISetGammaRamp + per-channel adjust + clamping.
        WORD custom[768];
        for (int i = 0; i < 256; ++i) {
            custom[i]       = (WORD)(i * 200);
            custom[256 + i] = (WORD)(i * 180 + 4096);
            custom[512 + i] = (WORD)(i * 250);
        }
        SetGammaRampDesc sg = { d1.device, 0, 2, custom, sizeof(custom) };
        CHECK(set_gamma(&sg) == 0);

        pkt.Scale.Red = 0.5f;  pkt.Scale.Green = 1.0f;  pkt.Scale.Blue = 1.5f;
        pkt.Offset.Red = 0.0f; pkt.Offset.Green = 0.25f; pkt.Offset.Blue = -0.1f;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(adjust_gamma(raw + 1) == 0);

        apply_scale_offset_ref(custom, pkt.Scale, pkt.Offset, expected);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, expected, sizeof(expected)) == 0);
        CHECK(observed[512] == 0 && observed[511] == 65535 && observed[767] == 65535);
        CHECK(check_monotonic(observed));

        // Invalid call must not disturb the active adjusted ramp.
        memcpy(raw + 1, &bad_cases[0], sizeof(pkt));
        CHECK(adjust_gamma(raw + 1) == INVALID_PARAM);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, expected, sizeof(expected)) == 0);

        // 10. Real consumer #2: NtGdiGetAppliedDeviceGammaRamp composes adjusted ramp with private ramp.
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

        // Clear private ramp -> applied equals adjusted fullscreen ramp.
        CHECK(set_private_gamma(dc, identity, FALSE) != 0);
        CHECK(get_applied_gamma(dc, applied) != 0);
        CHECK(memcmp(applied, expected, sizeof(expected)) == 0);

        // 11. Restore (1,1,1)/(0,0,0) recovers custom base bit-for-bit.
        pkt.Scale.Red = 1.0f; pkt.Scale.Green = 1.0f; pkt.Scale.Blue = 1.0f;
        pkt.Offset.Red = 0.0f; pkt.Offset.Green = 0.0f; pkt.Offset.Blue = 0.0f;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(adjust_gamma(raw + 1) == 0);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, custom, sizeof(custom)) == 0);

        // 12. SetGammaRamp(DEFAULT) drops custom base; next adjust uses identity.
        SetGammaRampDesc sg_default = { d1.device, 0, 1, NULL, 0 };
        CHECK(set_gamma(&sg_default) == 0);
        pkt.Scale.Red = 0.5f; pkt.Scale.Green = 0.5f; pkt.Scale.Blue = 0.5f;
        pkt.Offset.Red = 0.0f; pkt.Offset.Green = 0.0f; pkt.Offset.Blue = 0.0f;
        memcpy(raw + 1, &pkt, sizeof(pkt));
        CHECK(adjust_gamma(raw + 1) == 0);
        apply_scale_offset_ref(identity, pkt.Scale, pkt.Offset, expected);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, expected, sizeof(expected)) == 0);

        // 13. Teardown paths: release owner, MarkDeviceAsError, ReleaseProcessVidPnSourceOwners, DestroyDevice.
        owner_type = 0;
        CHECK(set_owner(&own) == 0);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, initial, sizeof(initial)) == 0);
        CHECK(adjust_gamma(raw + 1) == ACCESS_DENIED);

        SetVidPnOwnerDesc own2 = { d2.device, &owner_type, &src_id, 1 };
        owner_type = 2;
        CHECK(set_owner(&own2) == 0);
        CHECK(adjust_gamma(raw + 1) == 0);
        UINT stop_pkt[2] = { d2.device, 0x80000000u };
        CHECK(mark_error(stop_pkt) == 0);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, initial, sizeof(initial)) == 0);
        CHECK(adjust_gamma(raw + 1) == ACCESS_DENIED);

        owner_type = 2;
        CHECK(set_owner(&own) == 0);
        CHECK(adjust_gamma(raw + 1) == 0);
        CHECK(release_owners(GetCurrentProcess()) == 0);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, initial, sizeof(initial)) == 0);
        CHECK(adjust_gamma(raw + 1) == ACCESS_DENIED);

        owner_type = 2;
        CHECK(set_owner(&own) == 0);
        CHECK(adjust_gamma(raw + 1) == 0);
        CHECK(destroy_device(&d1.device) == 0);
        CHECK(pGetDeviceGammaRamp(dc, observed) != 0);
        CHECK(memcmp(observed, initial, sizeof(initial)) == 0);
        CHECK(adjust_gamma(raw + 1) == ACCESS_DENIED);

        CHECK(destroy_device(&d2.device) == 0);
        CHECK(close_adapter(&adapter_info.handle) == 0);
        CHECK(adjust_gamma(raw + 1) == INVALID_PARAM);

        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);
        CHECK(pDeleteDC(dc) != 0);
    }

    CHECK(VirtualFree(guard, 0, MEM_RELEASE) != 0);
    puts("PASS zero_gamma272");
    return 0;
}
