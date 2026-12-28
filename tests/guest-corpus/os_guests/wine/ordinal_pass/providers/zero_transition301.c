// Verified Win64 dynamic guest test for Windows 10 (10.0.14393-10.0.19041/19045)
// window composition info query syscall (win32u/transition301.rs):
//   - win32u!NtUserGetWindowCompositionInfo
//
// Retail Win64/x86 evidence:
// - Windows 10 10.0.19041.1023 (win32kfull.sys 0x1fc900, _GetWindowCompositionInfo
//   0x8dfb8, IsTopLevelOrLayeredChildWindow 0x8f5cc, x86 @8 0x154cf5) and
//   10.0.14393.1480 (0x2177e0, 0xa231c), matching guest teb::OS_BUILD = 19045:
//   - 2-arg (HWND hwnd, WINDOWCOMPOSITIONINFO *info) -> BOOL; 40-byte (0x28) struct.
//   - ProbeForWrite(info, 0x28, 4) precedes ValidateHwnd: null/low/unwritable/
//     misaligned pointers fail with ERROR_NOACCESS (998) before checking hwnd.
//   - Accepts live top-level windows and live WS_EX_LAYERED child windows with a
//     live top-level ancestor; rejects invalid, desktop, message-only, destroying,
//     and non-layered child HWNDs with ERROR_INVALID_HANDLE (6).
//   - Preserves caller LastError on success; reflects live DwmSetWindowAttribute
//     and SetWindowCompositionAttribute (including WCA_ACCENT_POLICY) mutations.
// - Audited exclusions documented in win32u/transition301.rs:
//   NtUserSetCoveredWindowStates (#2542, DWM-only no-op), NtUserSetMirrorRendering
//   (legacy non-DWM SPRITESTATE only; failure-only under active DWM),
//   NtUserEnableWindowResizeOptimization (#2611, constant TRUE, no guest consumer),
//   NtUserSetWindowCompositionTransition (one-way uDWM ALPC storyboard relay).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u
#define WCI_SIZE    40u

#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef S_OK
#define S_OK ((HRESULT)0)
#endif
#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(intptr_t)-3)
#endif
#ifndef HWND_BROADCAST
#define HWND_BROADCAST ((HWND)(uintptr_t)0xFFFFu)
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif

#define T301_PW_CLIENTONLY              1u
#define T301_WM_CLOAKED_STATE_CHANGED   0x0347u

#define T301_DWMWA_NCRENDERING_POLICY           2u
#define T301_DWMWA_TRANSITIONS_FORCEDISABLED    3u
#define T301_DWMWA_ALLOW_NCPAINT                4u
#define T301_DWMWA_NONCLIENT_RTL_LAYOUT         6u
#define T301_DWMWA_FORCE_ICONIC_REPRESENTATION  7u
#define T301_DWMWA_HAS_ICONIC_BITMAP            10u
#define T301_DWMWA_DISALLOW_PEEK                11u
#define T301_DWMWA_EXCLUDED_FROM_PEEK           12u
#define T301_DWMWA_CLOAK                        13u
#define T301_DWMWA_FREEZE_REPRESENTATION        15u
#define T301_DWMWA_PASSIVE_UPDATE_MODE          16u
#define T301_DWMWA_USE_IMMERSIVE_DARK_MODE      20u

#define T301_WCA_NCRENDERING_POLICY             2u
#define T301_WCA_ACCENT_POLICY                  19u
#define T301_WCA_USEDARKMODECOLORS              26u

#define WCI_ALLOW_NCPAINT               (1u << 1)
#define WCI_NONCLIENT_RTL_LAYOUT        (1u << 2)
#define WCI_FORCE_ICONIC_REPRESENTATION (1u << 3)
#define WCI_EXCLUDED_FROM_LIVE_PREVIEW  (1u << 4)
#define WCI_HAS_ICONIC_BITMAP           (1u << 5)
#define WCI_TRANSITIONS_FORCE_DISABLED  (1u << 6)
#define WCI_DISALLOW_PEEK               (1u << 9)
#define WCI_CLOAKED_BY_APP              (1u << 10)
#define WCI_FREEZE_REPRESENTATION       (1u << 12)
#define WCI_PASSIVE_UPDATE_MODE         (1u << 15)
#define WCI_USE_DARK_MODE_COLORS        (1u << 16)

typedef struct T301_WCI {
    uint32_t flags;
    uint32_t nc_rendering_policy;
    uint32_t accent_policy[4];
    uint64_t hwnd_visual_owner;
    uint16_t frame_margin[4];
} T301_WCI;

typedef char t301_wci_size_check[(sizeof(T301_WCI) == WCI_SIZE) ? 1 : -1];

typedef struct T301_WCA_DATA {
    uint32_t selector;
    uint32_t pad0;
    const void *data;
    uint32_t bytes;
    uint32_t pad1;
} T301_WCA_DATA;

typedef char t301_wca_size_check[(sizeof(T301_WCA_DATA) == 24) ? 1 : -1];

typedef BOOL    (WINAPI *PFN_NtUserGetWindowCompositionInfo)(HWND, void *);
typedef HRESULT (WINAPI *PFN_DwmSetWindowAttribute)(HWND, DWORD, LPCVOID, DWORD);
typedef BOOL    (WINAPI *PFN_SetWindowCompositionAttribute)(HWND, const void *);
typedef BOOL    (WINAPI *PFN_RegisterCloakedNotification)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_PrintWindow)(HWND, HDC, UINT);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LONG    (WINAPI *PFN_SetWindowLongW)(HWND, int, LONG);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HDC     (WINAPI *PFN_BeginPaint)(HWND, PAINTSTRUCT *);
typedef BOOL    (WINAPI *PFN_EndPaint)(HWND, const PAINTSTRUCT *);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(MSG *, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DispatchMessageW)(const MSG *);

typedef HDC     (WINAPI *PFN_CreateCompatibleDC)(HDC);
typedef BOOL    (WINAPI *PFN_DeleteDC)(HDC);
typedef HBITMAP (WINAPI *PFN_CreateDIBSection)(HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *PFN_DeleteObject)(HGDIOBJ);
typedef COLORREF (WINAPI *PFN_GetPixel)(HDC, int, int);

static PFN_NtUserGetWindowCompositionInfo g_get_wci = NULL;
static PFN_DefWindowProcW                 g_def_wndproc = NULL;
static PFN_BeginPaint                     g_begin_paint = NULL;
static PFN_EndPaint                       g_end_paint = NULL;

static volatile unsigned g_reent_seen = 0u;
static volatile unsigned g_reent_ok = 0u;

static LRESULT CALLBACK transparent_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_ERASEBKGND) {
        return 1;
    }
    if (msg == WM_PAINT) {
        PAINTSTRUCT ps;
        memset(&ps, 0, sizeof(ps));
        g_begin_paint(hwnd, &ps);
        g_end_paint(hwnd, &ps);
        return 0;
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK reent_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    T301_WCI info;
    memset(&info, 0xEE, sizeof(info));

    if (msg == WM_NCCREATE) {
        g_reent_seen |= (1u << 0);
        SetLastError(0x301A0001u);
        if (g_get_wci(hwnd, &info) == TRUE && GetLastError() == 0x301A0001u && info.flags == 0u) {
            g_reent_ok |= (1u << 0);
        }
    } else if (msg == WM_CREATE) {
        g_reent_seen |= (1u << 1);
        SetLastError(0x301A0002u);
        if (g_get_wci(hwnd, &info) == TRUE && GetLastError() == 0x301A0002u && info.flags == 0u) {
            g_reent_ok |= (1u << 1);
        }
    } else if (msg == T301_WM_CLOAKED_STATE_CHANGED) {
        unsigned bit = (wp != 0) ? (1u << 2) : (1u << 3);
        g_reent_seen |= bit;
        SetLastError(0x301A0003u);
        if (g_get_wci(hwnd, &info) == TRUE && GetLastError() == 0x301A0003u) {
            int cloaked = (info.flags & WCI_CLOAKED_BY_APP) != 0u;
            if (cloaked == (wp != 0)) {
                g_reent_ok |= bit;
            }
        }
        return 0;
    } else if (msg == WM_DESTROY) {
        g_reent_seen |= (1u << 4);
        SetLastError(0u);
        if (g_get_wci(hwnd, &info) == FALSE && GetLastError() == ERROR_INVALID_HANDLE) {
            g_reent_ok |= (1u << 4);
        }
    } else if (msg == WM_NCDESTROY) {
        g_reent_seen |= (1u << 5);
        SetLastError(0u);
        if (g_get_wci(hwnd, &info) == FALSE && GetLastError() == ERROR_INVALID_HANDLE) {
            g_reent_ok |= (1u << 5);
        }
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

typedef struct WorkerCtx {
    HWND hwnd;
    volatile LONG ok;
} WorkerCtx;

static DWORD WINAPI query_worker(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    for (int i = 0; i < 32; ++i) {
        T301_WCI info;
        memset(&info, 0xCC, sizeof(info));
        SetLastError(0x301B0001u);
        if (g_get_wci(ctx->hwnd, &info) != TRUE) {
            return 1u;
        }
        if (GetLastError() != 0x301B0001u) {
            return 2u;
        }
        if (info.nc_rendering_policy != 2u || (info.flags & WCI_USE_DARK_MODE_COLORS) == 0u) {
            return 3u;
        }
    }
    InterlockedExchange(&ctx->ok, 1);
    return 0u;
}

static int all_bytes_eq(const unsigned char *buf, size_t n, unsigned char expected) {
    for (size_t i = 0; i < n; ++i) {
        if (buf[i] != expected) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE dwm  = LoadLibraryA("dwmapi.dll");
    HMODULE g32  = LoadLibraryA("gdi32.dll");
    CHECK(w32u != NULL && u32 != NULL && dwm != NULL && g32 != NULL);

    BIND(w32u, NtUserGetWindowCompositionInfo, PFN_NtUserGetWindowCompositionInfo);
    BIND(dwm,  DwmSetWindowAttribute,          PFN_DwmSetWindowAttribute);
    BIND(u32,  SetWindowCompositionAttribute,  PFN_SetWindowCompositionAttribute);
    BIND(u32,  RegisterCloakedNotification,    PFN_RegisterCloakedNotification);
    BIND(u32,  PrintWindow,                    PFN_PrintWindow);
    BIND(u32,  RegisterClassExW,               PFN_RegisterClassExW);
    BIND(u32,  UnregisterClassW,               PFN_UnregisterClassW);
    BIND(u32,  CreateWindowExW,                PFN_CreateWindowExW);
    BIND(u32,  DestroyWindow,                  PFN_DestroyWindow);
    BIND(u32,  SetWindowLongW,                 PFN_SetWindowLongW);
    BIND(u32,  GetDesktopWindow,               PFN_GetDesktopWindow);
    BIND(u32,  DefWindowProcW,                 PFN_DefWindowProcW);
    BIND(u32,  BeginPaint,                     PFN_BeginPaint);
    BIND(u32,  EndPaint,                       PFN_EndPaint);
    BIND(u32,  PeekMessageW,                   PFN_PeekMessageW);
    BIND(u32,  DispatchMessageW,               PFN_DispatchMessageW);
    BIND(g32,  CreateCompatibleDC,             PFN_CreateCompatibleDC);
    BIND(g32,  DeleteDC,                       PFN_DeleteDC);
    BIND(g32,  CreateDIBSection,               PFN_CreateDIBSection);
    BIND(g32,  SelectObject,                   PFN_SelectObject);
    BIND(g32,  DeleteObject,                   PFN_DeleteObject);
    BIND(g32,  GetPixel,                       PFN_GetPixel);

    g_get_wci     = pNtUserGetWindowCompositionInfo;
    g_def_wndproc = pDefWindowProcW;
    g_begin_paint = pBeginPaint;
    g_end_paint   = pEndPaint;

    HINSTANCE inst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc_trans;
    memset(&wc_trans, 0, sizeof(wc_trans));
    wc_trans.cbSize = sizeof(wc_trans);
    wc_trans.lpfnWndProc = transparent_wndproc;
    wc_trans.hInstance = inst;
    wc_trans.lpszClassName = L"ZeroTrans301MainCls";
    CHECK(pRegisterClassExW(&wc_trans) != 0);

    WNDCLASSEXW wc_reent;
    memset(&wc_reent, 0, sizeof(wc_reent));
    wc_reent.cbSize = sizeof(wc_reent);
    wc_reent.lpfnWndProc = reent_wndproc;
    wc_reent.hInstance = inst;
    wc_reent.lpszClassName = L"ZeroTrans301ReentCls";
    CHECK(pRegisterClassExW(&wc_reent) != 0);

    WNDCLASSEXW wc_def;
    memset(&wc_def, 0, sizeof(wc_def));
    wc_def.cbSize = sizeof(wc_def);
    wc_def.lpfnWndProc = pDefWindowProcW;
    wc_def.hInstance = inst;
    wc_def.lpszClassName = L"ZeroTrans301DefCls";
    CHECK(pRegisterClassExW(&wc_def) != 0);

    HWND top = pCreateWindowExW(
        0, wc_trans.lpszClassName, L"top", WS_POPUP | WS_VISIBLE,
        24, 24, 32, 32, NULL, NULL, inst, NULL);
    CHECK(top != NULL);

    // 1. Probe precedence: null/low/misaligned/read-only/straddle buffers fail with
    //    ERROR_NOACCESS (998) BEFORE ValidateHwnd.
    SetLastError(0u);
    CHECK(pNtUserGetWindowCompositionInfo(NULL, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0u);
    CHECK(pNtUserGetWindowCompositionInfo(top, (void *)(uintptr_t)0x100u) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    union {
        uint64_t align;
        unsigned char bytes[64];
    } mis_buf;
    memset(mis_buf.bytes, 0x5A, sizeof(mis_buf.bytes));
    for (size_t off = 1u; off < 4u; ++off) {
        SetLastError(0u);
        CHECK(pNtUserGetWindowCompositionInfo(top, mis_buf.bytes + off) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(all_bytes_eq(mis_buf.bytes, sizeof(mis_buf.bytes), 0x5Au));
    }

    unsigned char *region = (unsigned char *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(region != NULL);
    memset(region, 0xCC, PAGE_STRIDE);

    DWORD old_prot = 0u;
    CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    unsigned char *straddle = region + PAGE_STRIDE - 20u;
    CHECK(((uintptr_t)straddle & 3u) == 0u);
    SetLastError(0u);
    CHECK(pNtUserGetWindowCompositionInfo(top, straddle) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(all_bytes_eq(straddle, 20u, 0xCCu));

    CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));
    SetLastError(0u);
    CHECK(pNtUserGetWindowCompositionInfo(top, straddle) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(all_bytes_eq(straddle, 20u, 0xCCu));

    CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    SetLastError(0u);
    CHECK(pNtUserGetWindowCompositionInfo(top, region) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(region, 0u, MEM_RELEASE));

    // 2. Window eligibility (IsTopLevelOrLayeredChildWindow).
    HWND msg_only = pCreateWindowExW(
        0, wc_def.lpszClassName, L"msg", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, inst, NULL);
    CHECK(msg_only != NULL);
    HWND msg_layered_child = pCreateWindowExW(
        WS_EX_LAYERED, wc_def.lpszClassName, L"mlc", WS_CHILD,
        0, 0, 16, 16, msg_only, NULL, inst, NULL);
    CHECK(msg_layered_child != NULL);
    HWND plain_child = pCreateWindowExW(
        0, wc_def.lpszClassName, L"ch", WS_CHILD, 0, 0, 16, 16, top, NULL, inst, NULL);
    CHECK(plain_child != NULL);

    HWND bad_handles[7];
    bad_handles[0] = NULL;
    bad_handles[1] = (HWND)(uintptr_t)0xDEADBEEFu;
    bad_handles[2] = pGetDesktopWindow();
    bad_handles[3] = HWND_BROADCAST;
    bad_handles[4] = msg_only;
    bad_handles[5] = msg_layered_child;
    bad_handles[6] = plain_child;

    T301_WCI untouched;
    memset(&untouched, 0xA5, sizeof(untouched));
    for (size_t i = 0; i < 7u; ++i) {
        SetLastError(0u);
        CHECK(pNtUserGetWindowCompositionInfo(bad_handles[i], &untouched) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(all_bytes_eq((const unsigned char *)&untouched, sizeof(untouched), 0xA5u));
    }

    // 3. Fresh top-level window -> all zeroed, LastError sentinel preserved.
    T301_WCI info;
    memset(&info, 0xFF, sizeof(info));
    SetLastError(0x30100001u);
    CHECK(pNtUserGetWindowCompositionInfo(top, &info) == TRUE);
    CHECK(GetLastError() == 0x30100001u);
    CHECK(info.flags == 0u);
    CHECK(info.nc_rendering_policy == 0u);
    CHECK(info.accent_policy[0] == 0u && info.accent_policy[1] == 0u
          && info.accent_policy[2] == 0u && info.accent_policy[3] == 0u);
    CHECK(info.hwnd_visual_owner == 0u);
    CHECK(info.frame_margin[0] == 0u && info.frame_margin[1] == 0u
          && info.frame_margin[2] == 0u && info.frame_margin[3] == 0u);

    // 4. Full DwmSetWindowAttribute + SetWindowCompositionAttribute round-trip.
    DWORD one = 1u;
    DWORD two = 2u;
    DWORD zero = 0u;
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_ALLOW_NCPAINT, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_NONCLIENT_RTL_LAYOUT, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_FORCE_ICONIC_REPRESENTATION, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_EXCLUDED_FROM_PEEK, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_HAS_ICONIC_BITMAP, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_TRANSITIONS_FORCEDISABLED, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_DISALLOW_PEEK, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_CLOAK, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_FREEZE_REPRESENTATION, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_PASSIVE_UPDATE_MODE, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_USE_IMMERSIVE_DARK_MODE, &one, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_NCRENDERING_POLICY, &two, 4u) == S_OK);

    uint32_t accent[4] = { 1u, 0u, 0xFF224466u, 0u };
    T301_WCA_DATA wca;
    memset(&wca, 0, sizeof(wca));
    wca.selector = T301_WCA_ACCENT_POLICY;
    wca.data = accent;
    wca.bytes = sizeof(accent);
    CHECK(pSetWindowCompositionAttribute(top, &wca) == TRUE);

    uint32_t expected_flags =
        WCI_ALLOW_NCPAINT | WCI_NONCLIENT_RTL_LAYOUT | WCI_FORCE_ICONIC_REPRESENTATION |
        WCI_EXCLUDED_FROM_LIVE_PREVIEW | WCI_HAS_ICONIC_BITMAP | WCI_TRANSITIONS_FORCE_DISABLED |
        WCI_DISALLOW_PEEK | WCI_CLOAKED_BY_APP | WCI_FREEZE_REPRESENTATION |
        WCI_PASSIVE_UPDATE_MODE | WCI_USE_DARK_MODE_COLORS;

    SetLastError(0x30100002u);
    CHECK(pNtUserGetWindowCompositionInfo(top, &info) == TRUE);
    CHECK(GetLastError() == 0x30100002u);
    CHECK(info.flags == expected_flags);
    CHECK(info.nc_rendering_policy == 2u);
    CHECK(info.accent_policy[0] == 1u && info.accent_policy[1] == 0u
          && info.accent_policy[2] == 0xFF224466u && info.accent_policy[3] == 0u);

    // 5. Real DWM guest compositor (PrintWindow) reflects accent + NCRENDERING_POLICY.
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_CLOAK, &zero, 4u) == S_OK);
    HDC dc = pCreateCompatibleDC(NULL);
    CHECK(dc != NULL);
    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = 32;
    bmi.bmiHeader.biHeight = -32;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    void *bits = NULL;
    HBITMAP dib = pCreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &bits, NULL, 0u);
    CHECK(dib != NULL && bits != NULL);
    HGDIOBJ old_bm = pSelectObject(dc, dib);
    CHECK(old_bm != NULL);

    memset(bits, 0, 32u * 32u * 4u);
    CHECK(pPrintWindow(top, dc, T301_PW_CLIENTONLY) == TRUE);
    CHECK(pGetPixel(dc, 8, 8) == 0x00224466u);

    DWORD ncrp_disabled = 1u;
    wca.selector = T301_WCA_NCRENDERING_POLICY;
    wca.data = &ncrp_disabled;
    wca.bytes = 4u;
    CHECK(pSetWindowCompositionAttribute(top, &wca) == TRUE);
    CHECK(pNtUserGetWindowCompositionInfo(top, &info) == TRUE);
    CHECK(info.nc_rendering_policy == 1u);
    CHECK((info.flags & WCI_CLOAKED_BY_APP) == 0u);

    memset(bits, 0, 32u * 32u * 4u);
    CHECK(pPrintWindow(top, dc, T301_PW_CLIENTONLY) == TRUE);
    CHECK(pGetPixel(dc, 8, 8) == 0u);

    wca.selector = T301_WCA_USEDARKMODECOLORS;
    wca.data = &zero;
    wca.bytes = 4u;
    CHECK(pSetWindowCompositionAttribute(top, &wca) == TRUE);
    CHECK(pNtUserGetWindowCompositionInfo(top, &info) == TRUE);
    CHECK((info.flags & WCI_USE_DARK_MODE_COLORS) == 0u);

    CHECK(pSelectObject(dc, old_bm) != NULL);
    CHECK(pDeleteObject(dib));
    CHECK(pDeleteDC(dc));

    // 6. Layered child lifecycle + reentrant WM_NCCREATE/WM_CREATE/WM_CLOAKED_STATE_CHANGED/
    //    WM_DESTROY/WM_NCDESTROY callbacks.
    HWND rparent = pCreateWindowExW(
        0, wc_reent.lpszClassName, L"rp", WS_POPUP,
        0, 0, 80, 80, NULL, NULL, inst, NULL);
    CHECK(rparent != NULL);
    CHECK(pRegisterCloakedNotification(rparent, TRUE) == TRUE);

    HWND lchild = pCreateWindowExW(
        0, wc_def.lpszClassName, L"lc", WS_CHILD,
        0, 0, 32, 32, rparent, NULL, inst, NULL);
    CHECK(lchild != NULL);

    CHECK(pNtUserGetWindowCompositionInfo(lchild, &info) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    pSetWindowLongW(lchild, GWL_EXSTYLE, (LONG)WS_EX_LAYERED);
    CHECK(pNtUserGetWindowCompositionInfo(lchild, &info) == TRUE);
    CHECK(info.flags == 0u);

    CHECK(pDwmSetWindowAttribute(rparent, T301_DWMWA_CLOAK, &one, 4u) == S_OK);
    MSG msg;
    while (pPeekMessageW(&msg, NULL, 0u, 0u, PM_REMOVE)) {
        pDispatchMessageW(&msg);
    }
    CHECK(pNtUserGetWindowCompositionInfo(rparent, &info) == TRUE);
    CHECK((info.flags & WCI_CLOAKED_BY_APP) != 0u);
    CHECK(pNtUserGetWindowCompositionInfo(lchild, &info) == TRUE);
    CHECK((info.flags & WCI_CLOAKED_BY_APP) == 0u);

    CHECK(pDwmSetWindowAttribute(lchild, T301_DWMWA_ALLOW_NCPAINT, &one, 4u) == S_OK);
    CHECK(pNtUserGetWindowCompositionInfo(lchild, &info) == TRUE);
    CHECK(info.flags == WCI_ALLOW_NCPAINT);

    CHECK(pDwmSetWindowAttribute(rparent, T301_DWMWA_CLOAK, &zero, 4u) == S_OK);
    while (pPeekMessageW(&msg, NULL, 0u, 0u, PM_REMOVE)) {
        pDispatchMessageW(&msg);
    }

    pSetWindowLongW(lchild, GWL_EXSTYLE, 0);
    CHECK(pNtUserGetWindowCompositionInfo(lchild, &info) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    CHECK(pDestroyWindow(lchild));
    CHECK(pDestroyWindow(rparent));
    CHECK(g_reent_seen == 0x3Fu);
    CHECK(g_reent_ok == 0x3Fu);

    // 7. Cross-thread query while main thread mutates attributes.
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_NCRENDERING_POLICY, &two, 4u) == S_OK);
    CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_USE_IMMERSIVE_DARK_MODE, &one, 4u) == S_OK);
    WorkerCtx wctx;
    wctx.hwnd = top;
    wctx.ok = 0;
    HANDLE th = CreateThread(NULL, 0u, query_worker, &wctx, 0u, NULL);
    CHECK(th != NULL);
    for (DWORD i = 0; i < 32u; ++i) {
        DWORD v = i & 1u;
        CHECK(pDwmSetWindowAttribute(top, T301_DWMWA_ALLOW_NCPAINT, &v, 4u) == S_OK);
    }
    CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
    DWORD exit_code = 99u;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u && wctx.ok == 1);
    CHECK(CloseHandle(th));

    // 8. Teardown and post-destroy invalidation.
    CHECK(pDestroyWindow(plain_child));
    CHECK(pDestroyWindow(msg_layered_child));
    CHECK(pDestroyWindow(msg_only));
    CHECK(pDestroyWindow(top));

    SetLastError(0u);
    CHECK(pNtUserGetWindowCompositionInfo(top, &info) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    CHECK(pUnregisterClassW(wc_def.lpszClassName, inst));
    CHECK(pUnregisterClassW(wc_reent.lpszClassName, inst));
    CHECK(pUnregisterClassW(wc_trans.lpszClassName, inst));
    CHECK(FreeLibrary(g32));
    CHECK(FreeLibrary(dwm));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(w32u));

    puts("PASS zero_transition301");
    return 0;
}
