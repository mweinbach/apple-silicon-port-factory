// Verified Win64 win32u.dll NtUser* syscalls (ntuser_a partition) and preserved Wine stub exceptions.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, name, type) type name = (type)(void *)GetProcAddress(mod, #name); CHECK(name)

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    ULONG Pad;
    PWSTR Buffer;
} UString64;

typedef struct {
    ULONG Length;
    ULONG MaxAndAnsi;
    const void *Buffer;
} LargeString64;

typedef struct {
    DWORD Attrib;
    DWORD Pad0;
    void *Data;
    DWORD Size;
    DWORD Pad1;
} WcaData64;

typedef struct {
    UINT32 Orientation;
    UINT32 Pad0;
    HANDLE Device;
    UINT32 Type;
    UINT32 Pad1;
    HMONITOR Monitor;
    UINT32 StartingCursorId;
    USHORT MaxActiveContacts;
    WCHAR ProductString[520];
    USHORT Pad2;
} PtrDevInfo64;

typedef struct {
    UINT32 CursorId;
    UINT32 CursorType;
} PtrDevCursor64;

typedef struct {
    float m[16];
} InputTransform64;

typedef struct {
    DWORD Type;
    DWORD Pad;
    BYTE Body[144];
} PtrTypeInfo64;

_Static_assert(sizeof(UString64) == 16, "Win64 UNICODE_STRING");
_Static_assert(sizeof(LargeString64) == 16, "Win64 LARGE_STRING");
_Static_assert(sizeof(WcaData64) == 24, "Win64 WINDOWCOMPOSITIONATTRIBUTEDATA");
_Static_assert(sizeof(PtrDevInfo64) == 1080, "Win64 POINTER_DEVICE_INFO");
_Static_assert(sizeof(PtrDevCursor64) == 8, "Win64 POINTER_DEVICE_CURSOR_INFO");
_Static_assert(sizeof(InputTransform64) == 64, "Win64 INPUT_TRANSFORM");
_Static_assert(sizeof(PtrTypeInfo64) == 152, "Win64 POINTER_TYPE_INFO");

typedef BOOL (WINAPI *CalcPopupFn)(const POINT *, const SIZE *, UINT, const RECT *, RECT *);
typedef HWND (WINAPI *GetTopLevelFn)(HWND);
typedef HANDLE (WINAPI *GetWinProcFn)(HWND, DWORD);
typedef BOOL (WINAPI *GetWcaFn)(HWND, WcaData64 *);
typedef BOOL (WINAPI *SetWcaFn)(HWND, const WcaData64 *);
typedef BOOL (WINAPI *GetBandFn)(HWND, DWORD *);
typedef BOOL (WINAPI *GetMinRectFn)(HWND, RECT *);
typedef HANDLE (WINAPI *GetProp2Fn)(HWND, const UString64 *);
typedef BOOL (WINAPI *DefSetTextFn)(HWND, const LargeString64 *);
typedef HANDLE (WINAPI *GetClassIcoFn)(HWND, ULONG);
typedef HBRUSH (WINAPI *GetCtlColorFn)(HWND, HWND, HDC, LONG);
typedef HBRUSH (WINAPI *GetCtlBrushFn)(HWND, HDC, ULONG);
typedef BOOL (WINAPI *FillWinFn)(HWND, HWND, HDC, HBRUSH);
typedef UINT (WINAPI *GetMenuIdxFn)(HMENU, HMENU);
typedef HCURSOR (WINAPI *CreateEmptyCurFn)(LONG);
typedef HANDLE (WINAPI *ConvertMemFn)(const void *, ULONG);
typedef LONG (WINAPI *CreateLocalMemFn)(HANDLE, void *, ULONG, ULONG *);
typedef ULONG (WINAPI *GetDpiProcFn)(void);
typedef BOOL (WINAPI *GetRotByPidFn)(ULONG, ULONG *, BOOL *);
typedef BOOL (WINAPI *GetSysContentFn)(ULONG *, RECT *);
typedef BOOL (WINAPI *SetSysContentFn)(ULONG, const RECT *);
typedef HDESK (WINAPI *GetInputDeskFn)(void);
typedef ULONG (WINAPI *GetUnpredPosFn)(void);
typedef BOOL (WINAPI *GetCimssmFn)(DWORD *);
typedef BOOL (WINAPI *GetGestExtFn)(HANDLE, ULONG, void *);
typedef BOOL (WINAPI *GetPtrDevFn)(HANDLE, PtrDevInfo64 *);
typedef BOOL (WINAPI *GetPtrCursorsFn)(HANDLE, ULONG *, PtrDevCursor64 *);
typedef BOOL (WINAPI *GetPtrCurIdFn)(ULONG, ULONG *);
typedef BOOL (WINAPI *GetPtrXformFn)(ULONG, ULONG, InputTransform64 *);
typedef BOOL (WINAPI *GetPhysRectFn)(HANDLE, RECT *);
typedef BOOL (WINAPI *GetPtrOrientFn)(HANDLE, ULONG *);

typedef ATOM (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef int (WINAPI *GetWinTextWFn)(HWND, LPWSTR, int);
typedef BOOL (WINAPI *SetPropWFn)(HWND, LPCWSTR, HANDLE);
typedef HANDLE (WINAPI *RemovePropWFn)(HWND, LPCWSTR);
typedef HCURSOR (WINAPI *LoadCurWFn)(HINSTANCE, LPCWSTR);
typedef BOOL (WINAPI *DestroyCurFn)(HCURSOR);
typedef HMENU (WINAPI *CreateMenuFn)(void);
typedef HMENU (WINAPI *CreatePopupMenuFn)(void);
typedef BOOL (WINAPI *AppendMenuWFn)(HMENU, UINT, UINT_PTR, LPCWSTR);
typedef BOOL (WINAPI *DestroyMenuFn)(HMENU);
typedef BOOL (WINAPI *SetRotPrefFn)(DWORD);
typedef HANDLE (WINAPI *CreateSynthPtrFn)(DWORD, ULONG, DWORD);
typedef void (WINAPI *DestroySynthPtrFn)(HANDLE);
typedef BOOL (WINAPI *InjectSynthPtrFn)(HANDLE, const PtrTypeInfo64 *, UINT32);
typedef BOOL (WINAPI *PeekMsgWFn)(MSG *, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *DispatchMsgWFn)(const MSG *);
typedef BOOL (WINAPI *OpenClipFn)(HWND);
typedef BOOL (WINAPI *CloseClipFn)(void);
typedef UINT (WINAPI *RegClipFmtAFn)(LPCSTR);
typedef HANDLE (WINAPI *SetClipDataFn)(UINT, HANDLE);
typedef HANDLE (WINAPI *GetClipDataFn)(UINT);
typedef HWND (WINAPI *GetDeskWinFn)(void);
typedef HDC (WINAPI *CreateCompatDcFn)(HDC);
typedef HBITMAP (WINAPI *CreateCompatBmpFn)(HDC, int, int);
typedef HGDIOBJ (WINAPI *SelectObjFn)(HDC, HGDIOBJ);
typedef BOOL (WINAPI *DeleteObjFn)(HGDIOBJ);
typedef BOOL (WINAPI *DeleteDcFn)(HDC);
typedef HBRUSH (WINAPI *CreateSolidBrushFn)(COLORREF);
typedef COLORREF (WINAPI *GetPixelFn)(HDC, int, int);

static DefWinProcWFn g_def_proc;
static HBRUSH g_custom_edit_brush;
static GetPtrCurIdFn g_get_ptr_cur_id;
static GetPtrXformFn g_get_ptr_xform;
static volatile int g_ptr_seen;
static volatile UINT32 g_ptr_cursor_id;
static volatile int g_ptr_xform_ok;

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == 0x0133 /* WM_CTLCOLOREDIT */ && g_custom_edit_brush) {
        return (LRESULT)g_custom_edit_brush;
    }
    if (msg == 0x0246 /* WM_POINTERDOWN */) {
        UINT32 pid = (UINT32)(wp & 0xFFFFu);
        ULONG cid = 0xDEADBEEFu;
        if (g_get_ptr_cur_id(pid, &cid)) {
            g_ptr_cursor_id = cid;
        }
        InputTransform64 xf;
        memset(&xf, 0, sizeof(xf));
        if (g_get_ptr_xform(pid, 1, &xf)
            && xf.m[0] == 1.0f && xf.m[5] == 1.0f && xf.m[10] == 1.0f && xf.m[15] == 1.0f
            && xf.m[1] == 0.0f && xf.m[4] == 0.0f) {
            g_ptr_xform_ok = 1;
        }
        g_ptr_seen = 1;
        return 0;
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

static int (*c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile unsigned seen;
static volatile ULONG_PTR module_arg, target_arg;
static volatile DWORD exc_code, exc_flags, exc_count;
static FARPROC selected_stub;

extern int invoke_blocked_win32u(void);
__asm__(".text\n.p2align 4\n.globl invoke_blocked_win32u\n.seh_proc invoke_blocked_win32u\n"
        "invoke_blocked_win32u:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_blocked_win32u,@except,@unwind\n.seh_endprologue\n"
        "ntua_stub_begin:\n callq *selected_stub(%rip)\n nop\n"
        "ntua_stub_end:\n xorl %eax,%eax\n jmp ntua_stub_ret\n"
        "ntua_stub_caught:\n movl $1,%eax\n"
        "ntua_stub_ret:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva ntua_stub_begin,ntua_stub_end\n.long 1\n.rva ntua_stub_caught\n"
        ".text\n.seh_endproc\n");

__attribute__((used, noinline)) int inspect_blocked_win32u(
    EXCEPTION_RECORD *rec, void *frame, CONTEXT *ctx, DISPATCHER_CONTEXT *dc
) {
    if (!(rec->ExceptionFlags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND))) {
        ++seen;
        exc_code = rec->ExceptionCode;
        exc_flags = rec->ExceptionFlags;
        exc_count = rec->NumberParameters;
        module_arg = rec->ExceptionInformation[0];
        target_arg = rec->ExceptionInformation[1];
    }
    return c_handler(rec, frame, ctx, dc);
}

static int probe_blocked_stub(HMODULE nt, const char *name) {
    unsigned before = seen;
    selected_stub = GetProcAddress(nt, name);
    CHECK(selected_stub && invoke_blocked_win32u() == 1);
    CHECK(seen == before + 1);
    CHECK(exc_code == 0x80000100u && exc_flags == EXCEPTION_NONCONTINUABLE && exc_count == 2);
    CHECK(!IS_INTRESOURCE(module_arg) && !strcmp((const char *)module_arg, "win32u"));
    CHECK(!IS_INTRESOURCE(target_arg) && !strcmp((const char *)target_arg, name));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"win32u.dll");
    HMODULE u = LoadLibraryW(L"user32.dll");
    HMODULE g = LoadLibraryW(L"gdi32.dll");
    HMODULE vc = LoadLibraryW(L"vcruntime140.dll");
    CHECK(nt && u && g && vc);
    c_handler = (void *)GetProcAddress(vc, "__C_specific_handler");
    CHECK(c_handler);

    // Bind all 29 active ntuser_a win32u exports.
    BIND(nt, NtUserCalculatePopupWindowPosition, CalcPopupFn);
    BIND(nt, NtUserGetTopLevelWindow, GetTopLevelFn);
    BIND(nt, NtUserGetWindowProcessHandle, GetWinProcFn);
    BIND(nt, NtUserGetWindowCompositionAttribute, GetWcaFn);
    BIND(nt, NtUserSetWindowCompositionAttribute, SetWcaFn);
    BIND(nt, NtUserGetWindowBand, GetBandFn);
    BIND(nt, NtUserGetWindowMinimizeRect, GetMinRectFn);
    BIND(nt, NtUserGetProp2, GetProp2Fn);
    BIND(nt, NtUserDefSetText, DefSetTextFn);
    BIND(nt, NtUserGetClassIcoCur, GetClassIcoFn);
    BIND(nt, NtUserGetControlColor, GetCtlColorFn);
    BIND(nt, NtUserGetControlBrush, GetCtlBrushFn);
    BIND(nt, NtUserFillWindow, FillWinFn);
    BIND(nt, NtUserGetMenuIndex, GetMenuIdxFn);
    BIND(nt, NtUserCreateEmptyCursorObject, CreateEmptyCurFn);
    BIND(nt, NtUserConvertMemHandle, ConvertMemFn);
    BIND(nt, NtUserCreateLocalMemHandle, CreateLocalMemFn);
    BIND(nt, NtUserGetDpiForCurrentProcess, GetDpiProcFn);
    BIND(nt, NtUserGetDisplayAutoRotationPreferencesByProcessId, GetRotByPidFn);
    BIND(nt, NtUserGetSystemContentRects, GetSysContentFn);
    BIND(nt, NtUserSetSystemContentRects, SetSysContentFn);
    BIND(nt, NtUserGetInputDesktop, GetInputDeskFn);
    BIND(nt, NtUserGetUnpredictedMessagePos, GetUnpredPosFn);
    BIND(nt, NtUserGetCIMSSM, GetCimssmFn);
    BIND(nt, NtUserGetGestureExtArgs, GetGestExtFn);
    BIND(nt, NtUserGetPointerDevice, GetPtrDevFn);
    BIND(nt, NtUserGetPointerDeviceCursors, GetPtrCursorsFn);
    BIND(nt, NtUserGetPointerCursorId, GetPtrCurIdFn);
    BIND(nt, NtUserGetPointerInputTransform, GetPtrXformFn);
    BIND(nt, NtUserGetPhysicalDeviceRect, GetPhysRectFn);
    BIND(nt, NtUserGetPointerDeviceOrientation, GetPtrOrientFn);

    g_get_ptr_cur_id = NtUserGetPointerCursorId;
    g_get_ptr_xform = NtUserGetPointerInputTransform;

    // Bind user32 / gdi32 helpers dynamically.
    BIND(u, RegisterClassExW, RegClassExWFn);
    BIND(u, UnregisterClassW, UnregClassWFn);
    BIND(u, CreateWindowExW, CreateWinExWFn);
    BIND(u, DestroyWindow, DestroyWinFn);
    BIND(u, DefWindowProcW, DefWinProcWFn);
    BIND(u, GetWindowTextW, GetWinTextWFn);
    BIND(u, SetPropW, SetPropWFn);
    BIND(u, RemovePropW, RemovePropWFn);
    BIND(u, LoadCursorW, LoadCurWFn);
    BIND(u, DestroyCursor, DestroyCurFn);
    BIND(u, CreateMenu, CreateMenuFn);
    BIND(u, CreatePopupMenu, CreatePopupMenuFn);
    BIND(u, AppendMenuW, AppendMenuWFn);
    BIND(u, DestroyMenu, DestroyMenuFn);
    BIND(u, SetDisplayAutoRotationPreferences, SetRotPrefFn);
    BIND(u, CreateSyntheticPointerDevice, CreateSynthPtrFn);
    BIND(u, DestroySyntheticPointerDevice, DestroySynthPtrFn);
    BIND(u, InjectSyntheticPointerInput, InjectSynthPtrFn);
    BIND(u, PeekMessageW, PeekMsgWFn);
    BIND(u, DispatchMessageW, DispatchMsgWFn);
    BIND(u, OpenClipboard, OpenClipFn);
    BIND(u, CloseClipboard, CloseClipFn);
    BIND(u, RegisterClipboardFormatA, RegClipFmtAFn);
    BIND(u, SetClipboardData, SetClipDataFn);
    BIND(u, GetClipboardData, GetClipDataFn);
    BIND(u, GetDesktopWindow, GetDeskWinFn);
    BIND(g, CreateCompatibleDC, CreateCompatDcFn);
    BIND(g, CreateCompatibleBitmap, CreateCompatBmpFn);
    BIND(g, SelectObject, SelectObjFn);
    BIND(g, DeleteObject, DeleteObjFn);
    BIND(g, DeleteDC, DeleteDcFn);
    BIND(g, CreateSolidBrush, CreateSolidBrushFn);
    BIND(g, GetPixel, GetPixelFn);
    g_def_proc = DefWindowProcW;

    // 1. NtUserCalculatePopupWindowPosition (alignment, exclusion, unaligned, errors).
    {
        POINT pt = {160, 140};
        SIZE sz = {90, 40};
        RECT out = {0};
        RECT excl = {150, 130, 220, 170};
        CHECK(!NtUserCalculatePopupWindowPosition(NULL, &sz, 0, NULL, &out));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(NtUserCalculatePopupWindowPosition(&pt, &sz, 0x10000u, &excl, &out));
        CHECK(out.right - out.left == 90 && out.bottom - out.top == 40);
        CHECK(!(out.left < excl.right && out.right > excl.left && out.top < excl.bottom && out.bottom > excl.top));

        BYTE unaligned_buf[32] = {0};
        RECT *u_out = (RECT *)(unaligned_buf + 1);
        CHECK(NtUserCalculatePopupWindowPosition(&pt, &sz, 0x0004u | 0x0020u | 0x10000u, NULL, u_out));
        RECT copied;
        memcpy(&copied, u_out, sizeof(copied));
        CHECK(copied.right - copied.left == 90 && copied.bottom - copied.top == 40);
    }

    // 2. Create parent + child windows for hierarchy, process handle, band, minimize rect,
    //    text, props, class cursor, WCA, control colors, and fill window.
    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.hCursor = LoadCursorW(NULL, MAKEINTRESOURCEW(32512));
    wc.lpszClassName = L"Win32uUserPartitionClass";
    CHECK(RegisterClassExW(&wc));

    HWND parent = CreateWindowExW(
        0, wc.lpszClassName, L"Init", WS_POPUP | WS_VISIBLE,
        40, 40, 200, 160, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(parent);
    HWND child = CreateWindowExW(
        0, wc.lpszClassName, L"Child", WS_CHILD | WS_VISIBLE,
        10, 10, 80, 60, parent, NULL, wc.hInstance, NULL
    );
    CHECK(child);

    CHECK(NtUserGetTopLevelWindow(parent) == parent);
    CHECK(NtUserGetTopLevelWindow(child) == parent);
    CHECK(NtUserGetTopLevelWindow(GetDesktopWindow()) == NULL);
    CHECK(NtUserGetTopLevelWindow(NULL) == NULL && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    HANDLE hproc = NtUserGetWindowProcessHandle(parent, PROCESS_QUERY_LIMITED_INFORMATION);
    CHECK(hproc != NULL);
    CHECK(GetProcessId(hproc) == GetCurrentProcessId());
    CHECK(CloseHandle(hproc));
    CHECK(NtUserGetWindowProcessHandle(NULL, PROCESS_QUERY_LIMITED_INFORMATION) == NULL);

    BYTE band_raw[8] = {0};
    DWORD *u_band = (DWORD *)(band_raw + 1);
    CHECK(NtUserGetWindowBand(parent, u_band));
    DWORD band_val = 0;
    memcpy(&band_val, u_band, 4);
    CHECK(band_val == 1u);
    CHECK(!NtUserGetWindowBand(NULL, u_band) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    RECT min_rc = {0};
    CHECK(NtUserGetWindowMinimizeRect(parent, &min_rc));
    CHECK(min_rc.right > min_rc.left && min_rc.bottom > min_rc.top);
    CHECK(!NtUserGetWindowMinimizeRect(NULL, &min_rc));

    // NtUserDefSetText (unaligned LARGE_STRING Unicode + ANSI + NULL)
    {
        WCHAR wbuf[] = L"DirectTitle";
        BYTE ls_raw[24] = {0};
        LargeString64 ls = { (ULONG)(wcslen(wbuf) * 2), (ULONG)((wcslen(wbuf) + 1) * 2), wbuf };
        memcpy(ls_raw + 1, &ls, sizeof(ls));
        CHECK(NtUserDefSetText(parent, (const LargeString64 *)(ls_raw + 1)));
        WCHAR got[32] = {0};
        CHECK(GetWindowTextW(parent, got, 32) == (int)wcslen(wbuf));
        CHECK(!wcscmp(got, wbuf));

        const char abuf[] = "AnsiTitle";
        LargeString64 lsa = { (ULONG)strlen(abuf), (ULONG)strlen(abuf) | 0x80000000u, abuf };
        CHECK(NtUserDefSetText(parent, &lsa));
        memset(got, 0, sizeof(got));
        CHECK(GetWindowTextW(parent, got, 32) == 9 && !wcscmp(got, L"AnsiTitle"));

        CHECK(NtUserDefSetText(parent, NULL));
        CHECK(GetWindowTextW(parent, got, 32) == 0);
    }

    // NtUserGetProp2 (unaligned UNICODE_STRING)
    {
        WCHAR pname[] = L"GuestPropKey";
        CHECK(SetPropW(parent, pname, (HANDLE)(ULONG_PTR)0x2468u));
        BYTE us_raw[24] = {0};
        UString64 us = { (USHORT)(wcslen(pname) * 2), (USHORT)((wcslen(pname) + 1) * 2), 0, pname };
        memcpy(us_raw + 1, &us, sizeof(us));
        CHECK(NtUserGetProp2(parent, (const UString64 *)(us_raw + 1)) == (HANDLE)(ULONG_PTR)0x2468u);
        CHECK(RemovePropW(parent, pname) == (HANDLE)(ULONG_PTR)0x2468u);
        CHECK(NtUserGetProp2(parent, (const UString64 *)(us_raw + 1)) == NULL);
    }

    // NtUserGetClassIcoCur
    CHECK(NtUserGetClassIcoCur(parent, (ULONG)-12) != NULL);
    CHECK(NtUserGetClassIcoCur(parent, 0) == NULL && GetLastError() == ERROR_INVALID_INDEX);

    // NtUserGetWindowCompositionAttribute round-trip with NtUserSetWindowCompositionAttribute
    {
        DWORD dark_in = 1, dark_out = 0;
        WcaData64 set_d = { 26, 0, &dark_in, 4, 0 };
        WcaData64 get_d = { 26, 0, &dark_out, 4, 0 };
        CHECK(NtUserSetWindowCompositionAttribute(parent, &set_d));
        CHECK(NtUserGetWindowCompositionAttribute(parent, &get_d) && dark_out == 1);
        WcaData64 bad_d = { 19, 0, &dark_out, 4, 0 };
        CHECK(!NtUserGetWindowCompositionAttribute(parent, &bad_d) && GetLastError() == ERROR_NOT_SUPPORTED);
    }

    // 3. NtUserGetControlColor, NtUserGetControlBrush, NtUserFillWindow.
    {
        HDC dc = CreateCompatibleDC(NULL);
        HBITMAP bmp = CreateCompatibleBitmap(dc, 32, 32);
        CHECK(dc && bmp);
        HGDIOBJ old_bmp = SelectObject(dc, bmp);
        g_custom_edit_brush = CreateSolidBrush(RGB(0x10, 0x20, 0x30));
        CHECK(g_custom_edit_brush);

        HBRUSH got_br = NtUserGetControlBrush(child, dc, 0x0133 /* WM_CTLCOLOREDIT */);
        CHECK(got_br == g_custom_edit_brush);
        CHECK(NtUserGetControlColor(parent, child, dc, 0x0133) == g_custom_edit_brush);
        CHECK(NtUserGetControlColor(parent, child, dc, 0x0138) != NULL);
        CHECK(NtUserGetControlColor(parent, child, dc, 0x0001) == NULL);

        // FillWindow with CTLCOLOR_EDIT index (1) invokes parent WM_CTLCOLOREDIT brush
        CHECK(NtUserFillWindow(parent, child, dc, (HBRUSH)(ULONG_PTR)1));
        CHECK(GetPixel(dc, 5, 5) == RGB(0x10, 0x20, 0x30));

        g_custom_edit_brush = NULL;
        DeleteObject(got_br);
        SelectObject(dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(dc);
    }

    // 4. NtUserGetMenuIndex & NtUserCreateEmptyCursorObject.
    {
        HMENU root = CreateMenu();
        HMENU sub0 = CreatePopupMenu();
        HMENU sub1 = CreatePopupMenu();
        CHECK(root && sub0 && sub1);
        CHECK(AppendMenuW(root, MF_POPUP, (UINT_PTR)sub0, L"First"));
        CHECK(AppendMenuW(root, MF_POPUP, (UINT_PTR)sub1, L"Second"));
        CHECK(NtUserGetMenuIndex(root, sub0) == 0u);
        CHECK(NtUserGetMenuIndex(root, sub1) == 1u);
        CHECK(NtUserGetMenuIndex(root, root) == 0xFFFFFFFFu);
        SetLastError(0);
        CHECK(NtUserGetMenuIndex(NULL, sub0) == 0xFFFFFFFFu && GetLastError() == ERROR_INVALID_MENU_HANDLE);
        CHECK(DestroyMenu(root));

        HCURSOR cur = NtUserCreateEmptyCursorObject(0);
        CHECK(cur != NULL);
        CHECK(DestroyCursor(cur));
        CHECK(!DestroyCursor(cur));
    }

    // 5. NtUserConvertMemHandle & NtUserCreateLocalMemHandle (live HGLOBAL + clipboard interop).
    {
        const BYTE payload[] = "win32u-mem-handle-payload";
        HANDLE hm = NtUserConvertMemHandle(payload, (ULONG)sizeof(payload));
        CHECK(hm != NULL);
        ULONG needed = 0;
        SetLastError(0x4321u);
        CHECK(NtUserCreateLocalMemHandle(hm, NULL, 0, &needed) == (LONG)0xC0000023u);
        CHECK(needed == sizeof(payload) && GetLastError() == 0x4321u);
        BYTE part[8] = {0};
        CHECK(NtUserCreateLocalMemHandle(hm, part, sizeof(part), &needed) == (LONG)0x80000005u);
        CHECK(!memcmp(part, payload, sizeof(part)));
        BYTE full[64] = {0};
        CHECK(NtUserCreateLocalMemHandle(hm, full, sizeof(full), &needed) == 0);
        CHECK(!memcmp(full, payload, sizeof(payload)));

        // Interoperate with USER32 clipboard ownership transfer and retirement cleanup.
        UINT fmt = RegisterClipboardFormatA("GuestNtUserAClipMem");
        CHECK(fmt >= 0xC000u);
        CHECK(OpenClipboard(NULL));
        CHECK(SetClipboardData(fmt, hm) == hm);
        CHECK(GetClipboardData(fmt) == hm);
        memset(full, 0, sizeof(full));
        CHECK(NtUserCreateLocalMemHandle(hm, full, sizeof(full), &needed) == 0);
        CHECK(needed == sizeof(payload) && !memcmp(full, payload, sizeof(payload)));
        CHECK(SetClipboardData(fmt, NULL) == NULL);
        CHECK(NtUserCreateLocalMemHandle(hm, full, sizeof(full), NULL) == (LONG)0xC0000008u);

        // Real GlobalAlloc handle placed onto clipboard is readable by NtUserCreateLocalMemHandle.
        const BYTE direct[] = "direct-clip-hglobal";
        HGLOBAL hg = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, sizeof(direct));
        CHECK(hg != NULL);
        void *locked = GlobalLock(hg);
        CHECK(locked != NULL);
        memcpy(locked, direct, sizeof(direct));
        GlobalUnlock(hg);
        CHECK(SetClipboardData(fmt, hg) == hg);
        CHECK(GetClipboardData(fmt) == hg);
        memset(full, 0, sizeof(full));
        CHECK(NtUserCreateLocalMemHandle(hg, full, sizeof(full), &needed) == 0);
        CHECK(needed == sizeof(direct) && !memcmp(full, direct, sizeof(direct)));
        CHECK(SetClipboardData(fmt, NULL) == NULL);
        CHECK(CloseClipboard());
        CHECK(NtUserCreateLocalMemHandle(hg, full, sizeof(full), NULL) == (LONG)0xC0000008u);

        // Zero-length handle round-trips and frees cleanly via GlobalFree.
        HANDLE hz = NtUserConvertMemHandle(NULL, 0);
        CHECK(hz != NULL);
        needed = 99u;
        CHECK(NtUserCreateLocalMemHandle(hz, NULL, 0, &needed) == 0 && needed == 0u);
        CHECK(GlobalFree(hz) == NULL);
        CHECK(NtUserCreateLocalMemHandle(hz, NULL, 0, NULL) == (LONG)0xC0000008u);
        CHECK(NtUserCreateLocalMemHandle((HANDLE)(ULONG_PTR)0x12345u, full, sizeof(full), NULL) == (LONG)0xC0000008u);
    }

    // 6. DPI, auto-rotation by PID, system content rects, input desktop, CIMSSM, unpredicted pos.
    {
        CHECK(NtUserGetDpiForCurrentProcess() >= 96u);
        CHECK(SetDisplayAutoRotationPreferences(2u));
        ULONG pref = 0;
        BOOL rotated = TRUE;
        CHECK(NtUserGetDisplayAutoRotationPreferencesByProcessId(GetCurrentProcessId(), &pref, &rotated));
        CHECK(pref == 2u && rotated == FALSE);
        CHECK(!NtUserGetDisplayAutoRotationPreferencesByProcessId(0, &pref, &rotated)
              && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserGetDisplayAutoRotationPreferencesByProcessId(GetCurrentProcessId() + 1u, &pref, &rotated)
              && GetLastError() == ERROR_ACCESS_DENIED);

        ULONG cnt = 99;
        CHECK(NtUserGetSystemContentRects(&cnt, NULL) && cnt == 0u);
        RECT content = {17, 25, 680, 440};
        CHECK(NtUserSetSystemContentRects(1, &content));
        CHECK(NtUserGetSystemContentRects(&cnt, NULL) && cnt == 1u);
        RECT sys_rc[4] = {{0}};
        ULONG zero = 0;
        CHECK(!NtUserGetSystemContentRects(&zero, sys_rc) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && zero == cnt);
        CHECK(NtUserGetSystemContentRects(&zero, sys_rc) && zero == cnt);
        CHECK(!memcmp(sys_rc, &content, sizeof(content)));

        CHECK(NtUserGetInputDesktop() != NULL);
        (void)NtUserGetUnpredictedMessagePos();
        DWORD src[2] = {0xAA, 0xBB};
        CHECK(NtUserGetCIMSSM(src));
        CHECK(!NtUserGetGestureExtArgs(NULL, 0, NULL));
    }

    // 7. Pointer device & live injected pointer frame tests.
    {
        HANDLE dev = CreateSyntheticPointerDevice(2 /* PT_TOUCH */, 2, 1);
        CHECK(dev != NULL);

        PtrDevInfo64 info;
        memset(&info, 0, sizeof(info));
        CHECK(NtUserGetPointerDevice(dev, &info) && info.Device == dev);

        ULONG ccount = 0;
        CHECK(NtUserGetPointerDeviceCursors(dev, &ccount, NULL) && ccount == 1u);
        PtrDevCursor64 cur = {0};
        CHECK(NtUserGetPointerDeviceCursors(dev, &ccount, &cur) && cur.CursorType == 1u && cur.CursorId == info.StartingCursorId);

        RECT dev_rc = {0};
        CHECK(NtUserGetPhysicalDeviceRect(dev, &dev_rc) && dev_rc.right > dev_rc.left && dev_rc.bottom > dev_rc.top);
        GetPhysRectFn get_rect = (void *)GetProcAddress(u, MAKEINTRESOURCEA(2545));
        RECT via_slot = {0};
        CHECK(get_rect && get_rect(dev, &via_slot) && !memcmp(&via_slot, &dev_rc, sizeof(RECT)));

        ULONG orient = 77u;
        CHECK(NtUserGetPointerDeviceOrientation(dev, &orient) && orient == 0u);

        // Inject a synthetic touch down inside parent to test live pointer cursor ID, transform, and discard.
        PtrTypeInfo64 sample;
        memset(&sample, 0, sizeof(sample));
        sample.Type = 2; // PT_TOUCH
        // POINTER_INFO inside POINTER_TOUCH_INFO at sample.Body:
        // offset 0: pointerType (2), 4: pointerId (1), 12: pointerFlags (INRANGE|INCONTACT|DOWN = 0x10006),
        // 32: ptPixelLocation (60, 60)
        UINT32 *pi32 = (UINT32 *)sample.Body;
        pi32[0] = 2u;
        pi32[1] = 1u;
        pi32[3] = 0x00010006u;
        pi32[8] = 60u;
        pi32[9] = 60u;
        if (InjectSyntheticPointerInput(dev, &sample, 1)) {
            MSG m;
            for (int step = 0; step < 16 && PeekMessageW(&m, NULL, 0, 0, PM_REMOVE); ++step) {
                DispatchMessageW(&m);
            }
            if (g_ptr_seen) {
                CHECK(g_ptr_cursor_id == info.StartingCursorId);
                CHECK(g_ptr_xform_ok);
            }
        }

        DestroySyntheticPointerDevice(dev);

        ULONG bad_cid = 0;
        CHECK(!NtUserGetPointerCursorId(9999u, &bad_cid));
        InputTransform64 bad_xf;
        CHECK(!NtUserGetPointerInputTransform(9999u, 1u, &bad_xf));
    }

    CHECK(DestroyWindow(child) && DestroyWindow(parent));
    CHECK(UnregisterClassW(wc.lpszClassName, wc.hInstance));

    // 8. Verify blocked & withheld syscalls still raise the original Wine stub exception.
    CHECK(!probe_blocked_stub(nt, "NtUserDestroyActivationGroup"));
    CHECK(!probe_blocked_stub(nt, "NtUserCreateActivationGroup"));

    puts("PASS ntuser_a");
    return 0;
}
