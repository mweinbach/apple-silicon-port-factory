// Verified Win64 dynamic guest test for dwmapi.dll live HWND, desktop thumbnail,
// QPC animation clock, colorization/policy, and touch-tether exports (dwm132.rs):
// - #107 DwmpGetGlobalState (ordinal-only)
// - #142 DwmpUpdateDesktopThumbnail (ordinal-only)
// - #150 DwmpCreateAnimationClock (ordinal-only)
// - #151 DwmpBeginAnimationClock (ordinal-only)
// - #152 DwmpEndAnimationClock (ordinal-only)
// - #153 DwmpGetAnimationClockTime (ordinal-only)
// - #154 DwmpSetAnimationClockTime (ordinal-only)
// - #156 DwmTetherTextContact (named + ordinal 156)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

#define ERROR_NOT_FOUND_HR     ((HRESULT)0x80070490L)
#define ERROR_INVALID_STATE_HR ((HRESULT)0x8007139FL)

#define DWM_GLOBAL_STATE_SIZE                 16u
#define DWM_GLOBAL_STATE_TRANSPARENCY         1u
#define DWM_GLOBAL_STATE_COLORIZATION_POLICY  2u
#define DWM_DESKTOP_THUMBNAIL_REMOVE          0x00200000u
#define DWMWA_CLOAK_LOCAL                     13u

#define PW_CLIENTONLY_LOCAL        1u
#define TOUCH_FEEDBACK_NONE_LOCAL  3u
#define PT_TOUCH_LOCAL             2u
#define TOUCH_MASK_CONTACTAREA_LOC 1u
#define POINTER_FLAG_DOWN_LOC      0x00010006u
#define POINTER_FLAG_UP_LOC        0x00040000u
#define WM_POINTERDOWN_LOCAL       0x0246u
#define WM_POINTERUP_LOCAL         0x0247u

typedef struct {
    UINT32 cbSize;
    UINT32 dwFlags;
    BOOL fTransparency;
    BOOL fColorizationAllowed;
} DwmGlobalStateLocal;
_Static_assert(sizeof(DwmGlobalStateLocal) == 16, "DwmGlobalStateLocal must be 16 bytes");

typedef struct {
    UINT32 pointerType;
    UINT32 pointerId;
    UINT32 frameId;
    UINT32 pointerFlags;
    HANDLE sourceDevice;
    HWND hwndTarget;
    POINT ptPixelLocation;
    POINT ptHimetricLocation;
    POINT ptPixelLocationRaw;
    POINT ptHimetricLocationRaw;
    DWORD dwTime;
    UINT32 historyCount;
    INT32 InputData;
    DWORD dwKeyStates;
    UINT64 PerformanceCount;
    INT32 ButtonChangeType;
    UINT32 padding;
} PointerInfoLocal;
_Static_assert(sizeof(PointerInfoLocal) == 96, "PointerInfoLocal must be 96 bytes");

typedef struct {
    PointerInfoLocal pointerInfo;
    UINT32 touchFlags;
    UINT32 touchMask;
    RECT rcContact;
    RECT rcContactRaw;
    UINT32 orientation;
    UINT32 pressure;
} PointerTouchInfoLocal;
_Static_assert(sizeof(PointerTouchInfoLocal) == 144, "PointerTouchInfoLocal must be 144 bytes");

typedef HRESULT (WINAPI *PFN_DwmpGetGlobalState)(void *);
typedef HRESULT (WINAPI *PFN_DwmpGetColorizationParameters)(UINT32 *);
typedef HRESULT (WINAPI *PFN_DwmpSetColorizationParameters)(const UINT32 *, BOOL);
typedef HRESULT (WINAPI *PFN_DwmpUpdateDesktopThumbnail)(HWND, const RECT *, const RECT *, BYTE, DWORD);
typedef HRESULT (WINAPI *PFN_DwmpCreateAnimationClock)(const BYTE *, DWORD);
typedef HRESULT (WINAPI *PFN_DwmpBeginAnimationClock)(const BYTE *, DWORD);
typedef HRESULT (WINAPI *PFN_DwmpEndAnimationClock)(const BYTE *);
typedef HRESULT (WINAPI *PFN_DwmpGetAnimationClockTime)(const BYTE *, UINT32, INT64 *);
typedef HRESULT (WINAPI *PFN_DwmpSetAnimationClockTime)(const BYTE *, UINT32, const INT64 *);
typedef HRESULT (WINAPI *PFN_DwmTetherTextContact)(DWORD, BOOL, POINT, DWORD);
typedef HRESULT (WINAPI *PFN_DwmSetWindowAttribute)(HWND, DWORD, const void *, DWORD);

typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef ATOM (WINAPI *PFN_RegisterClassW)(const WNDCLASSW *);
typedef BOOL (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *PFN_DestroyWindow)(HWND);
typedef HWND (WINAPI *PFN_GetDesktopWindow)(void);
typedef HDC (WINAPI *PFN_GetWindowDC)(HWND);
typedef int (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef BOOL (WINAPI *PFN_PrintWindow)(HWND, HDC, UINT);
typedef BOOL (WINAPI *PFN_InitializeTouchInjection)(UINT32, DWORD);
typedef BOOL (WINAPI *PFN_InjectTouchInput)(UINT32, const void *);
typedef BOOL (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);

typedef HDC (WINAPI *PFN_CreateCompatibleDC)(HDC);
typedef BOOL (WINAPI *PFN_DeleteDC)(HDC);
typedef HBITMAP (WINAPI *PFN_CreateDIBSection)(HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL (WINAPI *PFN_DeleteObject)(HGDIOBJ);
typedef COLORREF (WINAPI *PFN_SetPixel)(HDC, int, int, COLORREF);
typedef COLORREF (WINAPI *PFN_GetPixel)(HDC, int, int);

typedef LONG (WINAPI *PFN_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *PFN_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *PFN_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *PFN_RegCloseKey)(HKEY);

static PFN_DefWindowProcW g_defproc = NULL;

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_NCHITTEST) return HTCLIENT;
    if (msg == WM_ERASEBKGND) return 1;
    return g_defproc(hwnd, msg, wp, lp);
}

typedef struct {
    PFN_DwmpBeginAnimationClock pBegin;
    PFN_DwmpEndAnimationClock pEnd;
    HANDLE start_event;
    const BYTE *guid;
    int failed;
} ClockRaceCtx;

static DWORD WINAPI clock_race_worker(LPVOID param) {
    ClockRaceCtx *ctx = (ClockRaceCtx *)param;
    if (WaitForSingleObject(ctx->start_event, 5000u) != WAIT_OBJECT_0) {
        ctx->failed = 1;
        return 1;
    }
    for (int i = 0; i < 32; ++i) {
        if (ctx->pBegin(ctx->guid, 100u) != S_OK) {
            ctx->failed = 2;
            return 1;
        }
        if (ctx->pEnd(ctx->guid) != S_OK) {
            ctx->failed = 3;
            return 1;
        }
    }
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE g32 = LoadLibraryW(L"gdi32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 && dwm && u32 && g32 && adv);
    CHECK(is_port_builtin(k32) && is_port_builtin(dwm) && is_port_builtin(u32)
          && is_port_builtin(g32) && is_port_builtin(adv));

    // Scoped first probe: resolve and exercise #107 before invoking any other new API.
    PFN_DwmpGetGlobalState pGetGlobalState =
        (PFN_DwmpGetGlobalState)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(107));
    CHECK(pGetGlobalState != NULL);
    CHECK(GetProcAddress(dwm, "DwmpGetGlobalState") == NULL);
    CHECK(pGetGlobalState(NULL) == E_INVALIDARG);

    // Resolve remaining new exports and verify ordinal-only vs named+ordinal visibility.
    PFN_DwmpUpdateDesktopThumbnail pUpdateDesktopThumb =
        (PFN_DwmpUpdateDesktopThumbnail)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(142));
    PFN_DwmpCreateAnimationClock pCreateClock =
        (PFN_DwmpCreateAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(150));
    PFN_DwmpBeginAnimationClock pBeginClock =
        (PFN_DwmpBeginAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(151));
    PFN_DwmpEndAnimationClock pEndClock =
        (PFN_DwmpEndAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(152));
    PFN_DwmpGetAnimationClockTime pGetClockTime =
        (PFN_DwmpGetAnimationClockTime)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(153));
    PFN_DwmpSetAnimationClockTime pSetClockTime =
        (PFN_DwmpSetAnimationClockTime)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(154));
    PFN_DwmTetherTextContact pTetherName =
        (PFN_DwmTetherTextContact)(void *)GetProcAddress(dwm, "DwmTetherTextContact");
    PFN_DwmTetherTextContact pTetherOrd =
        (PFN_DwmTetherTextContact)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(156));
    CHECK(pUpdateDesktopThumb && pCreateClock && pBeginClock && pEndClock
          && pGetClockTime && pSetClockTime);
    CHECK(pTetherName && pTetherName == pTetherOrd);

    CHECK(GetProcAddress(dwm, "DwmpUpdateDesktopThumbnail") == NULL);
    CHECK(GetProcAddress(dwm, "DwmpCreateAnimationClock") == NULL);
    CHECK(GetProcAddress(dwm, "DwmpBeginAnimationClock") == NULL);
    CHECK(GetProcAddress(dwm, "DwmpEndAnimationClock") == NULL);
    CHECK(GetProcAddress(dwm, "DwmpGetAnimationClockTime") == NULL);
    CHECK(GetProcAddress(dwm, "DwmpSetAnimationClockTime") == NULL);

    PFN_DwmpGetColorizationParameters pGetColorParams =
        (PFN_DwmpGetColorizationParameters)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(127));
    PFN_DwmpSetColorizationParameters pSetColorParams =
        (PFN_DwmpSetColorizationParameters)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(131));
    PFN_DwmSetWindowAttribute pSetWinAttr =
        (PFN_DwmSetWindowAttribute)(void *)GetProcAddress(dwm, "DwmSetWindowAttribute");
    CHECK(pGetColorParams && pSetColorParams && pSetWinAttr);

    g_defproc = (PFN_DefWindowProcW)(void *)GetProcAddress(u32, "DefWindowProcW");
    PFN_RegisterClassW pRegisterClassW =
        (PFN_RegisterClassW)(void *)GetProcAddress(u32, "RegisterClassW");
    PFN_UnregisterClassW pUnregisterClassW =
        (PFN_UnregisterClassW)(void *)GetProcAddress(u32, "UnregisterClassW");
    PFN_CreateWindowExW pCreateWindowExW =
        (PFN_CreateWindowExW)(void *)GetProcAddress(u32, "CreateWindowExW");
    PFN_DestroyWindow pDestroyWindow =
        (PFN_DestroyWindow)(void *)GetProcAddress(u32, "DestroyWindow");
    PFN_GetDesktopWindow pGetDesktopWindow =
        (PFN_GetDesktopWindow)(void *)GetProcAddress(u32, "GetDesktopWindow");
    PFN_GetWindowDC pGetWindowDC =
        (PFN_GetWindowDC)(void *)GetProcAddress(u32, "GetWindowDC");
    PFN_ReleaseDC pReleaseDC =
        (PFN_ReleaseDC)(void *)GetProcAddress(u32, "ReleaseDC");
    PFN_PrintWindow pPrintWindow =
        (PFN_PrintWindow)(void *)GetProcAddress(u32, "PrintWindow");
    PFN_InitializeTouchInjection pInitTouch =
        (PFN_InitializeTouchInjection)(void *)GetProcAddress(u32, "InitializeTouchInjection");
    PFN_InjectTouchInput pInjectTouch =
        (PFN_InjectTouchInput)(void *)GetProcAddress(u32, "InjectTouchInput");
    PFN_PeekMessageW pPeekMessageW =
        (PFN_PeekMessageW)(void *)GetProcAddress(u32, "PeekMessageW");
    CHECK(g_defproc && pRegisterClassW && pUnregisterClassW && pCreateWindowExW
          && pDestroyWindow && pGetDesktopWindow && pGetWindowDC && pReleaseDC
          && pPrintWindow && pInitTouch && pInjectTouch && pPeekMessageW);

    PFN_CreateCompatibleDC pCreateCompatibleDC =
        (PFN_CreateCompatibleDC)(void *)GetProcAddress(g32, "CreateCompatibleDC");
    PFN_DeleteDC pDeleteDC =
        (PFN_DeleteDC)(void *)GetProcAddress(g32, "DeleteDC");
    PFN_CreateDIBSection pCreateDIBSection =
        (PFN_CreateDIBSection)(void *)GetProcAddress(g32, "CreateDIBSection");
    PFN_SelectObject pSelectObject =
        (PFN_SelectObject)(void *)GetProcAddress(g32, "SelectObject");
    PFN_DeleteObject pDeleteObject =
        (PFN_DeleteObject)(void *)GetProcAddress(g32, "DeleteObject");
    PFN_SetPixel pSetPixel =
        (PFN_SetPixel)(void *)GetProcAddress(g32, "SetPixel");
    PFN_GetPixel pGetPixel =
        (PFN_GetPixel)(void *)GetProcAddress(g32, "GetPixel");
    CHECK(pCreateCompatibleDC && pDeleteDC && pCreateDIBSection && pSelectObject
          && pDeleteObject && pSetPixel && pGetPixel);

    PFN_RegCreateKeyExW pRegCreateKeyExW =
        (PFN_RegCreateKeyExW)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    PFN_RegSetValueExW pRegSetValueExW =
        (PFN_RegSetValueExW)(void *)GetProcAddress(adv, "RegSetValueExW");
    PFN_RegDeleteValueW pRegDeleteValueW =
        (PFN_RegDeleteValueW)(void *)GetProcAddress(adv, "RegDeleteValueW");
    PFN_RegCloseKey pRegCloseKey =
        (PFN_RegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(pRegCreateKeyExW && pRegSetValueExW && pRegDeleteValueW && pRegCloseKey);

    // Allocate guard-page and read-only memory fixtures (16 KiB ARM64 page stride).
    BYTE *guard_pair = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DwmGlobalStateLocal ro_state = { DWM_GLOBAL_STATE_SIZE, 3u, 0, 0 };
    memcpy(ro_page, &ro_state, sizeof(ro_state));
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // =========================================================================
    // 1. #107 DwmpGetGlobalState: validation, guard pages, unaligned buffers,
    //    live colorization toggle (#131), and live HKCU policy toggle.
    // =========================================================================
    {
        const DWORD sentinel_err = 0x13200107u;
        SetLastError(sentinel_err);

        CHECK(pGetGlobalState((void *)(uintptr_t)0x100u) == E_INVALIDARG);
        CHECK(pGetGlobalState(guard_pair + PAGE_STRIDE) == E_INVALIDARG);
        CHECK(pGetGlobalState(guard_pair + PAGE_STRIDE - 8u) == E_INVALIDARG);
        CHECK(pGetGlobalState(ro_page) == E_INVALIDARG);

        BYTE raw[20];
        memset(raw, 0x5au, sizeof(raw));
        BYTE *odd = raw + 1;

        const UINT32 bad_sizes[] = { 0u, 4u, 15u, 17u, 0xffffffffu };
        for (size_t i = 0; i < sizeof(bad_sizes) / sizeof(bad_sizes[0]); ++i) {
            DwmGlobalStateLocal st = { bad_sizes[i], 3u, 0x77, 0x88 };
            memcpy(odd, &st, sizeof(st));
            BYTE snap[sizeof(raw)];
            memcpy(snap, raw, sizeof(raw));
            CHECK(pGetGlobalState(odd) == E_INVALIDARG);
            CHECK(memcmp(raw, snap, sizeof(raw)) == 0);
        }
        CHECK(GetLastError() == sentinel_err);

        UINT32 saved_params[7] = { 0 };
        CHECK(pGetColorParams(saved_params) == S_OK);

        // Transparent (ColorizationOpaqueBlend == 0) -> fTransparency == TRUE.
        UINT32 transparent[7] = { 0x80112233u, 0x80112233u, 50u, 0u, 0u, 0u, 0u };
        CHECK(pSetColorParams(transparent, FALSE) == S_OK);
        DwmGlobalStateLocal st = {
            DWM_GLOBAL_STATE_SIZE, DWM_GLOBAL_STATE_TRANSPARENCY, 0x55, 0x66
        };
        memcpy(odd, &st, sizeof(st));
        CHECK(pGetGlobalState(odd) == S_OK);
        memcpy(&st, odd, sizeof(st));
        CHECK(st.fTransparency == TRUE && st.fColorizationAllowed == 0x66);
        CHECK(raw[0] == 0x5au && raw[17] == 0x5au);

        // Opaque (ColorizationOpaqueBlend == 1) -> fTransparency == FALSE.
        UINT32 opaque[7] = { 0xff112233u, 0xff112233u, 50u, 0u, 0u, 0u, 1u };
        CHECK(pSetColorParams(opaque, FALSE) == S_OK);
        st.cbSize = DWM_GLOBAL_STATE_SIZE;
        st.dwFlags = DWM_GLOBAL_STATE_TRANSPARENCY | DWM_GLOBAL_STATE_COLORIZATION_POLICY;
        st.fTransparency = 0x55;
        st.fColorizationAllowed = 0x66;
        memcpy(odd, &st, sizeof(st));
        CHECK(pGetGlobalState(odd) == S_OK);
        memcpy(&st, odd, sizeof(st));
        CHECK(st.fTransparency == FALSE && st.fColorizationAllowed == TRUE);

        // Zero selector preserves both output fields untouched.
        st.cbSize = DWM_GLOBAL_STATE_SIZE;
        st.dwFlags = 0u;
        st.fTransparency = 0x11;
        st.fColorizationAllowed = 0x22;
        memcpy(odd, &st, sizeof(st));
        CHECK(pGetGlobalState(odd) == S_OK);
        memcpy(&st, odd, sizeof(st));
        CHECK(st.fTransparency == 0x11 && st.fColorizationAllowed == 0x22);

        // Live HKCU DWM policy key flips fColorizationAllowed to FALSE.
        HKEY key = NULL;
        DWORD disp = 0;
        CHECK(pRegCreateKeyExW(
            HKEY_CURRENT_USER,
            L"Software\\Policies\\Microsoft\\Windows\\DWM",
            0, NULL, 0, KEY_ALL_ACCESS, NULL, &key, &disp) == ERROR_SUCCESS);
        DWORD one = 1u;
        CHECK(pRegSetValueExW(
            key, L"DisallowColorizationColorChanges", 0, REG_DWORD,
            (const BYTE *)&one, sizeof(one)) == ERROR_SUCCESS);

        st.cbSize = DWM_GLOBAL_STATE_SIZE;
        st.dwFlags = DWM_GLOBAL_STATE_COLORIZATION_POLICY;
        st.fTransparency = 0x44;
        st.fColorizationAllowed = 0x99;
        memcpy(odd, &st, sizeof(st));
        SetLastError(sentinel_err);
        CHECK(pGetGlobalState(odd) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        memcpy(&st, odd, sizeof(st));
        CHECK(st.fTransparency == 0x44 && st.fColorizationAllowed == FALSE);

        CHECK(pRegDeleteValueW(key, L"DisallowColorizationColorChanges") == ERROR_SUCCESS);
        CHECK(pRegCloseKey(key) == ERROR_SUCCESS);

        st.dwFlags = DWM_GLOBAL_STATE_COLORIZATION_POLICY;
        st.fColorizationAllowed = 0x99;
        memcpy(odd, &st, sizeof(st));
        SetLastError(sentinel_err);
        CHECK(pGetGlobalState(odd) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        memcpy(&st, odd, sizeof(st));
        CHECK(st.fColorizationAllowed == TRUE);

        CHECK(pSetColorParams(saved_params, FALSE) == S_OK);
    }

    // Register a headless test window class for sections 2 & 4.
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroDwm132Class";
    CHECK(pRegisterClassW(&wc) != 0);

    // =========================================================================
    // 2. #142 DwmpUpdateDesktopThumbnail: validation, guard pages, unaligned
    //    RECTs, live PrintWindow compositing, DWMWA_CLOAK, and remove flag.
    // =========================================================================
    {
        const DWORD sentinel_err = 0x13200142u;
        HWND win_dest = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            200, 200, 40, 40, NULL, NULL, wc.hInstance, NULL);
        HWND win_src = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            10, 10, 20, 20, NULL, NULL, wc.hInstance, NULL);
        HWND win_child = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_CHILD | WS_VISIBLE,
            2, 2, 10, 10, win_dest, NULL, wc.hInstance, NULL);
        HWND desktop = pGetDesktopWindow();
        CHECK(win_dest && win_src && win_child && desktop);

        RECT valid_src = { 0, 0, 40, 40 };
        RECT valid_dst = { 0, 0, 20, 20 };
        RECT empty_rc = { 10, 10, 10, 20 };
        RECT off_monitor = { -50000, -50000, -49980, -49980 };

        SetLastError(sentinel_err);
        CHECK(pUpdateDesktopThumb(win_dest, NULL, &valid_src, 255, 0) == E_INVALIDARG);
        CHECK(pUpdateDesktopThumb(win_dest, &valid_dst, NULL, 255, 0) == E_INVALIDARG);
        CHECK(pUpdateDesktopThumb(
            win_dest, (const RECT *)(void *)(guard_pair + PAGE_STRIDE - 8u),
            &valid_src, 255, 0) == E_INVALIDARG);
        CHECK(pUpdateDesktopThumb(
            win_dest, &valid_dst,
            (const RECT *)(void *)(guard_pair + PAGE_STRIDE - 8u),
            255, 0) == E_INVALIDARG);
        CHECK(pUpdateDesktopThumb((HWND)(uintptr_t)0xdeadbeefu, &valid_dst, &valid_src, 255, 0)
              == E_HANDLE);
        CHECK(pUpdateDesktopThumb(desktop, &valid_dst, &valid_src, 255, 0) == E_HANDLE);
        CHECK(pUpdateDesktopThumb(win_child, &valid_dst, &valid_src, 255, 0) == E_HANDLE);
        CHECK(pUpdateDesktopThumb(win_dest, &empty_rc, &valid_src, 255, 0) == E_INVALIDARG);
        CHECK(pUpdateDesktopThumb(win_dest, &valid_dst, &empty_rc, 255, 0) == E_INVALIDARG);
        CHECK(pUpdateDesktopThumb(win_dest, &valid_dst, &off_monitor, 255, 0) == E_INVALIDARG);
        CHECK(pUpdateDesktopThumb(NULL, &valid_dst, &off_monitor, 255, 0) == E_INVALIDARG);
        CHECK(pUpdateDesktopThumb(NULL, &valid_dst, &valid_src, 255, 0) == S_OK);
        CHECK(GetLastError() == sentinel_err);

        // Paint solid color into win_src (screen 10..30, 10..30 -> dest 5..15, 5..15).
        HDC src_dc = pGetWindowDC(win_src);
        CHECK(src_dc != NULL);
        const COLORREF paint = RGB(204, 136, 68);
        for (int y = 0; y < 20; ++y) {
            for (int x = 0; x < 20; ++x) {
                pSetPixel(src_dc, x, y, paint);
            }
        }
        pReleaseDC(win_src, src_dc);

        // Attach via odd-aligned RECT buffers with guard bytes.
        BYTE raw_rc[40];
        memset(raw_rc, 0x3cu, sizeof(raw_rc));
        memcpy(raw_rc + 1, &valid_dst, sizeof(RECT));
        memcpy(raw_rc + 19, &valid_src, sizeof(RECT));
        const RECT *p_dst = (const RECT *)(void *)(raw_rc + 1);
        const RECT *p_src = (const RECT *)(void *)(raw_rc + 19);
        SetLastError(sentinel_err);
        CHECK(pUpdateDesktopThumb(win_dest, p_dst, p_src, 255, 0) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        CHECK(raw_rc[0] == 0x3cu && raw_rc[17] == 0x3cu
              && raw_rc[18] == 0x3cu && raw_rc[35] == 0x3cu);

        HDC dc = pCreateCompatibleDC(NULL);
        BITMAPINFO bmi;
        memset(&bmi, 0, sizeof(bmi));
        bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biWidth = 40;
        bmi.bmiHeader.biHeight = -40;
        void *bits = NULL;
        HBITMAP dib = pCreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &bits, NULL, 0);
        CHECK(dc && dib && bits);
        HGDIOBJ old = pSelectObject(dc, dib);

        memset(bits, 0, 40u * 40u * 4u);
        CHECK(pPrintWindow(win_dest, dc, PW_CLIENTONLY_LOCAL));
        CHECK(pGetPixel(dc, 10, 10) == paint);
        CHECK(pGetPixel(dc, 1, 1) == 0);

        // Cloaking win_src hides it from the desktop thumbnail.
        DWORD one = 1u, zero = 0u;
        CHECK(pSetWinAttr(win_src, DWMWA_CLOAK_LOCAL, &one, sizeof(one)) == S_OK);
        memset(bits, 0, 40u * 40u * 4u);
        CHECK(pPrintWindow(win_dest, dc, PW_CLIENTONLY_LOCAL));
        CHECK(pGetPixel(dc, 10, 10) == 0);

        CHECK(pSetWinAttr(win_src, DWMWA_CLOAK_LOCAL, &zero, sizeof(zero)) == S_OK);
        memset(bits, 0, 40u * 40u * 4u);
        CHECK(pPrintWindow(win_dest, dc, PW_CLIENTONLY_LOCAL));
        CHECK(pGetPixel(dc, 10, 10) == paint);

        // Remove flag (0x00200000) detaches the desktop thumbnail.
        SetLastError(sentinel_err);
        CHECK(pUpdateDesktopThumb(win_dest, p_dst, p_src, 0, DWM_DESKTOP_THUMBNAIL_REMOVE) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        memset(bits, 0, 40u * 40u * 4u);
        CHECK(pPrintWindow(win_dest, dc, PW_CLIENTONLY_LOCAL));
        CHECK(pGetPixel(dc, 10, 10) == 0);

        CHECK(pSelectObject(dc, old) != NULL);
        CHECK(pDeleteObject(dib));
        CHECK(pDeleteDC(dc));
        CHECK(pDestroyWindow(win_child));
        CHECK(pDestroyWindow(win_src));
        CHECK(pDestroyWindow(win_dest));
    }

    // =========================================================================
    // 3. #150-#154 Animation clocks: QPC bounds, state machine, guard pages,
    //    unaligned buffers, Reset/INFINITE transitions, and 4-thread race check.
    // =========================================================================
    {
        const DWORD sentinel_err = 0x13200150u;
        LARGE_INTEGER freq;
        CHECK(QueryPerformanceFrequency(&freq) && freq.QuadPart > 0);

        BYTE null_guid[16];
        memset(null_guid, 0, sizeof(null_guid));

        BYTE g1_buf[20];
        memset(g1_buf, 0x6du, sizeof(g1_buf));
        const BYTE guid1[16] = {
            0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98,
            0xa9, 0xba, 0xcb, 0xdc, 0xed, 0xfe, 0x0f, 0x32
        };
        memcpy(g1_buf + 1, guid1, 16);
        const BYTE *g1 = g1_buf + 1;

        BYTE out_buf[12];
        memset(out_buf, 0x4eu, sizeof(out_buf));
        INT64 sentinel_t = (INT64)0x1122334455667788LL;
        memcpy(out_buf + 1, &sentinel_t, sizeof(sentinel_t));
        BYTE out_snap[sizeof(out_buf)];
        memcpy(out_snap, out_buf, sizeof(out_buf));
        INT64 *odd_out = (INT64 *)(void *)(out_buf + 1);

        SetLastError(sentinel_err);

        // Negative & guard-page checks.
        CHECK(pCreateClock(NULL, 100u) == E_INVALIDARG);
        CHECK(pCreateClock(null_guid, 100u) == E_INVALIDARG);
        CHECK(pCreateClock(guard_pair + PAGE_STRIDE - 8u, 100u) == E_INVALIDARG);
        CHECK(pCreateClock(g1, 10001u) == E_INVALIDARG);
        CHECK(pCreateClock(g1, 0xfffffffeu) == E_INVALIDARG);
        CHECK(pBeginClock(NULL, 100u) == E_INVALIDARG);
        CHECK(pBeginClock(g1, 100u) == ERROR_NOT_FOUND_HR);
        CHECK(pEndClock(NULL) == E_INVALIDARG);
        CHECK(pEndClock(g1) == ERROR_NOT_FOUND_HR);
        CHECK(pGetClockTime(g1, 0u, NULL) == E_INVALIDARG);
        CHECK(pGetClockTime(g1, 0u, (INT64 *)(void *)ro_page) == E_INVALIDARG);
        CHECK(pGetClockTime(g1, 0u, (INT64 *)(void *)(guard_pair + PAGE_STRIDE - 4u))
              == E_INVALIDARG);
        CHECK(pGetClockTime(g1, 0u, odd_out) == ERROR_NOT_FOUND_HR);
        CHECK(memcmp(out_buf, out_snap, sizeof(out_buf)) == 0);
        CHECK(pSetClockTime(g1, 0u, (const INT64 *)(void *)(guard_pair + PAGE_STRIDE - 4u))
              == E_INVALIDARG);
        CHECK(pSetClockTime(g1, 0u, NULL) == ERROR_NOT_FOUND_HR);

        // Create -> nested Begin/End -> Started with live QPC timestamp.
        CHECK(pCreateClock(g1, 500u) == S_OK);
        CHECK(pCreateClock(g1, 500u) == ERROR_INVALID_STATE_HR);
        CHECK(pEndClock(g1) == ERROR_INVALID_STATE_HR);
        CHECK(pBeginClock(g1, 10001u) == E_INVALIDARG);
        CHECK(pBeginClock(g1, 200u) == S_OK);
        CHECK(pBeginClock(g1, 400u) == S_OK);
        CHECK(pEndClock(g1) == S_OK);
        CHECK(pGetClockTime(g1, 0u, odd_out) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(out_buf, out_snap, sizeof(out_buf)) == 0);

        LARGE_INTEGER qpc_before, qpc_after;
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEndClock(g1) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));

        CHECK(pGetClockTime(g1, 0u, odd_out) == S_OK);
        INT64 got_start = 0;
        memcpy(&got_start, odd_out, sizeof(got_start));
        CHECK(got_start >= qpc_before.QuadPart && got_start <= qpc_after.QuadPart);
        CHECK(out_buf[0] == 0x4eu && out_buf[9] == 0x4eu);
        CHECK(pGetClockTime(g1, 1u, odd_out) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(g1, 2u, odd_out) == E_INVALIDARG);
        CHECK(pBeginClock(g1, 100u) == ERROR_INVALID_STATE_HR);

        // SetTime +/-5000ms QPC window & cancel transition.
        LARGE_INTEGER qpc_now;
        CHECK(QueryPerformanceCounter(&qpc_now));
        INT64 too_far = qpc_now.QuadPart + freq.QuadPart * 6LL;
        CHECK(pSetClockTime(g1, 1u, &too_far) == E_INVALIDARG);
        INT64 cancel_req = qpc_now.QuadPart + freq.QuadPart / 2LL;
        CHECK(pSetClockTime(g1, 1u, &cancel_req) == S_OK);
        CHECK(pGetClockTime(g1, 1u, odd_out) == S_OK);
        INT64 got_cancel = 0;
        memcpy(&got_cancel, odd_out, sizeof(got_cancel));
        CHECK(got_cancel == cancel_req);
        CHECK(pGetClockTime(g1, 0u, odd_out) == ERROR_INVALID_STATE_HR);

        // Cancelled reset -> INFINITE with Begin(0)+End stays Initialized -> finite -> SetTime(NULL).
        CHECK(pCreateClock(g1, 0xffffffffu) == S_OK);
        CHECK(pBeginClock(g1, 0u) == S_OK);
        CHECK(pEndClock(g1) == S_OK);
        CHECK(pGetClockTime(g1, 0u, odd_out) == ERROR_INVALID_STATE_HR);
        CHECK(pCreateClock(g1, 250u) == S_OK);
        CHECK(pSetClockTime(g1, 0u, NULL) == S_OK);
        CHECK(pGetClockTime(g1, 0u, odd_out) == S_OK);
        memcpy(&got_start, odd_out, sizeof(got_start));
        CHECK(got_start >= qpc_before.QuadPart);
        CHECK(pSetClockTime(g1, 1u, NULL) == S_OK);

        // Multi-thread concurrent Begin/End nesting on a live clock.
        const BYTE guid_mt[16] = {
            0xaa, 0xbb, 0xcc, 0xdd, 0x11, 0x22, 0x33, 0x44,
            0x55, 0x66, 0x77, 0x88, 0x99, 0x00, 0x13, 0x20
        };
        CHECK(pCreateClock(guid_mt, 500u) == S_OK);
        CHECK(pBeginClock(guid_mt, 500u) == S_OK);

        HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(start_ev != NULL);
        ClockRaceCtx ctx[4];
        HANDLE threads[4];
        for (int i = 0; i < 4; ++i) {
            ctx[i].pBegin = pBeginClock;
            ctx[i].pEnd = pEndClock;
            ctx[i].start_event = start_ev;
            ctx[i].guid = guid_mt;
            ctx[i].failed = 0;
            threads[i] = CreateThread(NULL, 0, clock_race_worker, &ctx[i], 0, NULL);
            CHECK(threads[i] != NULL);
        }
        CHECK(SetEvent(start_ev));
        CHECK(WaitForMultipleObjects(4u, threads, TRUE, 10000u) == WAIT_OBJECT_0);
        for (int i = 0; i < 4; ++i) {
            CHECK(ctx[i].failed == 0);
            CHECK(CloseHandle(threads[i]));
        }
        CHECK(CloseHandle(start_ev));

        // Still held open by main thread's initial Begin until final End.
        SetLastError(sentinel_err);
        CHECK(pGetClockTime(guid_mt, 0u, odd_out) == ERROR_INVALID_STATE_HR);
        CHECK(pEndClock(guid_mt) == S_OK);
        CHECK(pGetClockTime(guid_mt, 0u, odd_out) == S_OK);
        CHECK(pSetClockTime(guid_mt, 1u, NULL) == S_OK);
        CHECK(GetLastError() == sentinel_err);
    }

    // =========================================================================
    // 4. #156 DwmTetherTextContact: live touch validation, anchor compositing
    //    via PrintWindow, anchor move, disable, and POINTER_UP auto-expiry.
    // =========================================================================
    {
        const DWORD sentinel_err = 0x13200156u;
        HWND win_touch = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            40, 40, 100, 80, NULL, NULL, wc.hInstance, NULL);
        CHECK(win_touch != NULL);

        SetLastError(sentinel_err);
        POINT pt0 = { 60, 60 };
        CHECK(pTetherName(0u, TRUE, pt0, 0u) < 0);
        CHECK(pTetherOrd(1u, TRUE, pt0, 0u) < 0);
        CHECK(pTetherName(0x9999u, TRUE, pt0, 0u) < 0);
        CHECK(GetLastError() == sentinel_err);

        CHECK(pInitTouch(1u, TOUCH_FEEDBACK_NONE_LOCAL));
        PointerTouchInfoLocal touch;
        memset(&touch, 0, sizeof(touch));
        touch.pointerInfo.pointerType = PT_TOUCH_LOCAL;
        touch.pointerInfo.pointerFlags = POINTER_FLAG_DOWN_LOC;
        touch.pointerInfo.ptPixelLocation.x = 80;
        touch.pointerInfo.ptPixelLocation.y = 75;
        touch.touchMask = TOUCH_MASK_CONTACTAREA_LOC;
        touch.rcContact.left = 77;
        touch.rcContact.top = 72;
        touch.rcContact.right = 83;
        touch.rcContact.bottom = 78;
        CHECK(pInjectTouch(1u, &touch));

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(pPeekMessageW(&msg, win_touch, WM_POINTERDOWN_LOCAL, WM_POINTERDOWN_LOCAL, PM_REMOVE));
        DWORD pid = (DWORD)(msg.wParam & 0xffffu);
        CHECK(pid > 1u);

        HDC dc = pCreateCompatibleDC(NULL);
        BITMAPINFO bmi;
        memset(&bmi, 0, sizeof(bmi));
        bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biWidth = 100;
        bmi.bmiHeader.biHeight = -80;
        void *bits = NULL;
        HBITMAP dib = pCreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &bits, NULL, 0);
        CHECK(dc && dib && bits);
        HGDIOBJ old = pSelectObject(dc, dib);

        // Enable anchor at screen (65, 70) -> client (25, 30).
        SetLastError(sentinel_err);
        POINT anchor1 = { 65, 70 };
        CHECK(pTetherOrd(pid, TRUE, anchor1, 0u) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        memset(bits, 0, 100u * 80u * 4u);
        CHECK(pPrintWindow(win_touch, dc, PW_CLIENTONLY_LOCAL));
        CHECK(pGetPixel(dc, 25, 30) != 0);
        CHECK(pGetPixel(dc, 60, 40) == 0);

        // Move anchor to screen (100, 80) -> client (60, 40).
        POINT anchor2 = { 100, 80 };
        CHECK(pTetherName(pid, TRUE, anchor2, 1u) == S_OK);
        memset(bits, 0, 100u * 80u * 4u);
        CHECK(pPrintWindow(win_touch, dc, PW_CLIENTONLY_LOCAL));
        CHECK(pGetPixel(dc, 25, 30) == 0);
        CHECK(pGetPixel(dc, 60, 40) != 0);

        // Disable anchor clears visual immediately.
        CHECK(pTetherOrd(pid, FALSE, anchor2, 0u) == S_OK);
        memset(bits, 0, 100u * 80u * 4u);
        CHECK(pPrintWindow(win_touch, dc, PW_CLIENTONLY_LOCAL));
        CHECK(pGetPixel(dc, 60, 40) == 0);

        // Re-enable, lift contact (POINTER_UP), dequeue WM_POINTERUP, verify auto-expiry.
        CHECK(pTetherName(pid, TRUE, anchor2, 0u) == S_OK);
        touch.pointerInfo.pointerId = 0u;
        touch.pointerInfo.pointerFlags = POINTER_FLAG_UP_LOC;
        CHECK(pInjectTouch(1u, &touch));
        CHECK(pPeekMessageW(&msg, win_touch, WM_POINTERUP_LOCAL, WM_POINTERUP_LOCAL, PM_REMOVE));
        SetLastError(sentinel_err);
        CHECK(pTetherOrd(pid, TRUE, anchor2, 0u) == E_INVALIDARG);
        CHECK(GetLastError() == sentinel_err);
        memset(bits, 0, 100u * 80u * 4u);
        CHECK(pPrintWindow(win_touch, dc, PW_CLIENTONLY_LOCAL));
        CHECK(pGetPixel(dc, 60, 40) == 0);

        CHECK(pSelectObject(dc, old) != NULL);
        CHECK(pDeleteObject(dib));
        CHECK(pDeleteDC(dc));
        CHECK(pDestroyWindow(win_touch));
    }

    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(g32));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(dwm));

    puts("PASS zero_dwm132");
    return 0;
}
