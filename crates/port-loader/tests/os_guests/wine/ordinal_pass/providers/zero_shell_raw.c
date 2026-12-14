// Dynamic Win64 guest checks for verified shlwapi.dll ordinal-only WinHelp
// forwarders: #395 (MLWinHelpA) and #397 (MLWinHelpW).
// Sources: Microsoft Learn MLWinHelp, Geoff Chappell SHLWAPI #395/#397
// Vista+ forwarding to USER32.WinHelpA/WinHelpW, Wine 12 shlwapi.spec.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

typedef BOOL (WINAPI *ml_winhelp_a_fn)(HWND, LPCSTR, UINT, ULONG_PTR);
typedef BOOL (WINAPI *ml_winhelp_w_fn)(HWND, LPCWSTR, UINT, ULONG_PTR);
typedef ATOM (WINAPI *reg_class_w_fn)(const WNDCLASSW *);
typedef BOOL (WINAPI *unreg_class_w_fn)(LPCWSTR, HINSTANCE);
typedef HWND (WINAPI *create_win_ex_w_fn)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *destroy_win_fn)(HWND);
typedef LRESULT (WINAPI *def_wndproc_w_fn)(HWND, UINT, WPARAM, LPARAM);

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name)

#define SLOT(type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(ord)); \
    CHECK(var && !GetProcAddress(shlwapi, hidden) && !GetProcAddress(shlwapi, "#" #ord))

static def_wndproc_w_fn g_def_wndproc_w = NULL;

static int g_packets = 0;
static HWND g_last_sender = NULL;
static DWORD g_last_cb = 0;
static BYTE g_last_buf[128];

static WORD rd16(const BYTE *p, size_t off) {
    WORD v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static DWORD rd32(const BYTE *p, size_t off) {
    DWORD v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr16(BYTE *p, size_t off, WORD v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr32(BYTE *p, size_t off, DWORD v) {
    memcpy(p + off, &v, sizeof(v));
}

static LRESULT CALLBACK viewer_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_COPYDATA) {
        const COPYDATASTRUCT *cd = (const COPYDATASTRUCT *)lp;
        if (!cd || cd->dwData != 0x0a1de505u || !cd->lpData ||
            cd->cbData < 16u || cd->cbData > sizeof(g_last_buf)) {
            return 0;
        }
        g_last_sender = (HWND)wp;
        g_last_cb = cd->cbData;
        memcpy(g_last_buf, cd->lpData, cd->cbData);
        ++g_packets;
        return TRUE;
    }
    return g_def_wndproc_w(hwnd, msg, wp, lp);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(shlwapi && user32);
    CHECK(is_port_builtin(shlwapi) && is_port_builtin(user32));

    // Verify ordinal-only visibility for #395 (MLWinHelpA) and #397 (MLWinHelpW).
    SLOT(ml_winhelp_a_fn, p_ml_winhelp_a, 395, "MLWinHelpA");
    SLOT(ml_winhelp_w_fn, p_ml_winhelp_w, 397, "MLWinHelpW");

    BIND(user32, RegisterClassW, reg_class_w_fn);
    BIND(user32, UnregisterClassW, unreg_class_w_fn);
    BIND(user32, CreateWindowExW, create_win_ex_w_fn);
    BIND(user32, DestroyWindow, destroy_win_fn);
    BIND(user32, DefWindowProcW, def_wndproc_w_fn);
    g_def_wndproc_w = p_DefWindowProcW;

    // 1. Without a viewer window, HELP_QUIT succeeds and other commands report missing viewer.
    CHECK(p_ml_winhelp_a(NULL, NULL, HELP_QUIT, 0) == TRUE);
    CHECK(p_ml_winhelp_w(NULL, NULL, HELP_QUIT, 0) == TRUE);
    CHECK(p_ml_winhelp_a(NULL, "a.hlp", HELP_CONTEXT, 42) == FALSE);
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(p_ml_winhelp_w(NULL, L"a.hlp", HELP_CONTEXT, 42) == FALSE);
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);

    // 2. Register an in-process MS_WINHELP viewer and caller window.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSW cls;
    memset(&cls, 0, sizeof(cls));
    cls.lpfnWndProc = viewer_proc;
    cls.hInstance = hinst;
    cls.lpszClassName = L"MS_WINHELP";
    CHECK(p_RegisterClassW(&cls) != 0);

    HWND viewer = p_CreateWindowExW(
        0, L"MS_WINHELP", NULL, WS_POPUP, 0, 0, 120, 80, NULL, NULL, hinst, NULL);
    HWND caller = p_CreateWindowExW(
        0, L"STATIC", NULL, WS_POPUP, 0, 0, 64, 32, NULL, NULL, NULL, NULL);
    CHECK(viewer && caller);

    // 3. ANSI HELP_KEY packet delivery.
    CHECK(p_ml_winhelp_a(caller, "a.hlp", HELP_KEY, (ULONG_PTR)"topic") == TRUE);
    CHECK(g_packets == 1 && g_last_sender == caller);
    CHECK(g_last_cb == 16u + 6u + 6u);
    CHECK(rd16(g_last_buf, 0) == g_last_cb);
    CHECK(rd16(g_last_buf, 2) == HELP_KEY);
    CHECK(rd16(g_last_buf, 12) == 16u && rd16(g_last_buf, 14) == 22u);
    CHECK(memcmp(g_last_buf + 16, "a.hlp", 6) == 0);
    CHECK(memcmp(g_last_buf + 22, "topic", 6) == 0);

    // 4. Wide HELP_KEY with odd-aligned UTF-16 file name and keyword.
    BYTE raw_file[1 + 6 * 2 + 1];
    BYTE raw_key[1 + 5 * 2 + 1];
    memset(raw_file, 0xaa, sizeof(raw_file));
    memset(raw_key, 0xbb, sizeof(raw_key));
    memcpy(raw_file + 1, L"b.hlp", 6 * sizeof(WCHAR));
    memcpy(raw_key + 1, L"keyw", 5 * sizeof(WCHAR));
    CHECK(p_ml_winhelp_w(
        caller,
        (LPCWSTR)(const void *)(raw_file + 1),
        HELP_KEY,
        (ULONG_PTR)(raw_key + 1)) == TRUE);
    CHECK(g_packets == 2 && g_last_sender == caller);
    CHECK(g_last_cb == 16u + 6u + 5u);
    CHECK(rd16(g_last_buf, 2) == HELP_KEY);
    CHECK(memcmp(g_last_buf + 16, "b.hlp", 6) == 0);
    CHECK(memcmp(g_last_buf + 22, "keyw", 5) == 0);
    CHECK(raw_file[0] == 0xaa && raw_file[sizeof(raw_file) - 1] == 0xaa);
    CHECK(raw_key[0] == 0xbb && raw_key[sizeof(raw_key) - 1] == 0xbb);

    // 5. Wide HELP_MULTIKEY with an odd-aligned MULTIKEYHELPW struct.
    BYTE raw_mk[1 + 14 + 1];
    memset(raw_mk, 0xcc, sizeof(raw_mk));
    wr32(raw_mk, 1, 14u);
    wr16(raw_mk, 5, (WORD)L'K');
    memcpy(raw_mk + 7, L"abc", 4 * sizeof(WCHAR));
    CHECK(p_ml_winhelp_w(
        caller,
        (LPCWSTR)(const void *)(raw_file + 1),
        HELP_MULTIKEY,
        (ULONG_PTR)(raw_mk + 1)) == TRUE);
    CHECK(g_packets == 3 && g_last_sender == caller);
    CHECK(g_last_cb == 16u + 6u + 9u);
    CHECK(rd16(g_last_buf, 2) == HELP_MULTIKEY);
    CHECK(memcmp(g_last_buf + 16, "b.hlp", 6) == 0);
    CHECK(rd32(g_last_buf, 22) == 9u);
    CHECK(g_last_buf[26] == (BYTE)'K');
    CHECK(memcmp(g_last_buf + 27, "abc", 4) == 0);

    // 6. ANSI HELP_CONTEXT preserves context ID in packet header.
    CHECK(p_ml_winhelp_a(caller, "ctx.hlp", HELP_CONTEXT, 0x12345678u) == TRUE);
    CHECK(g_packets == 4 && g_last_sender == caller);
    CHECK(g_last_cb == 16u + 8u);
    CHECK(rd16(g_last_buf, 2) == HELP_CONTEXT);
    CHECK(rd32(g_last_buf, 4) == 0x12345678u);
    CHECK(rd16(g_last_buf, 12) == 16u && rd16(g_last_buf, 14) == 0u);
    CHECK(memcmp(g_last_buf + 16, "ctx.hlp", 8) == 0);

    // 7. Invalid command and malformed MULTIKEYHELPW fail without sending packets.
    CHECK(p_ml_winhelp_a(caller, "a.hlp", 0x9999u, 0) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(p_ml_winhelp_w(caller, L"a.hlp", 0x9999u, 0) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    BYTE bad_mk[8];
    memset(bad_mk, 0, sizeof(bad_mk));
    wr32(bad_mk, 0, 4u);
    CHECK(p_ml_winhelp_w(caller, L"a.hlp", HELP_MULTIKEY, (ULONG_PTR)bad_mk) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(g_packets == 4);

    // 8. HELP_QUIT forwards cleanly to the open viewer.
    CHECK(p_ml_winhelp_w(caller, NULL, HELP_QUIT, 0) == TRUE);
    CHECK(g_packets == 5 && rd16(g_last_buf, 2) == HELP_QUIT && g_last_cb == 16u);

    CHECK(p_DestroyWindow(caller) == TRUE);
    CHECK(p_DestroyWindow(viewer) == TRUE);
    CHECK(p_UnregisterClassW(L"MS_WINHELP", hinst) == TRUE);

    // 9. After viewer teardown, non-quit calls fail again with ERROR_FILE_NOT_FOUND.
    CHECK(p_ml_winhelp_w(NULL, L"a.hlp", HELP_CONTEXT, 1) == FALSE);
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);

    puts("PASS zero_shell_raw");
    return 0;
}
