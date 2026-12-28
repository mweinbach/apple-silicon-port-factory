// Dynamic Win64 guest test for cryptui.dll!I_CryptUIProtectFailure (notice603).
//
// Verified against Win7 SP1 x64 cryptui.dll (exp_I_CryptUIProtectFailure) and
// Wine 12 dlls/cryptui/cryptui.spec slot #44:
//   - Signature: DWORD WINAPI I_CryptUIProtectFailure(
//                    CRYPTPROTECT_PROMPTSTRUCT *prompt, DWORD flags)
//   - 24-byte (0x18) CRYPTPROTECT_PROMPTSTRUCT layout:
//       +0x00 cbSize (24), +0x04 dwPromptFlags, +0x08 hwndApp, +0x10 szPrompt
//   - If (prompt->dwPromptFlags & 1) == 0: returns 0 (ERROR_SUCCESS), no UI.
//   - If (prompt->dwPromptFlags & 1) != 0 and (flags & 1) != 0:
//       returns 0x52d (1325, ERROR_PASSWORD_RESTRICTION), no UI.
//   - Otherwise shows modal warning with title "Data protection", message
//       "Windows could not unprotect the data.", and IDOK (1), returning 0.
//
// Exercises:
//   - Named and Wine 12 ordinal (#44) resolution in builtin cryptui.dll
//   - Guard-page (0x4000 PAGE_NOACCESS), NULL, short cbSize, truncated struct,
//     non-prompt flags (0, 0x2), UI-forbidden (flags & 1 -> 0x52d), and
//     headless refusal without hook (1459)
//   - Same-thread WH_CALLWNDPROC observation and IDOK dismissal (BM_CLICK and
//     WM_COMMAND) across ownerless, owned (owner disable/re-enable), exact-fit
//     at guard page with GetDesktopWindow(), and odd (+1) unaligned structs,
//     using synthetic non-sensitive dummy strings only and zero uncontrolled hangs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define G_ERROR_SUCCESS                          0u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_PASSWORD_RESTRICTION             0x052Du
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_CRYPTPROTECT_PROMPT_ON_UNPROTECT       0x00000001u
#define G_CRYPTPROTECT_PROMPT_ON_PROTECT         0x00000002u
#define G_CRYPTPROTECT_UI_FORBIDDEN              0x00000001u

#define G_WH_CALLWNDPROC                         4
#define G_WM_WINDOWPOSCHANGED                    0x0047u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

typedef struct {
    DWORD   cbSize;
    DWORD   dwPromptFlags;
    HWND    hwndApp;
    LPCWSTR szPrompt;
} G_CRYPTPROTECT_PROMPTSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");
_Static_assert(sizeof(G_CRYPTPROTECT_PROMPTSTRUCT) == 24, "CRYPTPROTECT_PROMPTSTRUCT size");
_Static_assert(offsetof(G_CRYPTPROTECT_PROMPTSTRUCT, cbSize) == 0, "cbSize offset");
_Static_assert(offsetof(G_CRYPTPROTECT_PROMPTSTRUCT, dwPromptFlags) == 4, "dwPromptFlags offset");
_Static_assert(offsetof(G_CRYPTPROTECT_PROMPTSTRUCT, hwndApp) == 8, "hwndApp offset");
_Static_assert(offsetof(G_CRYPTPROTECT_PROMPTSTRUCT, szPrompt) == 16, "szPrompt offset");

typedef DWORD   (WINAPI *fn_I_CryptUIProtectFailure)(const void *, DWORD);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef BOOL    (CALLBACK *fn_EnumChildProc)(HWND, LPARAM);
typedef BOOL    (WINAPI *fn_EnumChildWindows)(HWND, fn_EnumChildProc, LPARAM);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef HWND    (WINAPI *fn_GetDesktopWindow)(void);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);

static fn_CallNextHookEx   g_CallNextHookEx   = NULL;
static fn_GetDlgItem       g_GetDlgItem       = NULL;
static fn_GetWindowTextW   g_GetWindowTextW   = NULL;
static fn_EnumChildWindows g_EnumChildWindows = NULL;
static fn_PostMessageW     g_PostMessageW     = NULL;
static fn_IsWindowEnabled  g_IsWindowEnabled  = NULL;
static fn_IsWindowVisible  g_IsWindowVisible  = NULL;

enum {
    MODE_IDLE       = 0,
    MODE_CLICK_OK   = 1,
    MODE_COMMAND_OK = 2
};

static volatile int  g_mode                 = MODE_IDLE;
static volatile BOOL g_fired                = FALSE;
static int           g_fire_count           = 0;
static int           g_unexpected_dialogs   = 0;
static HWND          g_last_unexpected_dlg  = NULL;
static HWND          g_owner_hwnd           = NULL;
static HWND          g_owner_check          = NULL;

static BOOL          g_cap_owner_disabled   = FALSE;
static BOOL          g_cap_ok_visible       = FALSE;
static BOOL          g_cap_ok_enabled       = FALSE;
static BOOL          g_cap_has_cancel       = FALSE;
static WCHAR         g_cap_title[128];
static WCHAR         g_cap_msg[256];

static void arm_idle(void) {
    g_mode                = MODE_IDLE;
    g_fired               = FALSE;
    g_fire_count          = 0;
    g_unexpected_dialogs  = 0;
    g_last_unexpected_dlg = NULL;
    g_owner_check         = NULL;
    g_cap_owner_disabled  = FALSE;
    g_cap_ok_visible      = FALSE;
    g_cap_ok_enabled      = FALSE;
    g_cap_has_cancel      = FALSE;
    g_cap_title[0]        = 0;
    g_cap_msg[0]          = 0;
}

static void arm_mode(int mode, HWND owner_check) {
    arm_idle();
    g_owner_check = owner_check;
    g_mode        = mode;
}

static BOOL CALLBACK enum_child_text_cb(HWND child, LPARAM lp) {
    HWND hok = (HWND)(uintptr_t)lp;
    if (child == hok) {
        return TRUE;
    }
    WCHAR buf[256];
    memset(buf, 0, sizeof(buf));
    int n = g_GetWindowTextW(child, buf, 255);
    if (n > 0) {
        if (wcscmp(buf, L"Windows could not unprotect the data.") == 0) {
            memcpy(g_cap_msg, buf, sizeof(buf));
            return FALSE;
        }
        if (g_cap_msg[0] == 0) {
            memcpy(g_cap_msg, buf, sizeof(buf));
        }
    }
    return TRUE;
}

static LRESULT CALLBACK guest_notice_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        /* WM_SHOWWINDOW precedes the dialog's WS_VISIBLE transition. */
        if (cwp->message == G_WM_WINDOWPOSCHANGED && g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            HWND hok = (hdlg != g_owner_hwnd) ? g_GetDlgItem(hdlg, IDOK) : NULL;
            if (hok != NULL) {
                if (g_mode != MODE_IDLE && !g_fired) {
                    g_fired = TRUE;
                    g_fire_count++;
                    g_GetWindowTextW(hdlg, g_cap_title, 127);
                    g_EnumChildWindows(hdlg, enum_child_text_cb, (LPARAM)(uintptr_t)hok);
                    g_cap_ok_visible = g_IsWindowVisible(hok);
                    g_cap_ok_enabled = g_IsWindowEnabled(hok);
                    g_cap_has_cancel = (g_GetDlgItem(hdlg, IDCANCEL) != NULL);
                    if (g_owner_check != NULL) {
                        g_cap_owner_disabled = !g_IsWindowEnabled(g_owner_check);
                    }
                    if (g_mode == MODE_CLICK_OK) {
                        g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                    } else if (g_mode == MODE_COMMAND_OK) {
                        g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDOK, (LPARAM)hok);
                    }
                } else if (g_mode == MODE_IDLE && hdlg != g_last_unexpected_dlg) {
                    /* Auto-dismiss any unexpected modal dialog so the test never hangs. */
                    g_last_unexpected_dlg = hdlg;
                    g_unexpected_dialogs++;
                    g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

int main(void) {
    HMODULE k32     = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32     = LoadLibraryW(L"user32.dll");
    HMODULE cryptui = LoadLibraryW(L"cryptui.dll");
    CHECK(k32 != NULL && u32 != NULL && cryptui != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(cryptui));

    /* Resolve by name AND Wine 12 slot #44. */
    GET(cryptui, fn_I_CryptUIProtectFailure, I_CryptUIProtectFailure);
    CHECK((void *)pI_CryptUIProtectFailure == (void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(44)));

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_EnumChildWindows, EnumChildWindows);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_IsWindowVisible, IsWindowVisible);
    GET(u32, fn_GetDesktopWindow, GetDesktopWindow);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);

    g_CallNextHookEx   = pCallNextHookEx;
    g_GetDlgItem       = pGetDlgItem;
    g_GetWindowTextW   = pGetWindowTextW;
    g_EnumChildWindows = pEnumChildWindows;
    g_PostMessageW     = pPostMessageW;
    g_IsWindowEnabled  = pIsWindowEnabled;
    g_IsWindowVisible  = pIsWindowVisible;

    /* --------------------------------------------------------------------- */
    /* 1. Guard-page, negative ABI, non-UI paths, and headless refusal       */
    /* --------------------------------------------------------------------- */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    /* NULL prompt and unreadable guard-page prompt. */
    CHECK(pI_CryptUIProtectFailure(NULL, 0u) == G_ERROR_INVALID_PARAMETER);
    CHECK(pI_CryptUIProtectFailure(NULL, G_CRYPTPROTECT_UI_FORBIDDEN) == G_ERROR_INVALID_PARAMETER);
    DWORD rc_guard = pI_CryptUIProtectFailure(guard, 0u);
    CHECK(rc_guard == G_ERROR_INVALID_PARAMETER || rc_guard == G_ERROR_NOACCESS);

    /* Short cbSize (0, 20) and truncated 24-byte struct straddling guard page. */
    G_CRYPTPROTECT_PROMPTSTRUCT prompt;
    memset(&prompt, 0, sizeof(prompt));
    prompt.cbSize = 0u;
    prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT;
    CHECK(pI_CryptUIProtectFailure(&prompt, 0u) == G_ERROR_INVALID_PARAMETER);

    prompt.cbSize = 20u;
    CHECK(pI_CryptUIProtectFailure(&prompt, 0u) == G_ERROR_INVALID_PARAMETER);

    DWORD *short_sz = (DWORD *)(void *)(guard - 4);
    *short_sz = 20u;
    DWORD rc_short = pI_CryptUIProtectFailure(short_sz, 0u);
    CHECK(rc_short == G_ERROR_INVALID_PARAMETER || rc_short == G_ERROR_NOACCESS);

    DWORD *trunc = (DWORD *)(void *)(guard - 12);
    trunc[0] = (DWORD)sizeof(G_CRYPTPROTECT_PROMPTSTRUCT);
    trunc[1] = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT;
    DWORD rc_trunc = pI_CryptUIProtectFailure(trunc, 0u);
    CHECK(rc_trunc == G_ERROR_INVALID_PARAMETER || rc_trunc == G_ERROR_NOACCESS);

    /* dwPromptFlags == 0 or non-bit-0 flag -> returns 0 with no prompt even without hook. */
    memset(&prompt, 0, sizeof(prompt));
    prompt.cbSize = (DWORD)sizeof(prompt);
    prompt.dwPromptFlags = 0u;
    CHECK(pI_CryptUIProtectFailure(&prompt, 0u) == G_ERROR_SUCCESS);
    CHECK(pI_CryptUIProtectFailure(&prompt, G_CRYPTPROTECT_UI_FORBIDDEN) == G_ERROR_SUCCESS);

    prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_PROTECT;
    CHECK(pI_CryptUIProtectFailure(&prompt, 0u) == G_ERROR_SUCCESS);
    CHECK(pI_CryptUIProtectFailure(&prompt, G_CRYPTPROTECT_UI_FORBIDDEN) == G_ERROR_SUCCESS);

    /* Show bit set + (flags & 1) -> returns 0x52d without UI. */
    prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT;
    CHECK(pI_CryptUIProtectFailure(&prompt, G_CRYPTPROTECT_UI_FORBIDDEN) == G_ERROR_PASSWORD_RESTRICTION);

    prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT | G_CRYPTPROTECT_PROMPT_ON_PROTECT;
    CHECK(pI_CryptUIProtectFailure(&prompt, G_CRYPTPROTECT_UI_FORBIDDEN | 0x4u) == G_ERROR_PASSWORD_RESTRICTION);

    /* Show bit set + interactive UI required in headless session without hook -> 1459. */
    prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT;
    CHECK(pI_CryptUIProtectFailure(&prompt, 0u) == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* --------------------------------------------------------------------- */
    /* 2. Real same-thread WH_CALLWNDPROC modal warning observation & OK     */
    /* --------------------------------------------------------------------- */
    HWND owner = pCreateWindowExW(
        0, L"Static", L"Notice603Owner", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);
    g_owner_hwnd = owner;

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_notice_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. Non-showing combinations produce zero dialogs under active hook. */
    arm_idle();
    memset(&prompt, 0, sizeof(prompt));
    prompt.cbSize        = (DWORD)sizeof(prompt);
    prompt.dwPromptFlags = 0u;
    prompt.hwndApp       = owner;
    prompt.szPrompt      = L"Dummy unused prompt";
    CHECK(pI_CryptUIProtectFailure(&prompt, 0u) == G_ERROR_SUCCESS);
    CHECK(pI_CryptUIProtectFailure(&prompt, G_CRYPTPROTECT_UI_FORBIDDEN) == G_ERROR_SUCCESS);

    prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_PROTECT;
    CHECK(pI_CryptUIProtectFailure(&prompt, 0u) == G_ERROR_SUCCESS);

    prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT;
    CHECK(pI_CryptUIProtectFailure(&prompt, G_CRYPTPROTECT_UI_FORBIDDEN) == G_ERROR_PASSWORD_RESTRICTION);
    CHECK(g_unexpected_dialogs == 0);
    CHECK(pIsWindowEnabled(owner));

    /* 2b. Ownerless modal warning (hwndApp = NULL, szPrompt = NULL), clicked via IDOK BM_CLICK. */
    memset(&prompt, 0, sizeof(prompt));
    prompt.cbSize        = (DWORD)sizeof(prompt);
    prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT;
    prompt.hwndApp       = NULL;
    prompt.szPrompt      = NULL;
    arm_mode(MODE_CLICK_OK, NULL);
    CHECK(pI_CryptUIProtectFailure(&prompt, 0u) == G_ERROR_SUCCESS);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(wcscmp(g_cap_title, L"Data protection") == 0);
    CHECK(wcscmp(g_cap_msg, L"Windows could not unprotect the data.") == 0);
    CHECK(g_cap_ok_visible && g_cap_ok_enabled && !g_cap_has_cancel);

    /* 2c. Owned modal warning with extra non-bit0 flags and dummy szPrompt:
     *     verifies owner disable/re-enable and fixed warning title/message. */
    memset(&prompt, 0, sizeof(prompt));
    prompt.cbSize        = (DWORD)sizeof(prompt);
    prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT | G_CRYPTPROTECT_PROMPT_ON_PROTECT;
    prompt.hwndApp       = owner;
    prompt.szPrompt      = L"Dummy ignored notice text";
    arm_mode(MODE_CLICK_OK, owner);
    CHECK(pI_CryptUIProtectFailure(&prompt, 0x2u) == G_ERROR_SUCCESS);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(wcscmp(g_cap_title, L"Data protection") == 0);
    CHECK(wcscmp(g_cap_msg, L"Windows could not unprotect the data.") == 0);
    CHECK(g_cap_ok_visible && g_cap_ok_enabled && !g_cap_has_cancel);

    /* 2d. Exact-fit 24-byte struct ending at guard page + GetDesktopWindow() + WM_COMMAND(IDOK). */
    G_CRYPTPROTECT_PROMPTSTRUCT *exact_prompt =
        (G_CRYPTPROTECT_PROMPTSTRUCT *)(void *)(guard - sizeof(G_CRYPTPROTECT_PROMPTSTRUCT));
    memset(exact_prompt, 0, sizeof(*exact_prompt));
    exact_prompt->cbSize        = (DWORD)sizeof(*exact_prompt);
    exact_prompt->dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT;
    exact_prompt->hwndApp       = pGetDesktopWindow();
    exact_prompt->szPrompt      = NULL;
    arm_mode(MODE_COMMAND_OK, NULL);
    CHECK(pI_CryptUIProtectFailure(exact_prompt, 0u) == G_ERROR_SUCCESS);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(wcscmp(g_cap_title, L"Data protection") == 0);
    CHECK(wcscmp(g_cap_msg, L"Windows could not unprotect the data.") == 0);
    CHECK(g_cap_ok_visible && g_cap_ok_enabled);

    /* 2e. Odd (+1) unaligned 24-byte struct with sentinel bytes untouched. */
    BYTE odd_buf[sizeof(G_CRYPTPROTECT_PROMPTSTRUCT) + 4];
    memset(odd_buf, 0xCC, sizeof(odd_buf));
    G_CRYPTPROTECT_PROMPTSTRUCT odd_prompt;
    memset(&odd_prompt, 0, sizeof(odd_prompt));
    odd_prompt.cbSize        = (DWORD)sizeof(odd_prompt);
    odd_prompt.dwPromptFlags = G_CRYPTPROTECT_PROMPT_ON_UNPROTECT;
    odd_prompt.hwndApp       = NULL;
    odd_prompt.szPrompt      = NULL;
    memcpy(odd_buf + 1, &odd_prompt, sizeof(odd_prompt));

    arm_mode(MODE_CLICK_OK, NULL);
    CHECK(pI_CryptUIProtectFailure(odd_buf + 1, 0u) == G_ERROR_SUCCESS);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(odd_buf[0] == 0xCC && odd_buf[sizeof(odd_prompt) + 1] == 0xCC);
    CHECK(wcscmp(g_cap_title, L"Data protection") == 0);
    CHECK(wcscmp(g_cap_msg, L"Windows could not unprotect the data.") == 0);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(cryptui));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_notice603");
    return 0;
}
