// Dynamic Win64 guest test for verified guest-local comdlg32.dll retail exports:
//   LoadAlterBitmap (retail #117, RVA 0x4cb10..0x4ccb8, Wine 12 named-only)
//   WantArrows      (retail #127, RVA 0x4a570..0x4a70e, Wine 12 named-only)
//   dwLBSubclass    (retail #128, RVA 0x56190..0x56261, Wine 12 named-only)
//   dwOKSubclass    (retail #129, RVA 0x56270..0x56338, Wine 12 named-only)
// Cross-checks 4bpp DIB palette replacement, 16-bit resource ID truncation,
// unknown-ID failure, WantArrows DLGC/forwarding/reentrancy/focus-rect XOR
// drawing with unaligned COLORINFO, and the dwLBSubclass/dwOKSubclass focus
// state machine with unaligned OFN property data and reentrant Win64 callbacks.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, type, name) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define MK_RGB(r, g, b) \
    ((COLORREF)(((DWORD)(BYTE)(r)) | ((DWORD)(BYTE)(g) << 8) | ((DWORD)(BYTE)(b) << 16)))

#ifndef GWLP_WNDPROC
#define GWLP_WNDPROC (-4)
#endif
#ifndef GWL_ID
#define GWL_ID (-12)
#endif
#ifndef WM_SETFOCUS
#define WM_SETFOCUS 0x0007u
#endif
#ifndef WM_KILLFOCUS
#define WM_KILLFOCUS 0x0008u
#endif
#ifndef WM_SETTEXT
#define WM_SETTEXT 0x000Cu
#endif
#ifndef WM_GETTEXT
#define WM_GETTEXT 0x000Du
#endif
#ifndef WM_GETDLGCODE
#define WM_GETDLGCODE 0x0087u
#endif
#ifndef WM_KEYDOWN
#define WM_KEYDOWN 0x0100u
#endif
#ifndef WM_CHAR
#define WM_CHAR 0x0102u
#endif
#ifndef LB_ADDSTRING
#define LB_ADDSTRING 0x0180u
#endif
#ifndef LB_SETCURSEL
#define LB_SETCURSEL 0x0186u
#endif
#ifndef LB_GETCURSEL
#define LB_GETCURSEL 0x0188u
#endif
#ifndef LB_ERR
#define LB_ERR (-1)
#endif
#ifndef BM_GETSTATE
#define BM_GETSTATE 0x00F2u
#endif
#ifndef BST_FOCUS
#define BST_FOCUS 0x0008
#endif
#ifndef VK_RIGHT
#define VK_RIGHT 0x27u
#endif

#define COMMDLG_PROP_ATOM     0xA000u
#define IDB_DRIVE_FOLDER      0x0240
#define IDB_FONT_PICS         0x0026
#define COLOR_BOX1_ID         0x02D0
#define COLOR_CUSTOM1_ID      0x02D1
#define COLORINFO_CUSTOM_OFF  0x38u
#define COLORINFO_BASIC_OFF   0x3Au
#define LST2_CTRL_ID          0x0461
#define IDOK_CTRL_ID          1
#define OFN_DIR_CURSEL_OFF    0x1054u

typedef HBITMAP (WINAPI *fn_LoadAlterBitmap)(int, DWORD, DWORD);
typedef LRESULT (WINAPI *fn_WantArrows)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_dwLBSubclass)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_dwOKSubclass)(HWND, UINT, WPARAM, LPARAM);

typedef ATOM     (WINAPI *fn_RegisterClassW)(const WNDCLASSW *);
typedef BOOL     (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT  (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT  (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LONG_PTR (WINAPI *fn_SetWindowLongPtrW)(HWND, int, LONG_PTR);
typedef BOOL     (WINAPI *fn_SetPropW)(HWND, LPCWSTR, HANDLE);
typedef HANDLE   (WINAPI *fn_RemovePropW)(HWND, LPCWSTR);
typedef HDC      (WINAPI *fn_GetDC)(HWND);
typedef int      (WINAPI *fn_ReleaseDC)(HWND, HDC);

typedef HDC      (WINAPI *fn_CreateCompatibleDC)(HDC);
typedef BOOL     (WINAPI *fn_DeleteDC)(HDC);
typedef HGDIOBJ  (WINAPI *fn_SelectObject)(HDC, HGDIOBJ);
typedef BOOL     (WINAPI *fn_DeleteObject)(HGDIOBJ);
typedef int      (WINAPI *fn_GetObjectW)(HANDLE, int, LPVOID);
typedef COLORREF (WINAPI *fn_GetPixel)(HDC, int, int);
typedef COLORREF (WINAPI *fn_SetPixel)(HDC, int, int, COLORREF);

static fn_DefWindowProcW g_def_wndproc = NULL;
static fn_WantArrows     g_want_arrows = NULL;
static fn_dwLBSubclass   g_lb_subclass = NULL;
static fn_dwOKSubclass   g_ok_subclass = NULL;

static UINT    g_parent_last_msg = 0;
static WPARAM  g_parent_last_wp = 0;
static LPARAM  g_parent_last_lp = 0;
static HWND    g_reentrant_child = NULL;
static LRESULT g_reentrant_dlgcode = 0;

static int    g_lb_setcursel_calls = 0;
static WPARAM g_lb_setcursel_last_wp = 0;
static int    g_ok_killfocus_calls = 0;

static void write_u16_unaligned(BYTE *dst, uint16_t v) {
    memcpy(dst, &v, sizeof(v));
}

static void write_u32_unaligned(BYTE *dst, uint32_t v) {
    memcpy(dst, &v, sizeof(v));
}

static LRESULT CALLBACK color_parent_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_KEYDOWN || msg == WM_CHAR) {
        g_parent_last_msg = msg;
        g_parent_last_wp = wp;
        g_parent_last_lp = lp;
        if (g_reentrant_child != NULL && g_want_arrows != NULL) {
            g_reentrant_dlgcode = g_want_arrows(g_reentrant_child, WM_GETDLGCODE, 0, 0);
        }
        return (LRESULT)(msg ^ 0x55AAu);
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK want_arrows_trampoline(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_want_arrows(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK lb_subclass_trampoline(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == LB_SETCURSEL) {
        g_lb_setcursel_calls++;
        g_lb_setcursel_last_wp = wp;
    }
    return g_lb_subclass(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK ok_subclass_trampoline(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_KILLFOCUS) {
        g_ok_killfocus_calls++;
    }
    return g_ok_subclass(hwnd, msg, wp, lp);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE cdlg = LoadLibraryW(L"comdlg32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(k32 != NULL && cdlg != NULL && u32 != NULL && gdi != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(cdlg));
    CHECK(is_port_builtin(u32) && is_port_builtin(gdi));

    BIND(cdlg, fn_LoadAlterBitmap, LoadAlterBitmap);
    BIND(cdlg, fn_WantArrows, WantArrows);
    BIND(cdlg, fn_dwLBSubclass, dwLBSubclass);
    BIND(cdlg, fn_dwOKSubclass, dwOKSubclass);

    CHECK((void *)pLoadAlterBitmap != (void *)pWantArrows);
    CHECK((void *)pWantArrows != (void *)pdwLBSubclass);
    CHECK((void *)pdwLBSubclass != (void *)pdwOKSubclass);

    BIND(u32, fn_RegisterClassW, RegisterClassW);
    BIND(u32, fn_UnregisterClassW, UnregisterClassW);
    BIND(u32, fn_CreateWindowExW, CreateWindowExW);
    BIND(u32, fn_DestroyWindow, DestroyWindow);
    BIND(u32, fn_DefWindowProcW, DefWindowProcW);
    BIND(u32, fn_SendMessageW, SendMessageW);
    BIND(u32, fn_SetWindowLongPtrW, SetWindowLongPtrW);
    BIND(u32, fn_SetPropW, SetPropW);
    BIND(u32, fn_RemovePropW, RemovePropW);
    BIND(u32, fn_GetDC, GetDC);
    BIND(u32, fn_ReleaseDC, ReleaseDC);

    BIND(gdi, fn_CreateCompatibleDC, CreateCompatibleDC);
    BIND(gdi, fn_DeleteDC, DeleteDC);
    BIND(gdi, fn_SelectObject, SelectObject);
    BIND(gdi, fn_DeleteObject, DeleteObject);
    BIND(gdi, fn_GetObjectW, GetObjectW);
    BIND(gdi, fn_GetPixel, GetPixel);
    BIND(gdi, fn_SetPixel, SetPixel);

    g_def_wndproc = pDefWindowProcW;
    g_want_arrows = pWantArrows;
    g_lb_subclass = pdwLBSubclass;
    g_ok_subclass = pdwOKSubclass;

    /* ---- Part 1: LoadAlterBitmap ---- */
    CHECK(pLoadAlterBitmap(0, 0, 0) == NULL);
    CHECK(pLoadAlterBitmap(0x9999, MK_RGB(0, 0, 255), MK_RGB(0x56, 0x34, 0x12)) == NULL);

    HDC mem_dc = pCreateCompatibleDC(NULL);
    CHECK(mem_dc != NULL);

    /* 0x0240 drive/folder strip: replace blue background (0x00ff0000) with 0x00123456. */
    HBITMAP hbm = pLoadAlterBitmap(IDB_DRIVE_FOLDER, MK_RGB(0, 0, 255), MK_RGB(0x56, 0x34, 0x12));
    CHECK(hbm != NULL);
    BITMAP bm;
    memset(&bm, 0, sizeof(bm));
    CHECK(pGetObjectW(hbm, (int)sizeof(bm), &bm) >= (int)offsetof(BITMAP, bmBits));
    CHECK(bm.bmWidth == 128 && bm.bmHeight == 12);
    HGDIOBJ old_bm = pSelectObject(mem_dc, hbm);
    CHECK(pGetPixel(mem_dc, 0, 0) == MK_RGB(0x56, 0x34, 0x12));
    CHECK(pGetPixel(mem_dc, 2, 2) == MK_RGB(0, 0, 0));
    CHECK(pGetPixel(mem_dc, 4, 4) == MK_RGB(255, 255, 0));
    pSelectObject(mem_dc, old_bm);
    CHECK(pDeleteObject(hbm));

    /* 16-bit ID truncation (movzx edx, cx) + foreground palette swap preserving background. */
    HBITMAP hbm_trunc = pLoadAlterBitmap(
        IDB_DRIVE_FOLDER | 0x34560000,
        MK_RGB(255, 255, 0),
        MK_RGB(0x11, 0x55, 0xAA)
    );
    CHECK(hbm_trunc != NULL);
    old_bm = pSelectObject(mem_dc, hbm_trunc);
    CHECK(pGetPixel(mem_dc, 0, 0) == MK_RGB(0, 0, 255));
    CHECK(pGetPixel(mem_dc, 4, 4) == MK_RGB(0x11, 0x55, 0xAA));
    pSelectObject(mem_dc, old_bm);
    CHECK(pDeleteObject(hbm_trunc));

    /* Non-matching color terminates bounded palette scan cleanly without altering pixels. */
    HBITMAP hbm_nomatch = pLoadAlterBitmap(
        IDB_DRIVE_FOLDER,
        MK_RGB(0x33, 0x22, 0x11),
        MK_RGB(0x66, 0x55, 0x44)
    );
    CHECK(hbm_nomatch != NULL);
    old_bm = pSelectObject(mem_dc, hbm_nomatch);
    CHECK(pGetPixel(mem_dc, 0, 0) == MK_RGB(0, 0, 255));
    pSelectObject(mem_dc, old_bm);
    CHECK(pDeleteObject(hbm_nomatch));

    /* 0x0026 BMFONT strip: replace white background with 0x00336699. */
    HBITMAP hbm_font = pLoadAlterBitmap(IDB_FONT_PICS, MK_RGB(255, 255, 255), MK_RGB(0x99, 0x66, 0x33));
    CHECK(hbm_font != NULL);
    memset(&bm, 0, sizeof(bm));
    CHECK(pGetObjectW(hbm_font, (int)sizeof(bm), &bm) >= (int)offsetof(BITMAP, bmBits));
    CHECK(bm.bmWidth == 100 && bm.bmHeight == 12);
    old_bm = pSelectObject(mem_dc, hbm_font);
    CHECK(pGetPixel(mem_dc, 0, 0) == MK_RGB(0x99, 0x66, 0x33));
    CHECK(pGetPixel(mem_dc, 2, 2) == MK_RGB(0, 0, 0));
    pSelectObject(mem_dc, old_bm);
    CHECK(pDeleteObject(hbm_font));
    CHECK(pDeleteDC(mem_dc));

    /* ---- Part 2: WantArrows ---- */
    CHECK(pWantArrows(NULL, WM_GETDLGCODE, 0, 0) == 0x81);

    const WCHAR *color_cls = L"ZeroComdlgRetailColorParent";
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = color_parent_proc;
    wc.lpszClassName = color_cls;
    CHECK(pRegisterClassW(&wc) != 0);

    HWND color_parent = pCreateWindowExW(
        0, color_cls, L"ColorParent", WS_POPUP,
        0, 0, 300, 260, NULL, NULL, NULL, NULL
    );
    CHECK(color_parent != NULL);

    HWND h_box1 = pCreateWindowExW(
        0, L"Static", L"Box1", WS_CHILD,
        16, 20, 160, 126, color_parent, (HMENU)(uintptr_t)COLOR_BOX1_ID, NULL, NULL
    );
    HWND h_custom = pCreateWindowExW(
        0, L"Static", L"Custom1", WS_CHILD,
        16, 160, 160, 46, color_parent, (HMENU)(uintptr_t)COLOR_CUSTOM1_ID, NULL, NULL
    );
    CHECK(h_box1 != NULL && h_custom != NULL);

    /* Subclass h_box1 via guest trampoline -> pWantArrows and verify reentrant forwarding. */
    CHECK(pSetWindowLongPtrW(h_box1, GWLP_WNDPROC, (LONG_PTR)want_arrows_trampoline) != 0);
    CHECK(pSendMessageW(h_box1, WM_GETDLGCODE, 0, 0) == 0x81);

    g_reentrant_child = h_box1;
    g_reentrant_dlgcode = 0;
    CHECK(pSendMessageW(h_box1, WM_KEYDOWN, VK_RIGHT, 0x1234) == (LRESULT)(WM_KEYDOWN ^ 0x55AAu));
    CHECK(g_parent_last_msg == WM_KEYDOWN && g_parent_last_wp == VK_RIGHT && g_parent_last_lp == 0x1234);
    CHECK(g_reentrant_dlgcode == 0x81);

    CHECK(pSendMessageW(h_box1, WM_CHAR, (WPARAM)L'A', 0x5678) == (LRESULT)(WM_CHAR ^ 0x55AAu));
    CHECK(g_parent_last_msg == WM_CHAR && g_parent_last_wp == (WPARAM)L'A' && g_parent_last_lp == 0x5678);
    g_reentrant_child = NULL;

    /* Unaligned (+1) COLORINFO property at atom 0xA000. */
    BYTE ci_backing[0x44];
    memset(ci_backing, 0, sizeof(ci_backing));
    BYTE *ci = ci_backing + 1;
    write_u16_unaligned(ci + COLORINFO_CUSTOM_OFF, 48u);
    write_u16_unaligned(ci + COLORINFO_BASIC_OFF, 0u);
    CHECK(pSetPropW(color_parent, (LPCWSTR)(uintptr_t)COMMDLG_PROP_ATOM, (HANDLE)ci));

    HDC pdc = pGetDC(color_parent);
    CHECK(pdc != NULL);
    pSetPixel(pdc, 17, 20, MK_RGB(0x33, 0x22, 0x11));
    pSetPixel(pdc, 25, 30, MK_RGB(0x33, 0x22, 0x11));
    pSetPixel(pdc, 17, 160, MK_RGB(0x33, 0x22, 0x11));
    pReleaseDC(color_parent, pdc);

    pSendMessageW(h_box1, WM_SETFOCUS, 0, 0);
    pdc = pGetDC(color_parent);
    CHECK(pGetPixel(pdc, 17, 20) == MK_RGB(0xCC, 0xDD, 0xEE));
    CHECK(pGetPixel(pdc, 25, 30) == MK_RGB(0x33, 0x22, 0x11));
    pReleaseDC(color_parent, pdc);

    pSendMessageW(h_box1, WM_KILLFOCUS, 0, 0);
    pdc = pGetDC(color_parent);
    CHECK(pGetPixel(pdc, 17, 20) == MK_RGB(0x33, 0x22, 0x11));
    pReleaseDC(color_parent, pdc);

    pWantArrows(h_custom, WM_SETFOCUS, 0, 0);
    pdc = pGetDC(color_parent);
    CHECK(pGetPixel(pdc, 17, 160) == MK_RGB(0xCC, 0xDD, 0xEE));
    pReleaseDC(color_parent, pdc);

    pWantArrows(h_custom, WM_KILLFOCUS, 0, 0);
    pdc = pGetDC(color_parent);
    CHECK(pGetPixel(pdc, 17, 160) == MK_RGB(0x33, 0x22, 0x11));
    pReleaseDC(color_parent, pdc);

    /* Out-of-bounds box index and unmapped property pointer are rejected cleanly. */
    write_u16_unaligned(ci + COLORINFO_BASIC_OFF, 99u);
    pSendMessageW(h_box1, WM_SETFOCUS, 0, 0);
    pdc = pGetDC(color_parent);
    CHECK(pGetPixel(pdc, 17, 20) == MK_RGB(0x33, 0x22, 0x11));
    pReleaseDC(color_parent, pdc);

    CHECK(pSetPropW(color_parent, (LPCWSTR)(uintptr_t)COMMDLG_PROP_ATOM, (HANDLE)(uintptr_t)0x1000u));
    pSendMessageW(h_box1, WM_SETFOCUS, 0, 0);

    /* Non-intercepted Static delegation works through WantArrows. */
    CHECK(pSendMessageW(h_box1, WM_SETTEXT, 0, (LPARAM)L"Palette") == 1);
    WCHAR static_buf[16];
    memset(static_buf, 0, sizeof(static_buf));
    CHECK(pSendMessageW(h_box1, WM_GETTEXT, 16, (LPARAM)static_buf) == 7);
    CHECK(wcscmp(static_buf, L"Palette") == 0);

    pRemovePropW(color_parent, (LPCWSTR)(uintptr_t)COMMDLG_PROP_ATOM);
    CHECK(pDestroyWindow(color_parent));
    CHECK(pUnregisterClassW(color_cls, NULL));

    /* ---- Part 3: dwLBSubclass & dwOKSubclass ---- */
    const WCHAR *file_cls = L"ZeroComdlgRetailFileParent";
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = pDefWindowProcW;
    wc.lpszClassName = file_cls;
    CHECK(pRegisterClassW(&wc) != 0);

    HWND file_parent = pCreateWindowExW(
        0, file_cls, L"FileParent", WS_POPUP,
        0, 0, 320, 200, NULL, NULL, NULL, NULL
    );
    HWND h_lb = pCreateWindowExW(
        0, L"ListBox", L"", WS_CHILD,
        8, 8, 140, 120, file_parent, (HMENU)(uintptr_t)LST2_CTRL_ID, NULL, NULL
    );
    HWND h_ok = pCreateWindowExW(
        0, L"Button", L"OK", WS_CHILD,
        160, 8, 80, 24, file_parent, (HMENU)(uintptr_t)IDOK_CTRL_ID, NULL, NULL
    );
    HWND h_other = pCreateWindowExW(
        0, L"Button", L"Cancel", WS_CHILD,
        160, 40, 80, 24, file_parent, (HMENU)(uintptr_t)2u, NULL, NULL
    );
    CHECK(file_parent != NULL && h_lb != NULL && h_ok != NULL && h_other != NULL);

    CHECK(pSetWindowLongPtrW(h_lb, GWLP_WNDPROC, (LONG_PTR)lb_subclass_trampoline) != 0);
    CHECK(pSetWindowLongPtrW(h_ok, GWLP_WNDPROC, (LONG_PTR)ok_subclass_trampoline) != 0);

    /* Populate ListBox through dwLBSubclass delegation. */
    CHECK(pSendMessageW(h_lb, LB_ADDSTRING, 0, (LPARAM)L"dir0") == 0);
    CHECK(pSendMessageW(h_lb, LB_ADDSTRING, 0, (LPARAM)L"dir1") == 1);
    CHECK(pSendMessageW(h_lb, LB_ADDSTRING, 0, (LPARAM)L"dir2") == 2);
    CHECK(pSendMessageW(h_lb, LB_SETCURSEL, 2, 0) == 2);
    CHECK(pSendMessageW(h_lb, LB_GETCURSEL, 0, 0) == 2);

    /* Unaligned (+1) OFN property buffer with +0x1054 = 2 (restores index 1). */
    static BYTE ofn_backing[OFN_DIR_CURSEL_OFF + 16];
    memset(ofn_backing, 0, sizeof(ofn_backing));
    BYTE *ofn = ofn_backing + 1;
    write_u32_unaligned(ofn + OFN_DIR_CURSEL_OFF, 2u);
    CHECK(pSetPropW(file_parent, (LPCWSTR)(uintptr_t)COMMDLG_PROP_ATOM, (HANDLE)ofn));

    /* 1. ListBox loses focus to h_other (!= IDOK): reentrant LB_SETCURSEL(1). */
    int before_lb = g_lb_setcursel_calls;
    pSendMessageW(h_lb, WM_KILLFOCUS, (WPARAM)h_other, 0);
    CHECK(g_lb_setcursel_calls == before_lb + 1);
    CHECK(g_lb_setcursel_last_wp == 1u);
    CHECK(pSendMessageW(h_lb, LB_GETCURSEL, 0, 0) == 1);

    /* 2. ListBox loses focus to IDOK: preserves selection 2 and arms dwOKSubclass. */
    CHECK(pSendMessageW(h_lb, LB_SETCURSEL, 2, 0) == 2);
    before_lb = g_lb_setcursel_calls;
    pSendMessageW(h_lb, WM_KILLFOCUS, (WPARAM)h_ok, 0);
    CHECK(g_lb_setcursel_calls == before_lb);
    CHECK(pSendMessageW(h_lb, LB_GETCURSEL, 0, 0) == 2);

    /* 3. IDOK loses focus: dwOKSubclass restores lst2 selection to 1 via SendDlgItemMessageW
          (reentering lb_subclass_trampoline) and Button proc clears BST_FOCUS. */
    pSendMessageW(h_ok, WM_SETFOCUS, 0, 0);
    CHECK((pSendMessageW(h_ok, BM_GETSTATE, 0, 0) & BST_FOCUS) != 0);
    before_lb = g_lb_setcursel_calls;
    int before_ok = g_ok_killfocus_calls;
    pSendMessageW(h_ok, WM_KILLFOCUS, (WPARAM)h_other, 0);
    CHECK(g_ok_killfocus_calls == before_ok + 1);
    CHECK(g_lb_setcursel_calls == before_lb + 1);
    CHECK(pSendMessageW(h_lb, LB_GETCURSEL, 0, 0) == 1);
    CHECK((pSendMessageW(h_ok, BM_GETSTATE, 0, 0) & BST_FOCUS) == 0);

    /* 4. Subsequent IDOK WM_KILLFOCUS while disarmed does not touch lst2. */
    CHECK(pSendMessageW(h_lb, LB_SETCURSEL, 2, 0) == 2);
    before_lb = g_lb_setcursel_calls;
    pSendMessageW(h_ok, WM_KILLFOCUS, (WPARAM)h_other, 0);
    CHECK(g_lb_setcursel_calls == before_lb);
    CHECK(pSendMessageW(h_lb, LB_GETCURSEL, 0, 0) == 2);

    /* 5. Value 0 at +0x1054 wraps to 0xffffffff (-1), deselecting the listbox. */
    write_u32_unaligned(ofn + OFN_DIR_CURSEL_OFF, 0u);
    pSendMessageW(h_lb, WM_KILLFOCUS, (WPARAM)h_other, 0);
    CHECK(g_lb_setcursel_last_wp == 0xFFFFFFFFu);
    CHECK(pSendMessageW(h_lb, LB_GETCURSEL, 0, 0) == LB_ERR);

    /* 6. Unmapped property pointer fails safely without crashing. */
    CHECK(pSetPropW(file_parent, (LPCWSTR)(uintptr_t)COMMDLG_PROP_ATOM, (HANDLE)(uintptr_t)0x1000u));
    pSendMessageW(h_lb, WM_KILLFOCUS, (WPARAM)h_other, 0);
    pSendMessageW(h_lb, WM_KILLFOCUS, (WPARAM)h_ok, 0);
    pSendMessageW(h_ok, WM_KILLFOCUS, (WPARAM)h_other, 0);

    pRemovePropW(file_parent, (LPCWSTR)(uintptr_t)COMMDLG_PROP_ATOM);
    CHECK(pDestroyWindow(file_parent));
    CHECK(pUnregisterClassW(file_cls, NULL));

    CHECK(FreeLibrary(gdi));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(cdlg));
    puts("PASS zero_comdlg32_retail");
    return 0;
}
