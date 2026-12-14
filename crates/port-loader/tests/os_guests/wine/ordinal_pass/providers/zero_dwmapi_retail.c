// Win64 guest verification for retail dwmapi.dll guest-local exports and
// ordinal wrappers (#106, #124, #128, #132, #136, #137).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define ERROR_BAD_LENGTH_HR ((HRESULT)0x80070018L)
#define DWM_TIMING_SIZE_292 292u
#define DWM_TIMING_SIZE_316 316u


#define SECURITY_WINDOW_MANAGER_BASE_RID_LOCAL 90u

#pragma pack(push, 1)
typedef struct {
    UINT32 uiNumerator;
    UINT32 uiDenominator;
} UnsignedRatioLocal;

typedef struct {
    UINT32 cbSize;
    UnsignedRatioLocal rateRefresh;
    UINT64 qpcRefreshPeriod;
    UnsignedRatioLocal rateCompose;
    UINT64 qpcVBlank;
    UINT64 cRefresh;
    UINT32 cDXRefresh;
    UINT64 qpcCompose;
    UINT64 cFrame;
    UINT32 cDXPresent;
    UINT64 cRefreshFrame;
    UINT64 cFrameSubmitted;
    UINT32 cDXPresentSubmitted;
    UINT64 cFrameConfirmed;
    UINT32 cDXPresentConfirmed;
    UINT64 cRefreshConfirmed;
    UINT32 cDXRefreshConfirmed;
    UINT64 cFramesLate;
    UINT32 cFramesOutstanding;
    UINT64 cFrameDisplayed;
    UINT64 qpcFrameDisplayed;
    UINT64 cRefreshFrameDisplayed;
    UINT64 cFrameComplete;
    UINT64 qpcFrameComplete;
    UINT64 cFramePending;
    UINT64 qpcFramePending;
    UINT64 cFramesDisplayed;
    UINT64 cFramesComplete;
    UINT64 cFramesPending;
    UINT64 cFramesAvailable;
    UINT64 cFramesDropped;
    UINT64 cFramesMissed;
    UINT64 cRefreshNextDisplayed;
    UINT64 cRefreshNextPresented;
    UINT64 cRefreshesDisplayed;
    UINT64 cRefreshesPresented;
    UINT64 cRefreshStarted;
    UINT64 cPixelsReceived;
    UINT64 cPixelsDrawn;
    UINT64 cBuffersEmpty;
} DwmTimingInfoLocal;

typedef struct {
    DwmTimingInfoLocal base;
    BYTE extra[24];
} DwmTimingInfoExLocal;
#pragma pack(pop)

_Static_assert(sizeof(UnsignedRatioLocal) == 8, "UNSIGNED_RATIO must be 8 bytes");
_Static_assert(sizeof(DwmTimingInfoLocal) == 292, "DWM_TIMING_INFO must be 292 bytes");
_Static_assert(sizeof(DwmTimingInfoExLocal) == 316, "DWM_TIMING_INFO_EX must be 316 bytes");

typedef HRESULT (WINAPI *DwmIsCompositionEnabledFn)(BOOL *);
typedef HRESULT (WINAPI *DwmpIsCompositionCapableFn)(size_t, BOOL *);
typedef HRESULT (WINAPI *DwmpDxgiIsThreadDesktopCompositedFn)(BOOL *);
typedef HRESULT (WINAPI *DwmpRegisterThumbnailFn)(HWND, HWND, UINT32, UINT32, size_t *);
typedef HRESULT (WINAPI *DwmQueryThumbnailSourceSizeFn)(size_t, SIZE *);
typedef HRESULT (WINAPI *DwmpQueryThumbnailTypeFn)(size_t, UINT32 *);
typedef HRESULT (WINAPI *DwmUnregisterThumbnailFn)(size_t);
typedef HRESULT (WINAPI *DwmGetCompositionTimingInfoFn)(HWND, void *);
typedef HRESULT (WINAPI *DwmpAllocateSecurityDescriptorFn)(void **, DWORD);
typedef BOOL (WINAPI *DwmpFreeSecurityDescriptorFn)(void *);

typedef HWND (WINAPI *CreateWindowExWFn)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int,
    HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *DestroyWindowFn)(HWND);
typedef HWND (WINAPI *GetDesktopWindowFn)(void);
typedef BOOL (WINAPI *ProcessIdToSessionIdFn)(DWORD, DWORD *);

typedef BOOL (WINAPI *IsValidSecurityDescriptorFn)(const void *);
typedef BOOL (WINAPI *GetSecurityDescriptorDaclFn)(const void *, BOOL *, void **, BOOL *);
typedef BOOL (WINAPI *GetAceFn)(const void *, DWORD, void **);
typedef BOOL (WINAPI *AllocateAndInitializeSidFn)(
    const BYTE *, BYTE, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, void **);
typedef BOOL (WINAPI *EqualSidFn)(const void *, const void *);
typedef void *(WINAPI *FreeSidFn)(void *);

static int all_zero(const BYTE *buf, size_t len) {
    for (size_t i = 0; i < len; ++i) {
        if (buf[i] != 0) return 0;
    }
    return 1;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 && dwm && u32 && adv);
    CHECK(is_port_builtin(k32) && is_port_builtin(dwm) && is_port_builtin(u32) && is_port_builtin(adv));

    // Ordinal-only retail exports must resolve by ordinal and never by name.
    DwmpIsCompositionCapableFn pCapable =
        (DwmpIsCompositionCapableFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(106));
    DwmpRegisterThumbnailFn pRegThumb =
        (DwmpRegisterThumbnailFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(124));
    DwmGetCompositionTimingInfoFn pTimingEx =
        (DwmGetCompositionTimingInfoFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(132));
    DwmpQueryThumbnailTypeFn pThumbType =
        (DwmpQueryThumbnailTypeFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(114));
    CHECK(pCapable && pRegThumb && pTimingEx && pThumbType);
    CHECK(GetProcAddress(dwm, "DwmpIsCompositionCapable") == NULL);
    CHECK(GetProcAddress(dwm, "DwmpRegisterThumbnail") == NULL);
    CHECK(GetProcAddress(dwm, "DwmpGetCompositionTimingInfoEx") == NULL);

    // Named + ordinal identity for new retail exports.
    DwmpDxgiIsThreadDesktopCompositedFn pDxgiCompName =
        (DwmpDxgiIsThreadDesktopCompositedFn)(void *)GetProcAddress(dwm, "DwmpDxgiIsThreadDesktopComposited");
    DwmpDxgiIsThreadDesktopCompositedFn pDxgiCompOrd =
        (DwmpDxgiIsThreadDesktopCompositedFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(128));
    DwmpAllocateSecurityDescriptorFn pAllocSdName =
        (DwmpAllocateSecurityDescriptorFn)(void *)GetProcAddress(dwm, "DwmpAllocateSecurityDescriptor");
    DwmpAllocateSecurityDescriptorFn pAllocSdOrd =
        (DwmpAllocateSecurityDescriptorFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(136));
    DwmpFreeSecurityDescriptorFn pFreeSdName =
        (DwmpFreeSecurityDescriptorFn)(void *)GetProcAddress(dwm, "DwmpFreeSecurityDescriptor");
    DwmpFreeSecurityDescriptorFn pFreeSdOrd =
        (DwmpFreeSecurityDescriptorFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(137));
    CHECK(pDxgiCompName && pDxgiCompName == pDxgiCompOrd);
    CHECK(pAllocSdName && pAllocSdName == pAllocSdOrd);
    CHECK(pFreeSdName && pFreeSdName == pFreeSdOrd);

    DwmIsCompositionEnabledFn pIsComp =
        (DwmIsCompositionEnabledFn)(void *)GetProcAddress(dwm, "DwmIsCompositionEnabled");
    DwmQueryThumbnailSourceSizeFn pQueryThumbSize =
        (DwmQueryThumbnailSourceSizeFn)(void *)GetProcAddress(dwm, "DwmQueryThumbnailSourceSize");
    DwmUnregisterThumbnailFn pUnregThumb =
        (DwmUnregisterThumbnailFn)(void *)GetProcAddress(dwm, "DwmUnregisterThumbnail");
    DwmGetCompositionTimingInfoFn pTimingPub =
        (DwmGetCompositionTimingInfoFn)(void *)GetProcAddress(dwm, "DwmGetCompositionTimingInfo");
    CHECK(pIsComp && pQueryThumbSize && pUnregThumb && pTimingPub);

    CreateWindowExWFn pCreateWin =
        (CreateWindowExWFn)(void *)GetProcAddress(u32, "CreateWindowExW");
    DestroyWindowFn pDestroyWin =
        (DestroyWindowFn)(void *)GetProcAddress(u32, "DestroyWindow");
    GetDesktopWindowFn pGetDesktop =
        (GetDesktopWindowFn)(void *)GetProcAddress(u32, "GetDesktopWindow");
    ProcessIdToSessionIdFn pPidToSid =
        (ProcessIdToSessionIdFn)(void *)GetProcAddress(k32, "ProcessIdToSessionId");
    CHECK(pCreateWin && pDestroyWin && pGetDesktop && pPidToSid);

    IsValidSecurityDescriptorFn pIsValidSd =
        (IsValidSecurityDescriptorFn)(void *)GetProcAddress(adv, "IsValidSecurityDescriptor");
    GetSecurityDescriptorDaclFn pGetDacl =
        (GetSecurityDescriptorDaclFn)(void *)GetProcAddress(adv, "GetSecurityDescriptorDacl");
    GetAceFn pGetAce =
        (GetAceFn)(void *)GetProcAddress(adv, "GetAce");
    AllocateAndInitializeSidFn pAllocSid =
        (AllocateAndInitializeSidFn)(void *)GetProcAddress(adv, "AllocateAndInitializeSid");
    EqualSidFn pEqualSid =
        (EqualSidFn)(void *)GetProcAddress(adv, "EqualSid");
    FreeSidFn pFreeSid =
        (FreeSidFn)(void *)GetProcAddress(adv, "FreeSid");
    CHECK(pIsValidSd && pGetDacl && pGetAce && pAllocSid && pEqualSid && pFreeSid);

    const DWORD sentinel_err = 0x24681357UL;

    // 1. #106 (DwmpIsCompositionCapable) & #128 (DwmpDxgiIsThreadDesktopComposited).
    {
        BOOL expected = FALSE;
        CHECK(pIsComp(&expected) == S_OK && expected == TRUE);

        BYTE buf[12];
        memset(buf, 0x5a, sizeof(buf));
        BYTE snap[sizeof(buf)];
        memcpy(snap, buf, sizeof(buf));

        SetLastError(sentinel_err);
        CHECK(pCapable(0, NULL) == E_INVALIDARG);
        CHECK(pCapable(0xdeadbeefu, (BOOL *)(uintptr_t)0x100u) == E_INVALIDARG);
        CHECK(pDxgiCompName(NULL) == E_INVALIDARG);
        CHECK(pDxgiCompOrd((BOOL *)(uintptr_t)0x100u) == E_INVALIDARG);
        CHECK(memcmp(buf, snap, sizeof(buf)) == 0);
        CHECK(GetLastError() == sentinel_err);

        CHECK(pCapable(0x12345678u, (BOOL *)(void *)(buf + 1)) == S_OK);
        CHECK(pDxgiCompOrd((BOOL *)(void *)(buf + 6)) == S_OK);
        BOOL got1 = FALSE, got2 = FALSE;
        memcpy(&got1, buf + 1, sizeof(got1));
        memcpy(&got2, buf + 6, sizeof(got2));
        CHECK(got1 == expected && got2 == expected);
        CHECK(buf[0] == 0x5a && buf[5] == 0x5a && buf[10] == 0x5a && buf[11] == 0x5a);
        CHECK(GetLastError() == sentinel_err);
    }

    // Create guest windows for #124 and #132 tests.
    HWND win_dest = pCreateWin(0, L"STATIC", NULL, WS_POPUP | WS_VISIBLE,
                               10, 10, 200, 150, NULL, NULL, NULL, NULL);
    HWND win_src = pCreateWin(0, L"STATIC", NULL, WS_POPUP | WS_VISIBLE,
                              220, 10, 120, 80, NULL, NULL, NULL, NULL);
    HWND win_child = pCreateWin(0, L"STATIC", NULL, WS_CHILD | WS_VISIBLE,
                                4, 4, 30, 30, win_dest, NULL, NULL, NULL);
    HWND desktop = pGetDesktop();
    CHECK(win_dest && win_src && win_child && desktop);

    // 2. #124 (DwmpRegisterThumbnail) wrapper over guest DWM thumbnails.
    {
        BYTE raw[16];
        memset(raw, 0x3c, sizeof(raw));
        BYTE snap[sizeof(raw)];
        memcpy(snap, raw, sizeof(raw));
        size_t *p_thumb = (size_t *)(void *)(raw + 1);

        SetLastError(sentinel_err);
        CHECK(pRegThumb(win_dest, win_src, 0, 0, NULL) == E_INVALIDARG);
        CHECK(pRegThumb(win_dest, win_dest, 0, 0, p_thumb) == E_INVALIDARG);
        CHECK(pRegThumb(NULL, win_src, 0, 0, p_thumb) == E_INVALIDARG);
        CHECK(pRegThumb(win_dest, NULL, 0, 0, p_thumb) == E_INVALIDARG);
        CHECK(pRegThumb(win_child, win_src, 0, 0, p_thumb) == E_INVALIDARG);
        CHECK(pRegThumb(win_dest, win_child, 0, 0, p_thumb) == E_INVALIDARG);
        CHECK(pRegThumb(desktop, win_src, 0, 0, p_thumb) == E_INVALIDARG);
        CHECK(pRegThumb(win_dest, desktop, 0, 0, p_thumb) == E_INVALIDARG);
        CHECK(pRegThumb(win_dest, win_src, 1u, 0u, p_thumb) == E_NOTIMPL);
        CHECK(pRegThumb(win_dest, win_src, 0u, 2u, p_thumb) == E_NOTIMPL);
        CHECK(memcmp(raw, snap, sizeof(raw)) == 0);
        CHECK(GetLastError() == sentinel_err);

        CHECK(pRegThumb(win_dest, win_src, 0u, 0u, p_thumb) == S_OK);
        CHECK(raw[0] == 0x3c && raw[1 + sizeof(size_t)] == 0x3c);
        size_t handle = 0;
        memcpy(&handle, p_thumb, sizeof(handle));
        CHECK(handle != 0);

        SIZE sz = { 0, 0 };
        CHECK(pQueryThumbSize(handle, &sz) == S_OK);
        CHECK(sz.cx == 120 && sz.cy == 80);

        UINT32 thumb_type = 0xffffffffu;
        CHECK(pThumbType(handle, &thumb_type) == S_OK && thumb_type == 0u);

        CHECK(pUnregThumb(handle) == S_OK);
        CHECK(pQueryThumbSize(handle, &sz) == E_INVALIDARG);
        CHECK(GetLastError() == sentinel_err);
    }

    // 3. #132 (DwmpGetCompositionTimingInfoEx): 292 & 316 bytes, no synthetic telemetry.
    {
        BYTE raw[324];
        memset(raw, 0xa5, sizeof(raw));
        BYTE *p = raw + 1;

        SetLastError(sentinel_err);
        CHECK(pTimingEx(NULL, NULL) == E_INVALIDARG);

        const UINT32 bad_sizes[] = { 0u, 4u, 291u, 293u, 315u, 317u, 0xffffffffu };
        for (size_t i = 0; i < sizeof(bad_sizes) / sizeof(bad_sizes[0]); ++i) {
            memcpy(p, &bad_sizes[i], sizeof(UINT32));
            BYTE snap[sizeof(raw)];
            memcpy(snap, raw, sizeof(raw));
            CHECK(pTimingEx(NULL, p) == ERROR_BAD_LENGTH_HR);
            CHECK(memcmp(raw, snap, sizeof(raw)) == 0);
        }

        // Non-null HWND rejected with E_INVALIDARG even with valid cbSize.
        UINT32 sz316 = DWM_TIMING_SIZE_316;
        memcpy(p, &sz316, sizeof(sz316));
        BYTE snap_hwnd[sizeof(raw)];
        memcpy(snap_hwnd, raw, sizeof(raw));
        CHECK(pTimingEx(win_dest, p) == E_INVALIDARG);
        CHECK(memcmp(raw, snap_hwnd, sizeof(raw)) == 0);

        // 292-byte standard record on unaligned buffer.
        UINT32 sz292 = DWM_TIMING_SIZE_292;
        memcpy(p, &sz292, sizeof(sz292));
        CHECK(pTimingEx(NULL, p) == S_OK);
        CHECK(raw[0] == 0xa5 && raw[1 + DWM_TIMING_SIZE_292] == 0xa5);

        DwmTimingInfoLocal t292;
        memcpy(&t292, p, sizeof(t292));
        CHECK(t292.cbSize == DWM_TIMING_SIZE_292);
        CHECK(t292.rateRefresh.uiNumerator > 0 && t292.rateRefresh.uiDenominator > 0);
        CHECK(t292.rateCompose.uiNumerator == t292.rateRefresh.uiNumerator);
        CHECK(t292.rateCompose.uiDenominator == t292.rateRefresh.uiDenominator);
        CHECK(t292.qpcRefreshPeriod > 0);
        CHECK((t292.qpcVBlank % t292.qpcRefreshPeriod) == 0);
        // Zero synthetic frame/telemetry counters after qpcVBlank (offset 36..292).
        CHECK(all_zero((const BYTE *)&t292 + offsetof(DwmTimingInfoLocal, cRefresh),
                       sizeof(DwmTimingInfoLocal) - offsetof(DwmTimingInfoLocal, cRefresh)));

        // 316-byte extended record on unaligned buffer.
        memset(raw, 0xa5, sizeof(raw));
        memcpy(p, &sz316, sizeof(sz316));
        CHECK(pTimingEx(NULL, p) == S_OK);
        CHECK(raw[0] == 0xa5 && raw[1 + DWM_TIMING_SIZE_316] == 0xa5);

        DwmTimingInfoExLocal t316;
        memcpy(&t316, p, sizeof(t316));
        CHECK(t316.base.cbSize == DWM_TIMING_SIZE_316);
        CHECK(t316.base.rateRefresh.uiNumerator == t292.rateRefresh.uiNumerator);
        CHECK(t316.base.rateRefresh.uiDenominator == t292.rateRefresh.uiDenominator);
        CHECK(t316.base.qpcRefreshPeriod == t292.qpcRefreshPeriod);
        CHECK(all_zero((const BYTE *)&t316.base + offsetof(DwmTimingInfoLocal, cRefresh),
                       sizeof(DwmTimingInfoLocal) - offsetof(DwmTimingInfoLocal, cRefresh)));
        CHECK(all_zero(t316.extra, sizeof(t316.extra)));

        // Cross-check refresh clock against public DwmGetCompositionTimingInfo.
        DwmTimingInfoLocal tpub;
        memset(&tpub, 0, sizeof(tpub));
        tpub.cbSize = DWM_TIMING_SIZE_292;
        CHECK(pTimingPub(NULL, &tpub) == S_OK);
        CHECK(tpub.rateRefresh.uiNumerator == t292.rateRefresh.uiNumerator);
        CHECK(tpub.rateRefresh.uiDenominator == t292.rateRefresh.uiDenominator);
        CHECK(tpub.qpcRefreshPeriod == t292.qpcRefreshPeriod);
        CHECK(GetLastError() == sentinel_err);
    }

    // 4. #136 (DwmpAllocateSecurityDescriptor) & #137 (DwmpFreeSecurityDescriptor).
    {
        BYTE raw[16];
        memset(raw, 0x6d, sizeof(raw));
        BYTE snap[sizeof(raw)];
        memcpy(snap, raw, sizeof(raw));
        void **p_sd_out = (void **)(void *)(raw + 1);

        SetLastError(sentinel_err);
        CHECK(pAllocSdName(NULL, 0x001f0001u) == E_INVALIDARG);
        CHECK(pAllocSdOrd((void **)(uintptr_t)0x100u, 0x001f0001u) == E_INVALIDARG);
        CHECK(memcmp(raw, snap, sizeof(raw)) == 0);
        CHECK(pFreeSdName(NULL) == TRUE);
        CHECK(pFreeSdOrd((void *)(uintptr_t)0x1234u) == FALSE);
        CHECK(GetLastError() == sentinel_err);

        const DWORD access_mask = 0x001f0003u;
        CHECK(pAllocSdOrd(p_sd_out, access_mask) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        CHECK(raw[0] == 0x6d && raw[1 + sizeof(void *)] == 0x6d);

        void *sd = NULL;
        memcpy(&sd, p_sd_out, sizeof(sd));
        CHECK(sd != NULL);
        CHECK(pIsValidSd(sd) == TRUE);

        BOOL present = FALSE, defaulted = TRUE;
        void *dacl = NULL;
        CHECK(pGetDacl(sd, &present, &dacl, &defaulted) == TRUE);
        CHECK(present == TRUE && defaulted == FALSE);
        CHECK(dacl == (void *)((BYTE *)sd + 0x28));

        void *ace_ptr = NULL;
        CHECK(pGetAce(dacl, 0, &ace_ptr) == TRUE && ace_ptr != NULL);
        const BYTE *ace = (const BYTE *)ace_ptr;
        CHECK(ace[0] == 0 && ace[1] == 0);
        DWORD got_mask = 0;
        memcpy(&got_mask, ace + 4, sizeof(got_mask));
        CHECK(got_mask == access_mask);

        DWORD session_id = 0xffffffffu;
        CHECK(pPidToSid(GetCurrentProcessId(), &session_id) == TRUE);
        const BYTE nt_auth[6] = { 0, 0, 0, 0, 0, 5 };
        void *expected_sid = NULL;
        CHECK(pAllocSid(nt_auth, 3, SECURITY_WINDOW_MANAGER_BASE_RID_LOCAL, 0,
                        session_id, 0, 0, 0, 0, 0, &expected_sid) == TRUE);
        CHECK(pEqualSid(ace + 8, expected_sid) == TRUE);
        pFreeSid(expected_sid);

        void *extra_ace = NULL;
        CHECK(pGetAce(dacl, 1, &extra_ace) == FALSE);

        SetLastError(sentinel_err);
        CHECK(pFreeSdOrd(sd) == TRUE);
        CHECK(GetLastError() == sentinel_err);
    }

    CHECK(pDestroyWin(win_child));
    CHECK(pDestroyWin(win_src));
    CHECK(pDestroyWin(win_dest));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(dwm));

    puts("PASS zero_dwmapi_retail");
    return 0;
}
