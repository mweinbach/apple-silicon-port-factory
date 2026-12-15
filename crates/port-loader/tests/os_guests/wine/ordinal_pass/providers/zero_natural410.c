// Dynamic Win64 guest regression for user32.dll ordinal #2518
// (RegisterNaturalInputHandler, BOOL WINAPI (void)) and DefWindowProcW/A
// natural input dispatch verified against retail Win11 user32.dll 26100.712:
//   - RVA 0x4cd10 (ord #2518, ordinal-only): RegisterNaturalInputHandler()
//       Caches LoadNaturalInputHandler() result on first call (setting
//       initialized=1 unconditionally), returns TRUE (1) iff handler != NULL.
//   - RVA 0x4cec8: LoadNaturalInputHandler()
//       Opens \Registry\Machine\Software\Microsoft\Windows NT\CurrentVersion\Windows,
//       queries REG_SZ value "NaturalInputHandler", builds
//       <GetSystemDirectoryW()>\<value>, calls LoadLibraryExW(..., NULL, 0) and
//       GetProcAddress(hMod, "DefaultInputHandler"). Frees hMod via FreeLibrary
//       when "DefaultInputHandler" is absent; keeps hMod loaded on success.
//   - RVA 0x4ce84: GetNaturalInputHandler(BOOL bLoad)
//       Returns cached pointer; if uninitialized and bLoad != 0, initializes
//       and caches via LoadNaturalInputHandler().
//   - RVA 0x4cdb4: CallNaturalInputHandler(HWND, UINT, WPARAM, LPARAM, BOOL bLoad)
//       Invokes cached LRESULT WINAPI DefaultInputHandler(HWND, UINT, WPARAM, LPARAM)
//       or returns 0 when unavailable.
//   - RVA 0x12209 (DefWindowProcWorker WM_GESTURE = 0x0119):
//       Calls CallNaturalInputHandler(hwnd, WM_GESTURE, wParam, lParam, TRUE),
//       then CloseGestureInfoHandle(lParam), and propagates the handler's LRESULT.
//   - RVA 0x11fc4 (DefWindowProcWorker pointer messages 0x241..0x243, 0x245..0x247,
//       0x24C when LOWORD(wParam) != 1; excluding 0x24E/0x24F and LOWORD == 1):
//       Calls CallNaturalInputHandler(hwnd, msg, wParam, lParam, TRUE) and
//       returns 0 (discarding the handler's LRESULT).
//
// Companion C DLL sources compiled by the parent harness into work_dir and
// exclusively staged by this guest into isolated guest System32 (CopyFileW
// with bFailIfExists=TRUE, cleaned up on exit):
//   - zero_natural410_handler.c  -> zero_natural410_handler.dll
//   - zero_natural410_alt.c      -> zero_natural410_alt.dll
//   - zero_natural410_noexport.c -> zero_natural410_noexport.dll
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define N410_ORD_REGISTER_NATURAL    2518
#define N410_MAX_LOG                 24u

#define N410_WM_GESTURE              0x0119u
#define N410_WM_NCPOINTERUPDATE      0x0241u
#define N410_WM_NCPOINTERDOWN        0x0242u
#define N410_WM_NCPOINTERUP          0x0243u
#define N410_WM_POINTERUPDATE        0x0245u
#define N410_WM_POINTERDOWN          0x0246u
#define N410_WM_POINTERUP            0x0247u
#define N410_WM_POINTERENTER         0x0249u
#define N410_WM_POINTERLEAVE         0x024Au
#define N410_WM_POINTERCAPTURECHANGED 0x024Cu
#define N410_WM_POINTERWHEEL         0x024Eu
#define N410_WM_POINTERHWHEEL        0x024Fu
#define N410_WM_USER_PROBE           0x0810u

#define N410_GESTUREINFO_SIZE        0x38u
#define N410_GID_PAN                 4u
#define N410_GF_BEGIN                1u

#define N410_ERROR_FILE_NOT_FOUND    2u
#define N410_ERROR_INVALID_HANDLE    6u
#define N410_ERROR_PROC_NOT_FOUND    127u

#define N410_REG_SZ                  1u
#define N410_KEY_READ                0x20019u
#define N410_KEY_WRITE               0x20006u

#define N410_RET_POS64               ((LRESULT)0x4100C0DE12345678LL)
#define N410_RET_NEG64               ((LRESULT)(-0x0000123456789ABCLL))
#define N410_RET_GESTURE_LIVE        ((LRESULT)0x004106E57000BEEFLL)
#define N410_RET_PTR_SENTINEL        ((LRESULT)0x4100C0DE99887766LL)
#define N410_RET_ALT                 ((LRESULT)0x410A1700DEADBEEFLL)

#pragma pack(push, 1)
typedef struct N410CallEntry {
    uint64_t hwnd;
    uint32_t msg;
    uint32_t tid;
    uint64_t wparam;
    int64_t  lparam;
    int64_t  ret_val;
} N410CallEntry;

typedef struct N410State {
    uint32_t attach_count;
    uint32_t detach_count;
    uint32_t call_count;
    uint32_t log_count;
    uint32_t gesture_probe_ok;
    uint32_t gesture_id;
    uint32_t gesture_flags;
    uint32_t gesture_instance;
    uint32_t gesture_sequence;
    int16_t  gesture_x;
    int16_t  gesture_y;
    uint64_t gesture_target;
    uint64_t gesture_args;
    uint64_t last_hwnd;
    uint32_t last_msg;
    uint32_t last_tid;
    uint64_t last_wparam;
    int64_t  last_lparam;
    int64_t  last_ret;
    N410CallEntry log[N410_MAX_LOG];
} N410State;
#pragma pack(pop)

_Static_assert(sizeof(wchar_t) == 2u, "Win64 wchar_t must be UTF-16");
_Static_assert(sizeof(N410CallEntry) == 40u, "N410CallEntry packed size");
_Static_assert(offsetof(N410State, log) == 0x60u, "N410State.log offset");
_Static_assert(sizeof(N410State) == 0x420u, "N410State packed size");

typedef BOOL    (WINAPI *fn_reg_natural)(void);
typedef ATOM    (WINAPI *fn_reg_class_ex_w)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_unreg_class_w)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_create_win_ex_w)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_destroy_win)(HWND);
typedef LRESULT (WINAPI *fn_def_wnd_proc_w)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_def_wnd_proc_a)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_peek_msg_w)(LPMSG, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *fn_dispatch_msg_w)(const MSG *);
typedef BOOL    (WINAPI *fn_get_gesture_info)(uintptr_t, void *);
typedef BOOL    (WINAPI *fn_close_gesture)(uintptr_t);
typedef BOOL    (WINAPI *fn_inject_gesture)(HWND, UINT32, uintptr_t, const void *, const void *);

typedef LONG    (WINAPI *fn_reg_create_key_ex_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_reg_open_key_ex_w)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *fn_reg_set_value_ex_w)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_reg_query_value_ex_w)(
    HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG    (WINAPI *fn_reg_delete_value_w)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_reg_close_key)(HKEY);

typedef void    (WINAPI *fn_n410_configure)(LRESULT, BOOL);
typedef BOOL    (WINAPI *fn_n410_read_state)(void *, DWORD);
typedef LONG    (WINAPI *fn_n410_alt_count)(void);
typedef HWND    (WINAPI *fn_n410_alt_hwnd)(void);
typedef UINT    (WINAPI *fn_n410_alt_msg)(void);
typedef WPARAM  (WINAPI *fn_n410_alt_wparam)(void);
typedef LPARAM  (WINAPI *fn_n410_alt_lparam)(void);

typedef struct User32Api {
    HMODULE u32;
    HMODULE w32u;
    HMODULE adv;
    fn_reg_natural          reg_natural;
    fn_reg_class_ex_w       reg_class_w;
    fn_unreg_class_w        unreg_class_w;
    fn_create_win_ex_w      create_win_w;
    fn_destroy_win          destroy_win;
    fn_def_wnd_proc_w       def_proc_w;
    fn_def_wnd_proc_a       def_proc_a;
    fn_peek_msg_w           peek_msg_w;
    fn_dispatch_msg_w       dispatch_msg_w;
    fn_get_gesture_info     get_gesture_info;
    fn_close_gesture        close_gesture;
    fn_inject_gesture       inject_gesture;
    fn_reg_create_key_ex_w  reg_create_w;
    fn_reg_open_key_ex_w    reg_open_w;
    fn_reg_set_value_ex_w   reg_set_w;
    fn_reg_query_value_ex_w reg_query_w;
    fn_reg_delete_value_w   reg_del_val_w;
    fn_reg_close_key        reg_close;
} User32Api;

static const wchar_t k_reg_subkey[]     = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\Windows";
static const wchar_t k_reg_val_name[]   = L"NaturalInputHandler";
static const wchar_t k_dll_handler[]    = L"zero_natural410_handler.dll";
static const wchar_t k_dll_alt[]        = L"zero_natural410_alt.dll";
static const wchar_t k_dll_noexport[]   = L"zero_natural410_noexport.dll";

static fn_def_wnd_proc_w g_def_proc_w = NULL;
static uint32_t g_wndproc_gesture_calls = 0;
static LRESULT  g_wndproc_gesture_result = 0;

static LRESULT CALLBACK natural410_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    LRESULT r = g_def_proc_w(hwnd, msg, wp, lp);
    if (msg == N410_WM_GESTURE) {
        g_wndproc_gesture_calls++;
        g_wndproc_gesture_result = r;
    }
    return r;
}

static void wr_i16(unsigned char *p, size_t off, int16_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static int is_guest_drive_c(const wchar_t *path) {
    return (path[0] == L'C' || path[0] == L'c') && path[1] == L':' && path[2] == L'\\';
}

static int join_path_w(wchar_t *dst, size_t cap, const wchar_t *dir, const wchar_t *leaf) {
    size_t dlen = wcslen(dir);
    size_t llen = wcslen(leaf);
    int need_sep = (dlen > 0u && dir[dlen - 1u] != L'\\' && dir[dlen - 1u] != L'/') ? 1 : 0;
    if (dlen + (size_t)need_sep + llen + 1u > cap) {
        return 0;
    }
    memcpy(dst, dir, dlen * sizeof(wchar_t));
    size_t pos = dlen;
    if (need_sep) {
        dst[pos++] = L'\\';
    }
    memcpy(dst + pos, leaf, (llen + 1u) * sizeof(wchar_t));
    return 1;
}

static int dirname_w(const wchar_t *full_path, wchar_t *out_dir, size_t cap) {
    size_t len = wcslen(full_path);
    size_t slash = len;
    while (slash > 0u) {
        if (full_path[slash - 1u] == L'\\' || full_path[slash - 1u] == L'/') {
            break;
        }
        slash--;
    }
    if (slash == 0u || slash >= cap) {
        return 0;
    }
    memcpy(out_dir, full_path, slash * sizeof(wchar_t));
    out_dir[slash] = 0;
    return 1;
}

static int bind_apis(User32Api *api) {
    memset(api, 0, sizeof(*api));
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    if (!k32 || !is_port_builtin(k32)) return 0;

    api->u32 = LoadLibraryW(L"user32.dll");
    api->w32u = LoadLibraryW(L"win32u.dll");
    api->adv = LoadLibraryW(L"advapi32.dll");
    if (!api->u32 || !is_port_builtin(api->u32)) return 0;
    if (!api->w32u || !is_port_builtin(api->w32u)) return 0;
    if (!api->adv || !is_port_builtin(api->adv)) return 0;

    api->reg_natural = (fn_reg_natural)(void *)GetProcAddress(
        api->u32, MAKEINTRESOURCEA(N410_ORD_REGISTER_NATURAL));
    api->reg_class_w = (fn_reg_class_ex_w)(void *)GetProcAddress(api->u32, "RegisterClassExW");
    api->unreg_class_w = (fn_unreg_class_w)(void *)GetProcAddress(api->u32, "UnregisterClassW");
    api->create_win_w = (fn_create_win_ex_w)(void *)GetProcAddress(api->u32, "CreateWindowExW");
    api->destroy_win = (fn_destroy_win)(void *)GetProcAddress(api->u32, "DestroyWindow");
    api->def_proc_w = (fn_def_wnd_proc_w)(void *)GetProcAddress(api->u32, "DefWindowProcW");
    api->def_proc_a = (fn_def_wnd_proc_a)(void *)GetProcAddress(api->u32, "DefWindowProcA");
    api->peek_msg_w = (fn_peek_msg_w)(void *)GetProcAddress(api->u32, "PeekMessageW");
    api->dispatch_msg_w = (fn_dispatch_msg_w)(void *)GetProcAddress(api->u32, "DispatchMessageW");
    api->get_gesture_info = (fn_get_gesture_info)(void *)GetProcAddress(api->u32, "GetGestureInfo");
    api->close_gesture = (fn_close_gesture)(void *)GetProcAddress(api->u32, "CloseGestureInfoHandle");
    api->inject_gesture = (fn_inject_gesture)(void *)GetProcAddress(api->w32u, "NtUserInjectGesture");

    api->reg_create_w = (fn_reg_create_key_ex_w)(void *)GetProcAddress(api->adv, "RegCreateKeyExW");
    api->reg_open_w = (fn_reg_open_key_ex_w)(void *)GetProcAddress(api->adv, "RegOpenKeyExW");
    api->reg_set_w = (fn_reg_set_value_ex_w)(void *)GetProcAddress(api->adv, "RegSetValueExW");
    api->reg_query_w = (fn_reg_query_value_ex_w)(void *)GetProcAddress(api->adv, "RegQueryValueExW");
    api->reg_del_val_w = (fn_reg_delete_value_w)(void *)GetProcAddress(api->adv, "RegDeleteValueW");
    api->reg_close = (fn_reg_close_key)(void *)GetProcAddress(api->adv, "RegCloseKey");

    if (!api->reg_natural || !api->reg_class_w || !api->unreg_class_w ||
        !api->create_win_w || !api->destroy_win || !api->def_proc_w ||
        !api->def_proc_a || !api->peek_msg_w || !api->dispatch_msg_w ||
        !api->get_gesture_info || !api->close_gesture || !api->inject_gesture ||
        !api->reg_create_w || !api->reg_open_w || !api->reg_set_w ||
        !api->reg_query_w || !api->reg_del_val_w || !api->reg_close) {
        return 0;
    }
    g_def_proc_w = api->def_proc_w;
    return 1;
}

static int set_hklm_natural_handler(const User32Api *api, const wchar_t *dll_name) {
    HKEY hkey = NULL;
    LONG st = api->reg_create_w(
        HKEY_LOCAL_MACHINE, k_reg_subkey, 0u, NULL, 0u,
        N410_KEY_WRITE, NULL, &hkey, NULL);
    if (st != ERROR_SUCCESS || hkey == NULL) {
        return 0;
    }
    DWORD cb = (DWORD)((wcslen(dll_name) + 1u) * sizeof(wchar_t));
    st = api->reg_set_w(hkey, k_reg_val_name, 0u, N410_REG_SZ, (const BYTE *)dll_name, cb);
    api->reg_close(hkey);
    return st == ERROR_SUCCESS ? 1 : 0;
}

static void delete_hklm_natural_handler(const User32Api *api) {
    if (!api || !api->reg_open_w || !api->reg_del_val_w || !api->reg_close) {
        return;
    }
    HKEY hkey = NULL;
    if (api->reg_open_w(HKEY_LOCAL_MACHINE, k_reg_subkey, 0u, N410_KEY_WRITE, &hkey) == ERROR_SUCCESS &&
        hkey != NULL) {
        (void)api->reg_del_val_w(hkey, k_reg_val_name);
        api->reg_close(hkey);
    }
}

static int hklm_natural_handler_absent(const User32Api *api) {
    HKEY hkey = NULL;
    LONG st = api->reg_open_w(HKEY_LOCAL_MACHINE, k_reg_subkey, 0u, N410_KEY_READ, &hkey);
    if (st == (LONG)N410_ERROR_FILE_NOT_FOUND || st == 3L) {
        return 1;
    }
    if (st != ERROR_SUCCESS || hkey == NULL) {
        return 0;
    }
    DWORD type = 0u;
    DWORD cb = 0u;
    LONG qst = api->reg_query_w(hkey, k_reg_val_name, NULL, &type, NULL, &cb);
    api->reg_close(hkey);
    return (qst == (LONG)N410_ERROR_FILE_NOT_FOUND || qst == 3L) ? 1 : 0;
}

static HWND create_test_window(const User32Api *api, const wchar_t *cls_name) {
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = (UINT)sizeof(wc);
    wc.lpfnWndProc = natural410_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = cls_name;
    if (api->reg_class_w(&wc) == 0) {
        return NULL;
    }
    return api->create_win_w(
        0u, cls_name, L"natural410", WS_POPUP | WS_VISIBLE,
        16, 16, 160, 120, NULL, NULL, hinst, NULL);
}

static void build_gesture_info(
    unsigned char out[N410_GESTUREINFO_SIZE],
    uint32_t flags,
    uint32_t id,
    HWND target,
    int16_t x,
    int16_t y,
    uint32_t instance_id,
    uint32_t sequence_id,
    uint64_t args
) {
    memset(out, 0, N410_GESTUREINFO_SIZE);
    wr_u32(out, 0x00u, N410_GESTUREINFO_SIZE);
    wr_u32(out, 0x04u, flags);
    wr_u32(out, 0x08u, id);
    wr_u64(out, 0x10u, (uint64_t)(uintptr_t)target);
    wr_i16(out, 0x18u, x);
    wr_i16(out, 0x1Au, y);
    wr_u32(out, 0x1Cu, instance_id);
    wr_u32(out, 0x20u, sequence_id);
    wr_u64(out, 0x28u, args);
    wr_u32(out, 0x30u, 0u);
}

static int read_handler_state_unaligned(fn_n410_read_state read_fn, N410State *out_state) {
    BYTE raw[sizeof(N410State) + 8u];
    memset(raw, 0xA5, sizeof(raw));
    if (!read_fn(raw + 3u, (DWORD)sizeof(N410State))) {
        return 0;
    }
    if (raw[0] != 0xA5 || raw[1] != 0xA5 || raw[2] != 0xA5) {
        return 0;
    }
    size_t tail = 3u + sizeof(N410State);
    for (size_t i = tail; i < sizeof(raw); ++i) {
        if (raw[i] != 0xA5) {
            return 0;
        }
    }
    memcpy(out_state, raw + 3u, sizeof(N410State));
    return 1;
}

#define CHILD_EXPECT(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "FAIL: child line %d: %s (last error %lu)\n", \
                __LINE__, #expr, (unsigned long)GetLastError()); \
        goto child_cleanup; \
    } \
} while (0)

static int exec_child(const wchar_t *mode) {
    int rc = 1;
    User32Api api;
    HWND hwnd = NULL;
    const wchar_t *cls_name = NULL;

    CHILD_EXPECT(bind_apis(&api));

    if (wcscmp(mode, L"sys32_only") == 0) {
        // Handler DLL sits in <exe_dir> only, NOT yet in System32.
        // LoadNaturalInputHandler (RVA 0x4cec8) strictly loads <System32>\<value>.
        CHILD_EXPECT(set_hklm_natural_handler(&api, k_dll_handler));
        CHILD_EXPECT(api.reg_natural() == FALSE);
        CHILD_EXPECT(GetModuleHandleW(k_dll_handler) == NULL);
        // Second call stays cached FALSE.
        CHILD_EXPECT(api.reg_natural() == FALSE);
        CHILD_EXPECT(GetModuleHandleW(k_dll_handler) == NULL);
        rc = 0;
    } else if (wcscmp(mode, L"missing_reg") == 0) {
        // Missing NaturalInputHandler value -> #2518 returns FALSE and caches
        // initialized=1, pfn=NULL (RVA 0x4cd10..0x4cd4d).
        CHILD_EXPECT(hklm_natural_handler_absent(&api));
        CHILD_EXPECT(api.reg_natural() == FALSE);
        CHILD_EXPECT(GetModuleHandleW(k_dll_handler) == NULL);

        // Even after configuring a valid System32 DLL, cached negative state persists.
        CHILD_EXPECT(set_hklm_natural_handler(&api, k_dll_handler));
        CHILD_EXPECT(api.reg_natural() == FALSE);
        CHILD_EXPECT(GetModuleHandleW(k_dll_handler) == NULL);

        cls_name = L"ZeroNatural410MissingCls";
        hwnd = create_test_window(&api, cls_name);
        CHILD_EXPECT(hwnd != NULL);
        CHILD_EXPECT(api.def_proc_w(hwnd, N410_WM_GESTURE, (WPARAM)N410_GID_PAN, 0) == 0);
        CHILD_EXPECT(api.def_proc_w(hwnd, N410_WM_POINTERDOWN, (WPARAM)0x00020005u, 0) == 0);
        CHILD_EXPECT(GetModuleHandleW(k_dll_handler) == NULL);
        rc = 0;
    } else if (wcscmp(mode, L"noexport_dll") == 0) {
        // System32 DLL exists but does NOT export DefaultInputHandler:
        // LoadNaturalInputHandler (RVA 0x4d139 -> 0x4d189) must FreeLibrary it,
        // cache initialized=1/NULL, and return FALSE from #2518.
        CHILD_EXPECT(set_hklm_natural_handler(&api, k_dll_noexport));
        CHILD_EXPECT(GetModuleHandleW(k_dll_noexport) == NULL);
        CHILD_EXPECT(api.reg_natural() == FALSE);
        CHILD_EXPECT(GetModuleHandleW(k_dll_noexport) == NULL);

        // Negative result stays cached even if registry is repointed to a valid DLL.
        CHILD_EXPECT(set_hklm_natural_handler(&api, k_dll_handler));
        CHILD_EXPECT(api.reg_natural() == FALSE);
        CHILD_EXPECT(GetModuleHandleW(k_dll_handler) == NULL);
        rc = 0;
    } else if (wcscmp(mode, L"lazy_defproc") == 0) {
        // DefWindowProcW(WM_GESTURE) passes bLoad=TRUE to CallNaturalInputHandler
        // (RVA 0x12209 -> 0x4cdb4 -> 0x4ce84), lazily loading NaturalInputHandler
        // even when #2518 was not called first.
        CHILD_EXPECT(set_hklm_natural_handler(&api, k_dll_alt));
        CHILD_EXPECT(GetModuleHandleW(k_dll_alt) == NULL);

        cls_name = L"ZeroNatural410LazyCls";
        hwnd = create_test_window(&api, cls_name);
        CHILD_EXPECT(hwnd != NULL);
        CHILD_EXPECT(GetModuleHandleW(k_dll_alt) == NULL);

        WPARAM wp = (WPARAM)0x0000000400000004ULL;
        LRESULT res = api.def_proc_w(hwnd, N410_WM_GESTURE, wp, 0);
        CHILD_EXPECT(res == N410_RET_ALT);

        HMODULE h_alt = GetModuleHandleW(k_dll_alt);
        CHILD_EXPECT(h_alt != NULL && !is_port_builtin(h_alt));

        fn_n410_alt_count pAttach =
            (fn_n410_alt_count)(void *)GetProcAddress(h_alt, "Natural410AltAttachCount");
        fn_n410_alt_count pCalls =
            (fn_n410_alt_count)(void *)GetProcAddress(h_alt, "Natural410AltCallCount");
        fn_n410_alt_hwnd pLastHwnd =
            (fn_n410_alt_hwnd)(void *)GetProcAddress(h_alt, "Natural410AltLastHwnd");
        fn_n410_alt_msg pLastMsg =
            (fn_n410_alt_msg)(void *)GetProcAddress(h_alt, "Natural410AltLastMsg");
        fn_n410_alt_wparam pLastWp =
            (fn_n410_alt_wparam)(void *)GetProcAddress(h_alt, "Natural410AltLastWParam");
        fn_n410_alt_lparam pLastLp =
            (fn_n410_alt_lparam)(void *)GetProcAddress(h_alt, "Natural410AltLastLParam");
        CHILD_EXPECT(pAttach && pCalls && pLastHwnd && pLastMsg && pLastWp && pLastLp);

        CHILD_EXPECT(pAttach() == 1);
        CHILD_EXPECT(pCalls() == 1);
        CHILD_EXPECT(pLastHwnd() == hwnd);
        CHILD_EXPECT(pLastMsg() == N410_WM_GESTURE);
        CHILD_EXPECT(pLastWp() == wp);
        CHILD_EXPECT(pLastLp() == 0);

        // Subsequent #2518 returns TRUE from the already-cached handler without reloading.
        CHILD_EXPECT(api.reg_natural() == TRUE);
        CHILD_EXPECT(set_hklm_natural_handler(&api, k_dll_handler));
        CHILD_EXPECT(api.reg_natural() == TRUE);
        CHILD_EXPECT(GetModuleHandleW(k_dll_handler) == NULL);

        CHILD_EXPECT(api.def_proc_w(hwnd, N410_WM_GESTURE, (WPARAM)0x1234u, 0) == N410_RET_ALT);
        CHILD_EXPECT(pCalls() == 2);
        CHILD_EXPECT(pAttach() == 1);
        rc = 0;
    } else {
        CHILD_EXPECT(0);
    }

child_cleanup:
    if (hwnd != NULL && api.destroy_win != NULL) {
        api.destroy_win(hwnd);
    }
    if (cls_name != NULL && api.unreg_class_w != NULL) {
        api.unreg_class_w(cls_name, GetModuleHandleW(NULL));
    }
    delete_hklm_natural_handler(&api);
    return rc;
}

#define EXPECT(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "FAIL: line %d: %s (last error %lu)\n", \
                __LINE__, #expr, (unsigned long)GetLastError()); \
        goto cleanup; \
    } \
} while (0)

int main(void) {
    int rc = 1;
    int created_handler = 0;
    int created_alt = 0;
    int created_noexport = 0;
    int reg_dirty = 0;
    User32Api api;
    memset(&api, 0, sizeof(api));
    HWND hwnd = NULL;
    const wchar_t *cls_name = NULL;

    wchar_t self_path[MAX_PATH];
    wchar_t exe_dir[MAX_PATH];
    wchar_t sys_dir[MAX_PATH];
    wchar_t src_handler[MAX_PATH];
    wchar_t src_alt[MAX_PATH];
    wchar_t src_noexport[MAX_PATH];
    wchar_t dst_handler[MAX_PATH];
    wchar_t dst_alt[MAX_PATH];
    wchar_t dst_noexport[MAX_PATH];
    memset(self_path, 0, sizeof(self_path));
    memset(exe_dir, 0, sizeof(exe_dir));
    memset(sys_dir, 0, sizeof(sys_dir));
    memset(src_handler, 0, sizeof(src_handler));
    memset(src_alt, 0, sizeof(src_alt));
    memset(src_noexport, 0, sizeof(src_noexport));
    memset(dst_handler, 0, sizeof(dst_handler));
    memset(dst_alt, 0, sizeof(dst_alt));
    memset(dst_noexport, 0, sizeof(dst_noexport));

    EXPECT(bind_apis(&api));

    // 1. Ordinal privacy: user32 #2518 is ordinal-only (never exported by name
    //    on user32.dll or win32u.dll).
    SetLastError(0u);
    EXPECT(GetProcAddress(api.u32, "RegisterNaturalInputHandler") == NULL);
    EXPECT(GetLastError() == N410_ERROR_PROC_NOT_FOUND);
    SetLastError(0u);
    EXPECT(GetProcAddress(api.w32u, "RegisterNaturalInputHandler") == NULL);
    EXPECT(GetLastError() == N410_ERROR_PROC_NOT_FOUND);

    // 2. Locate compiled companion DLLs in <exe_dir> and verify private guest
    //    System32 is clean (never overwrite pre-existing files).
    DWORD self_len = GetModuleFileNameW(NULL, self_path, MAX_PATH);
    EXPECT(self_len > 0u && self_len < MAX_PATH);
    EXPECT(dirname_w(self_path, exe_dir, MAX_PATH));

    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    EXPECT(sys_len > 0u && sys_len < MAX_PATH - 48u && is_guest_drive_c(sys_dir));

    EXPECT(join_path_w(src_handler, MAX_PATH, exe_dir, k_dll_handler));
    EXPECT(join_path_w(src_alt, MAX_PATH, exe_dir, k_dll_alt));
    EXPECT(join_path_w(src_noexport, MAX_PATH, exe_dir, k_dll_noexport));
    EXPECT(join_path_w(dst_handler, MAX_PATH, sys_dir, k_dll_handler));
    EXPECT(join_path_w(dst_alt, MAX_PATH, sys_dir, k_dll_alt));
    EXPECT(join_path_w(dst_noexport, MAX_PATH, sys_dir, k_dll_noexport));

    EXPECT(GetFileAttributesW(src_handler) != INVALID_FILE_ATTRIBUTES);
    EXPECT(GetFileAttributesW(src_alt) != INVALID_FILE_ATTRIBUTES);
    EXPECT(GetFileAttributesW(src_noexport) != INVALID_FILE_ATTRIBUTES);

    EXPECT(GetFileAttributesW(dst_handler) == INVALID_FILE_ATTRIBUTES);
    EXPECT(GetFileAttributesW(dst_alt) == INVALID_FILE_ATTRIBUTES);
    EXPECT(GetFileAttributesW(dst_noexport) == INVALID_FILE_ATTRIBUTES);

    // 3. Before staging into System32, verify LoadNaturalInputHandler refuses
    //    to load a DLL present only in <exe_dir>.
    wchar_t *mode = wcsrchr(self_path, L'\\');
    EXPECT(mode != NULL);
    ++mode;
    wchar_t *ext = wcsrchr(mode, L'.');
    EXPECT(ext != NULL);
    *ext = 0;
    if (wcscmp(mode, L"sys32_only") == 0) {
        rc = exec_child(mode);
        goto cleanup;
    }

    // 4. Exclusively stage our 3 uniquely named test DLLs into guest System32.
    EXPECT(CopyFileW(src_handler, dst_handler, TRUE) != 0);
    created_handler = 1;
    EXPECT(CopyFileW(src_alt, dst_alt, TRUE) != 0);
    created_alt = 1;
    EXPECT(CopyFileW(src_noexport, dst_noexport, TRUE) != 0);
    created_noexport = 1;

    // 5. Run fresh-process sub-tests covering missing registry + negative
    //    caching, missing DefaultInputHandler export + FreeLibrary, and lazy
    //    initialization via DefWindowProcW(WM_GESTURE).
    if (wcscmp(mode, L"zero_natural410") != 0) {
        rc = exec_child(mode);
        goto cleanup;
    }

    // 6. Primary positive registration in parent process.
    EXPECT(hklm_natural_handler_absent(&api));
    EXPECT(GetModuleHandleW(k_dll_handler) == NULL);
    EXPECT(set_hklm_natural_handler(&api, k_dll_handler));
    reg_dirty = 1;

    // First #2518 call loads <System32>\zero_natural410_handler.dll, resolves
    // DefaultInputHandler, caches it, and returns exact TRUE (1).
    EXPECT(api.reg_natural() == TRUE);

    HMODULE h_handler = GetModuleHandleW(k_dll_handler);
    EXPECT(h_handler != NULL && !is_port_builtin(h_handler));
    EXPECT(GetProcAddress(h_handler, "DefaultInputHandler") != NULL);

    fn_n410_configure pConfigure =
        (fn_n410_configure)(void *)GetProcAddress(h_handler, "Natural410Configure");
    fn_n410_read_state pReadState =
        (fn_n410_read_state)(void *)GetProcAddress(h_handler, "Natural410ReadState");
    EXPECT(pConfigure != NULL && pReadState != NULL);

    N410State st;
    memset(&st, 0, sizeof(st));
    EXPECT(read_handler_state_unaligned(pReadState, &st));
    EXPECT(st.attach_count == 1u && st.detach_count == 0u && st.call_count == 0u);

    // 7. Cached registration: repointing HKLM to zero_natural410_alt.dll or
    //    deleting the registry value does NOT reload or disturb the cached DLL.
    EXPECT(set_hklm_natural_handler(&api, k_dll_alt));
    EXPECT(api.reg_natural() == TRUE);
    EXPECT(GetModuleHandleW(k_dll_alt) == NULL);

    delete_hklm_natural_handler(&api);
    reg_dirty = 0;
    EXPECT(api.reg_natural() == TRUE);
    EXPECT(GetModuleHandleW(k_dll_alt) == NULL);
    EXPECT(GetModuleHandleW(k_dll_handler) == h_handler);

    EXPECT(read_handler_state_unaligned(pReadState, &st));
    EXPECT(st.attach_count == 1u && st.call_count == 0u);

    // 8. Create top-level window for DefWindowProcW/A dispatch verification.
    cls_name = L"ZeroNatural410MainCls";
    hwnd = create_test_window(&api, cls_name);
    EXPECT(hwnd != NULL);
    DWORD cur_tid = GetCurrentThreadId();

    // 9. WM_GESTURE (0x0119) direct DefWindowProcW/A dispatch (RVA 0x12209):
    //    exact parameter forwarding and full 64-bit LRESULT propagation
    //    (positive 64-bit, zero, 1, and negative 64-bit).
    static const LRESULT k_gesture_rets[4] = {
        N410_RET_POS64, (LRESULT)0, (LRESULT)1, N410_RET_NEG64
    };
    static const WPARAM k_gesture_wps[4] = {
        (WPARAM)0x1122334455667788ULL,
        (WPARAM)0x0000000000000004ULL,
        (WPARAM)0xFEDCBA9876543210ULL,
        (WPARAM)0x0000041000000003ULL
    };
    static const LPARAM k_gesture_lps[4] = {
        (LPARAM)0,
        (LPARAM)0x0000001122334400LL,
        (LPARAM)0,
        (LPARAM)0x0000002244668800LL
    };

    pConfigure(N410_RET_POS64, TRUE);
    for (uint32_t i = 0; i < 4u; ++i) {
        pConfigure(k_gesture_rets[i], FALSE);
        LRESULT got = api.def_proc_w(hwnd, N410_WM_GESTURE, k_gesture_wps[i], k_gesture_lps[i]);
        EXPECT(got == k_gesture_rets[i]);

        EXPECT(read_handler_state_unaligned(pReadState, &st));
        EXPECT(st.call_count == i + 1u);
        EXPECT(st.last_hwnd == (uint64_t)(uintptr_t)hwnd);
        EXPECT(st.last_msg == N410_WM_GESTURE);
        EXPECT(st.last_tid == (uint32_t)cur_tid);
        EXPECT(st.last_wparam == (uint64_t)k_gesture_wps[i]);
        EXPECT(st.last_lparam == (int64_t)k_gesture_lps[i]);
        EXPECT(st.last_ret == (int64_t)k_gesture_rets[i]);
    }

    // DefWindowProcA shares DefWindowProcWorker dispatch for WM_GESTURE.
    pConfigure(N410_RET_POS64, FALSE);
    EXPECT(api.def_proc_a(hwnd, N410_WM_GESTURE, (WPARAM)0x0410u, 0) == N410_RET_POS64);
    EXPECT(read_handler_state_unaligned(pReadState, &st));
    EXPECT(st.call_count == 5u && st.log_count == 5u);
    EXPECT(st.last_msg == N410_WM_GESTURE && st.last_wparam == 0x0410ull);
    for (uint32_t i = 0; i < 4u; ++i) {
        EXPECT(st.log[i].hwnd == (uint64_t)(uintptr_t)hwnd);
        EXPECT(st.log[i].msg == N410_WM_GESTURE);
        EXPECT(st.log[i].wparam == (uint64_t)k_gesture_wps[i]);
        EXPECT(st.log[i].lparam == (int64_t)k_gesture_lps[i]);
        EXPECT(st.log[i].ret_val == (int64_t)k_gesture_rets[i]);
    }

    // 10. Live NtUserInjectGesture -> PeekMessageW -> DispatchMessageW ->
    //     DefWindowProcW (RVA 0x12209 -> 0x12214):
    //       * DefaultInputHandler runs BEFORE CloseGestureInfoHandle so
    //         GetGestureInfo(lParam, ...) succeeds inside the callback.
    //       * DefWindowProcW closes HGESTUREINFO AFTER the callback returns
    //         and returns the callback's exact 64-bit LRESULT.
    unsigned char gi_raw[N410_GESTUREINFO_SIZE];
    build_gesture_info(
        gi_raw, N410_GF_BEGIN, N410_GID_PAN, hwnd,
        321, -123, 0x410u, 7u, 0xCAFEBABE12345678ULL);
    unsigned char unaligned_gi[N410_GESTUREINFO_SIZE + 4u];
    memset(unaligned_gi, 0x5A, sizeof(unaligned_gi));
    memcpy(unaligned_gi + 1u, gi_raw, N410_GESTUREINFO_SIZE);

    pConfigure(N410_RET_GESTURE_LIVE, TRUE);
    g_wndproc_gesture_calls = 0u;
    g_wndproc_gesture_result = 0;

    EXPECT(api.inject_gesture(hwnd, 0u, 0u, unaligned_gi + 1u, NULL));

    MSG msg;
    memset(&msg, 0, sizeof(msg));
    EXPECT(api.peek_msg_w(&msg, hwnd, N410_WM_GESTURE, N410_WM_GESTURE, PM_REMOVE));
    EXPECT(msg.hwnd == hwnd && msg.message == N410_WM_GESTURE);
    EXPECT(msg.wParam == (WPARAM)N410_GID_PAN && msg.lParam != 0);
    uintptr_t hgest = (uintptr_t)msg.lParam;

    LRESULT disp_ret = api.dispatch_msg_w(&msg);
    EXPECT(g_wndproc_gesture_calls == 1u);
    EXPECT(g_wndproc_gesture_result == N410_RET_GESTURE_LIVE);
    EXPECT(disp_ret == N410_RET_GESTURE_LIVE);

    EXPECT(read_handler_state_unaligned(pReadState, &st));
    EXPECT(st.call_count == 1u);
    EXPECT(st.last_hwnd == (uint64_t)(uintptr_t)hwnd);
    EXPECT(st.last_msg == N410_WM_GESTURE);
    EXPECT(st.last_wparam == (uint64_t)N410_GID_PAN);
    EXPECT(st.last_lparam == (int64_t)hgest);
    EXPECT(st.gesture_probe_ok == 1u);
    EXPECT(st.gesture_id == N410_GID_PAN);
    EXPECT(st.gesture_flags == N410_GF_BEGIN);
    EXPECT(st.gesture_x == 321 && st.gesture_y == -123);
    EXPECT(st.gesture_instance == 0x410u && st.gesture_sequence == 7u);
    EXPECT(st.gesture_target == (uint64_t)(uintptr_t)hwnd);
    EXPECT(st.gesture_args == 0xCAFEBABE12345678ULL);

    // Handle must now be closed by DefWindowProcW (RVA 0x12214).
    unsigned char gi_after[N410_GESTUREINFO_SIZE];
    memset(gi_after, 0, sizeof(gi_after));
    wr_u32(gi_after, 0x00u, N410_GESTUREINFO_SIZE);
    SetLastError(0u);
    EXPECT(!api.get_gesture_info(hgest, gi_after));
    EXPECT(GetLastError() == N410_ERROR_INVALID_HANDLE);
    SetLastError(0u);
    EXPECT(!api.close_gesture(hgest));
    EXPECT(GetLastError() == N410_ERROR_INVALID_HANDLE);

    // 11. Pointer message dispatch via DefWindowProcW (RVA 0x11fc4):
    //     For 0x241..0x243, 0x245..0x247, 0x24C with LOWORD(wParam) != 1,
    //     DefaultInputHandler IS invoked with exact arguments, while
    //     DefWindowProcW discards the non-zero LRESULT and returns 0.
    static const UINT k_ptr_msgs[7] = {
        N410_WM_NCPOINTERUPDATE,
        N410_WM_NCPOINTERDOWN,
        N410_WM_NCPOINTERUP,
        N410_WM_POINTERUPDATE,
        N410_WM_POINTERDOWN,
        N410_WM_POINTERUP,
        N410_WM_POINTERCAPTURECHANGED
    };

    pConfigure(N410_RET_PTR_SENTINEL, TRUE);
    for (uint32_t i = 0; i < 7u; ++i) {
        WPARAM wp = (WPARAM)(0x00020000u | (i + 2u)); // LOWORD != 1
        LPARAM lp = (LPARAM)(0x00400000LL | (int64_t)(0x80u + i));
        LRESULT r = api.def_proc_w(hwnd, k_ptr_msgs[i], wp, lp);
        EXPECT(r == 0);

        EXPECT(read_handler_state_unaligned(pReadState, &st));
        EXPECT(st.call_count == i + 1u && st.log_count == i + 1u);
        EXPECT(st.last_hwnd == (uint64_t)(uintptr_t)hwnd);
        EXPECT(st.last_msg == (uint32_t)k_ptr_msgs[i]);
        EXPECT(st.last_wparam == (uint64_t)wp);
        EXPECT(st.last_lparam == (int64_t)lp);
        EXPECT(st.last_ret == (int64_t)N410_RET_PTR_SENTINEL);
        EXPECT(st.log[i].msg == (uint32_t)k_ptr_msgs[i]);
        EXPECT(st.log[i].wparam == (uint64_t)wp);
        EXPECT(st.log[i].lparam == (int64_t)lp);
    }

    // 12. Exclusions at RVA 0x11fa1..0x11fb4:
    //     LOWORD(wParam) == 1 (mouse pointer ID), WM_POINTERWHEEL (0x24E),
    //     WM_POINTERHWHEEL (0x24F), and unrelated messages must NOT invoke
    //     DefaultInputHandler.
    uint32_t calls_before = st.call_count;
    EXPECT(api.def_proc_w(hwnd, N410_WM_POINTERDOWN, (WPARAM)0x00020001u, 0x00100020) == 0);
    EXPECT(api.def_proc_w(hwnd, N410_WM_POINTERUPDATE, (WPARAM)0x00000001u, 0x00100020) == 0);
    EXPECT(api.def_proc_w(hwnd, N410_WM_NCPOINTERDOWN, (WPARAM)0x00050001u, 0x00100020) == 0);
    EXPECT(api.def_proc_w(hwnd, N410_WM_POINTERWHEEL, (WPARAM)0x00780005u, 0x00100020) == 0);
    EXPECT(api.def_proc_w(hwnd, N410_WM_POINTERHWHEEL, (WPARAM)0x00780005u, 0x00100020) == 0);
    EXPECT(api.def_proc_w(hwnd, N410_WM_POINTERENTER, (WPARAM)0x00000005u, 0) == 0);
    EXPECT(api.def_proc_w(hwnd, N410_WM_POINTERLEAVE, (WPARAM)0x00000005u, 0) == 0);
    EXPECT(api.def_proc_w(hwnd, N410_WM_USER_PROBE, (WPARAM)0x00000005u, 0) == 0);

    EXPECT(read_handler_state_unaligned(pReadState, &st));
    EXPECT(st.call_count == calls_before);
    EXPECT(st.attach_count == 1u && st.detach_count == 0u);
    EXPECT(GetModuleHandleW(k_dll_alt) == NULL);
    EXPECT(GetModuleHandleW(k_dll_noexport) == NULL);

    rc = 0;

cleanup:
    if (hwnd != NULL && api.destroy_win != NULL) {
        api.destroy_win(hwnd);
    }
    if (cls_name != NULL && api.unreg_class_w != NULL) {
        api.unreg_class_w(cls_name, GetModuleHandleW(NULL));
    }
    if (reg_dirty && api.reg_open_w != NULL && api.reg_del_val_w != NULL && api.reg_close != NULL) {
        delete_hklm_natural_handler(&api);
    }
    if (created_noexport && dst_noexport[0]) {
        DeleteFileW(dst_noexport);
    }
    if (created_alt && dst_alt[0]) {
        DeleteFileW(dst_alt);
    }
    if (created_handler && dst_handler[0]) {
        DeleteFileW(dst_handler);
    }
    if (rc == 0) {
        puts("PASS zero_natural410");
    }
    return rc;
}
