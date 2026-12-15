// Dynamic Win64 guest test for verified WS03 SP2 x64 shlwapi.dll ordinal-only
// exports #482 (SHMessageBoxHelpA) and #483 (SHMessageBoxHelpW).
//
// Retail PE/PDB evidence:
// - WS03 SP2 x64 shlwapi.dll 6.0.3790.4603 (PDB EA1B523D743A47C193C1EE9094F33D8B2):
//   - #482 SHMessageBoxHelpA (RVA 0x6ba60)
//   - #483 SHMessageBoxHelpW (RVA 0x6bc20)
//   - Signature: int WINAPI SHMessageBoxHelpA/W(HWND, text, caption, UINT type,
//       HRESULT hr, const HRESULTHELPMAPPING *map, DWORD count)
//   - 24-byte mapping stride { HRESULT hr; DWORD pad; LPCSTR file; LPCSTR topic }
//     with ANSI char* file/topic even for #483 SHMessageBoxHelpW.
//   - First matching HRESULT wins; otherwise default ERROR_NO_NETWORK (0x800704c6)
//     maps to "tshoot00.chm>windefault" and "w0networking.htm".
//   - SHMessageBoxHelpA converts text/caption into WCHAR[1024]/WCHAR[256], empty
//     on conversion failure or NULL.
//   - DialogBoxParamA empty #131 wrapper owns the modal MessageBox; when matched,
//     ORs MB_HELP and appends "\n\nFor more information, click Help."; otherwise
//     strips MB_HELP without appending. WM_HELP invokes guest HtmlHelpA (#14)
//     with command 0 (HH_DISPLAY_TOPIC).
//   - Requires an actual modal user/guest choice even in headless mode (no
//     auto-accept or auto-cancel).
//
// Strictly guest-local; restores all temporary files and guest registry keys.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_ERROR_NOT_SUPPORTED                    50u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_INVALID_FLAGS                    1004u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_HR_NO_NETWORK                          ((HRESULT)0x800704C6u)
#define G_HR_FILE_NOT_FOUND                      ((HRESULT)0x80070002u)
#define G_HR_ACCESS_DENIED                       ((HRESULT)0x80070005u)
#define G_HR_FAIL                                ((HRESULT)0x80004005u)
#define G_HR_CLASSNOTREG                         ((HRESULT)0x80040154u)
#define G_HR_UNMATCHED                           ((HRESULT)0x8000FFFFu)

#define G_WH_CALLWNDPROC                         4
#define G_GW_OWNER                               4u

#define G_WM_CLOSE                               0x0010u
#define G_WM_SHOWWINDOW                          0x0018u
#define G_WM_HELP                                0x0053u
#define G_BM_CLICK                               0x00F5u
#define G_WM_KEYDOWN                             0x0100u
#define G_VK_F1                                  0x70u

#define G_IDOK                                   1
#define G_IDCANCEL                               2
#define G_IDRETRY                                4
#define G_IDYES                                  6
#define G_IDNO                                   7
#define G_IDHELP                                 9
#define G_IDTEXT                                 0xFFFF

#define G_MB_OK                                  0x00000000u
#define G_MB_OKCANCEL                            0x00000001u
#define G_MB_ABORTRETRYIGNORE                    0x00000002u
#define G_MB_YESNOCANCEL                         0x00000003u
#define G_MB_YESNO                               0x00000004u
#define G_MB_USERICON                            0x00000080u
#define G_MB_DEFBUTTON3                          0x00000200u
#define G_MB_SYSTEMMODAL                         0x00001000u
#define G_MB_TASKMODAL                           0x00002000u
#define G_MB_HELP                                0x00004000u
#define G_MB_DEFAULT_DESKTOP_ONLY                0x00020000u
#define G_MB_SERVICE_NOTIFICATION                0x00200000u

#define G_HH_DISPLAY_TOPIC                       0u

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

typedef struct {
    HRESULT hr;
    DWORD   pad;
    LPCSTR  pszFile;
    LPCSTR  pszTopic;
} G_HR_HELP_MAP;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");
_Static_assert(sizeof(G_HR_HELP_MAP) == 24, "24-byte mapping stride");
_Static_assert(offsetof(G_HR_HELP_MAP, hr) == 0, "hr offset");
_Static_assert(offsetof(G_HR_HELP_MAP, pszFile) == 8, "pszFile offset");
_Static_assert(offsetof(G_HR_HELP_MAP, pszTopic) == 16, "pszTopic offset");

typedef int     (WINAPI *fn_SHMessageBoxHelpA)(HWND, LPCSTR, LPCSTR, UINT, HRESULT, const void *, DWORD);
typedef int     (WINAPI *fn_SHMessageBoxHelpW)(HWND, LPCWSTR, LPCWSTR, UINT, HRESULT, const void *, DWORD);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindow)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HWND    (WINAPI *fn_GetWindow)(HWND, UINT);
typedef HWND    (WINAPI *fn_GetDesktopWindow)(void);
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetDlgCtrlID)(HWND);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef HWND    (WINAPI *fn_GetFocus)(void);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_EndDialog)(HWND, INT_PTR);

typedef LONG    (WINAPI *fn_RegCreateKeyExA)(
    HKEY, LPCSTR, DWORD, LPSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_RegSetValueExA)(HKEY, LPCSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_RegCloseKey)(HKEY);
typedef LONG    (WINAPI *fn_RegDeleteTreeA)(HKEY, LPCSTR);

static const char kHhClsidRoot[] = "CLSID\\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}";
static const char kHhInprocKey[] = "CLSID\\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}\\InprocServer32";
static const WCHAR kHelpSuffix[] = L"\n\nFor more information, click Help.";

static fn_SHMessageBoxHelpW  g_SHMessageBoxHelpW;
static fn_DefWindowProcW     g_DefWindowProcW;
static fn_DestroyWindow      g_DestroyWindow;
static fn_IsWindow           g_IsWindow;
static fn_IsWindowEnabled    g_IsWindowEnabled;
static fn_GetWindow          g_GetWindow;
static fn_CallNextHookEx     g_CallNextHookEx;
static fn_GetDlgItem         g_GetDlgItem;
static fn_GetDlgCtrlID       g_GetDlgCtrlID;
static fn_GetWindowTextW     g_GetWindowTextW;
static fn_GetFocus           g_GetFocus;
static fn_PostMessageW       g_PostMessageW;
static fn_SendMessageW       g_SendMessageW;
static fn_EndDialog          g_EndDialog;

// ---- Helpers ----

static void put_u16(BYTE *p, uint16_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put_u32(BYTE *p, uint32_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
    p[2] = (BYTE)((v >> 16) & 0xFFu);
    p[3] = (BYTE)((v >> 24) & 0xFFu);
}

static void put_u64(BYTE *p, uint64_t v) {
    put_u32(p, (uint32_t)(v & 0xFFFFFFFFu));
    put_u32(p + 4, (uint32_t)(v >> 32));
}

static void copy_ansi_bounded(char *dst, size_t cap, LPCSTR src) {
    if (!dst || cap == 0u) return;
    dst[0] = '\0';
    if (!src) return;
    size_t i = 0u;
    while (i + 1u < cap && src[i] != '\0') {
        dst[i] = src[i];
        i++;
    }
    dst[i] = '\0';
}

// ---- Guest HtmlHelpA (#14) & sentinel HtmlHelpW (#15) capture ----

#define MAX_HH_CALLS 8

typedef struct {
    int     calls;
    int     w_calls;
    HWND    hwnd[MAX_HH_CALLS];
    BOOL    hwnd_valid[MAX_HH_CALLS];
    UINT    cmd[MAX_HH_CALLS];
    int     file_nonnull[MAX_HH_CALLS];
    int     topic_nonnull[MAX_HH_CALLS];
    char    file[MAX_HH_CALLS][256];
    char    topic[MAX_HH_CALLS][256];
    HWND    ret_hwnd;

    // Reentrancy / lifetime hooks triggered from inside HtmlHelpA:
    BOOL    run_nested;
    HWND    nested_owner;
    int     nested_result;
    BOOL    end_msgbox_on_help;
    INT_PTR end_msgbox_code;
    BOOL    destroy_owner_on_help;
    HWND    owner_to_destroy;
    HWND    active_msgbox_hwnd;
} HhCapture;

static HhCapture g_hh;

static HWND WINAPI guest_htmlhelp_a(HWND hwnd, LPCSTR pszFile, UINT uCommand, DWORD_PTR dwData) {
    if (g_hh.calls < MAX_HH_CALLS) {
        int idx = g_hh.calls++;
        g_hh.hwnd[idx] = hwnd;
        g_hh.hwnd_valid[idx] = (hwnd == NULL || g_IsWindow(hwnd)) ? TRUE : FALSE;
        g_hh.cmd[idx] = uCommand;
        g_hh.file_nonnull[idx] = (pszFile != NULL) ? 1 : 0;
        g_hh.topic_nonnull[idx] = (dwData != 0u) ? 1 : 0;
        copy_ansi_bounded(g_hh.file[idx], sizeof(g_hh.file[idx]), pszFile);
        copy_ansi_bounded(g_hh.topic[idx], sizeof(g_hh.topic[idx]), (LPCSTR)(uintptr_t)dwData);
    } else {
        g_hh.calls++;
    }

    if (g_hh.destroy_owner_on_help) {
        g_hh.destroy_owner_on_help = FALSE;
        HWND victim = g_hh.owner_to_destroy;
        g_hh.owner_to_destroy = NULL;
        if (victim != NULL) {
            g_DestroyWindow(victim);
        }
        return g_hh.ret_hwnd;
    }

    if (g_hh.end_msgbox_on_help) {
        g_hh.end_msgbox_on_help = FALSE;
        HWND target = g_hh.active_msgbox_hwnd;
        if (target != NULL && g_IsWindow(target)) {
            g_EndDialog(target, g_hh.end_msgbox_code);
        }
        return g_hh.ret_hwnd;
    }

    if (g_hh.run_nested) {
        g_hh.run_nested = FALSE;
        HWND nested_owner = g_hh.nested_owner;
        g_hh.nested_owner = NULL;
        HWND outer_dlg = g_hh.active_msgbox_hwnd;

        static const G_HR_HELP_MAP kInnerMap[1] = {
            { G_HR_FAIL, 0x55667788u, "inner.chm>sub", "inner_topic.htm" }
        };
        g_hh.nested_result = g_SHMessageBoxHelpW(
            nested_owner,
            L"Inner modal body",
            L"InnerCap",
            G_MB_YESNO,
            G_HR_FAIL,
            kInnerMap,
            1u
        );
        if (outer_dlg != NULL && g_IsWindow(outer_dlg)) {
            g_PostMessageW(outer_dlg, G_WM_CLOSE, 0, 0);
        }
    }

    return g_hh.ret_hwnd;
}

static HWND WINAPI guest_htmlhelp_w(HWND hwnd, LPCWSTR pszFile, UINT uCommand, DWORD_PTR dwData) {
    (void)hwnd;
    (void)pszFile;
    (void)uCommand;
    (void)dwData;
    g_hh.w_calls++;
    return NULL;
}

// ---- Synthetic Win64 PE32+ hhctrl DLL exporting #14 (HtmlHelpA) and #15 (HtmlHelpW) ----

static int write_hhctrl_test_dll(const char *path) {
    BYTE *img = (BYTE *)VirtualAlloc(NULL, 0x3000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!img) {
        return 0;
    }
    memset(img, 0, 0x3000u);

    // DOS & PE32+ headers (1:1 file offset == RVA layout, matching port-loader).
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // AMD64
    put_u16(img + 0x86, 2u);      // .text, .rdata
    put_u32(img + 0x88, 0x67004340u);
    put_u16(img + 0x94, 0xF0u);   // SizeOfOptionalHeader
    put_u16(img + 0x96, 0x2022u); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE | DLL

    const size_t opt = 0x98u;
    put_u16(img + opt, 0x020Bu);          // PE32+
    put_u32(img + opt + 16, 0x1000u);     // AddressOfEntryPoint = DllMain
    put_u32(img + opt + 20, 0x1000u);     // BaseOfCode
    put_u64(img + opt + 24, 0x182100000ULL);
    put_u32(img + opt + 32, 0x1000u);     // SectionAlignment
    put_u32(img + opt + 36, 0x1000u);     // FileAlignment
    put_u16(img + opt + 40, 6u);
    put_u16(img + opt + 48, 6u);
    put_u32(img + opt + 56, 0x3000u);     // SizeOfImage
    put_u32(img + opt + 60, 0x400u);      // SizeOfHeaders
    put_u16(img + opt + 68, 3u);          // CUI
    put_u16(img + opt + 70, 0x0160u);     // DYNAMIC_BASE | NX_COMPAT | HIGH_ENTROPY_VA
    put_u32(img + opt + 108, 16u);        // NumberOfRvaAndSizes
    // DataDirectory[0] = Export Directory @ 0x2000 (size 0x80)
    put_u32(img + opt + 112, 0x2000u);
    put_u32(img + opt + 116, 0x80u);

    // Section 0: .text @ RVA 0x1000
    const size_t sec0 = opt + 0xF0u;
    memcpy(img + sec0, ".text", 5);
    put_u32(img + sec0 + 8, 0x1000u);
    put_u32(img + sec0 + 12, 0x1000u);
    put_u32(img + sec0 + 16, 0x1000u);
    put_u32(img + sec0 + 20, 0x1000u);
    put_u32(img + sec0 + 36, 0x60000020u); // CODE | EXECUTE | READ

    // Section 1: .rdata @ RVA 0x2000
    const size_t sec1 = sec0 + 40u;
    memcpy(img + sec1, ".rdata", 6);
    put_u32(img + sec1 + 8, 0x1000u);
    put_u32(img + sec1 + 12, 0x2000u);
    put_u32(img + sec1 + 16, 0x1000u);
    put_u32(img + sec1 + 20, 0x2000u);
    put_u32(img + sec1 + 36, 0x40000040u); // INITIALIZED_DATA | READ

    // DllMain @ 0x1000: mov eax, 1; ret
    static const BYTE kDllMain[] = { 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3 };
    memcpy(img + 0x1000u, kDllMain, sizeof(kDllMain));

    // Export #14 (HtmlHelpA) @ 0x1020: mov rax, &guest_htmlhelp_a; jmp rax
    BYTE tramp_a[12];
    tramp_a[0] = 0x48u;
    tramp_a[1] = 0xB8u;
    put_u64(tramp_a + 2, (uint64_t)(uintptr_t)&guest_htmlhelp_a);
    tramp_a[10] = 0xFFu;
    tramp_a[11] = 0xE0u;
    memcpy(img + 0x1020u, tramp_a, sizeof(tramp_a));

    // Export #15 (HtmlHelpW) @ 0x1060: mov rax, &guest_htmlhelp_w; jmp rax
    BYTE tramp_w[12];
    tramp_w[0] = 0x48u;
    tramp_w[1] = 0xB8u;
    put_u64(tramp_w + 2, (uint64_t)(uintptr_t)&guest_htmlhelp_w);
    tramp_w[10] = 0xFFu;
    tramp_w[11] = 0xE0u;
    memcpy(img + 0x1060u, tramp_w, sizeof(tramp_w));

    // Export Directory @ 0x2000: Base = 14, NumberOfFunctions = 2 (ordinals 14 & 15)
    put_u32(img + 0x2000u + 12, 0x2060u); // Name RVA
    put_u32(img + 0x2000u + 16, 14u);     // Base = 14
    put_u32(img + 0x2000u + 20, 2u);      // NumberOfFunctions = 2
    put_u32(img + 0x2000u + 24, 0u);      // NumberOfNames = 0 (ordinal-only)
    put_u32(img + 0x2000u + 28, 0x2040u); // AddressOfFunctions
    put_u32(img + 0x2040u, 0x1020u);      // ord 14 -> HtmlHelpA
    put_u32(img + 0x2044u, 0x1060u);      // ord 15 -> HtmlHelpW
    memcpy(img + 0x2060u, "zero_help434_hhctrl.dll", 24);

    HANDLE h = CreateFileA(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    int ok = 0;
    if (h != INVALID_HANDLE_VALUE) {
        DWORD written = 0;
        ok = WriteFile(h, img, 0x3000u, &written, NULL) && written == 0x3000u;
        CloseHandle(h);
    }
    VirtualFree(img, 0, MEM_RELEASE);
    return ok;
}

static int register_hhctrl_path(
    fn_RegCreateKeyExA pCreate,
    fn_RegSetValueExA  pSet,
    fn_RegCloseKey     pClose,
    const char        *dll_path
) {
    HKEY hkey = NULL;
    if (pCreate(HKEY_CLASSES_ROOT, kHhInprocKey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, NULL) != 0) {
        return 0;
    }
    LONG rc = pSet(hkey, "", 0, REG_SZ, (const BYTE *)dll_path, (DWORD)(strlen(dll_path) + 1u));
    pClose(hkey);
    return rc == 0 ? 1 : 0;
}

// ---- Owner WndProc & WH_CALLWNDPROC Modal Driver ----

static int g_owner_wm_help_count = 0;

static LRESULT CALLBACK owner_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == G_WM_HELP) {
        g_owner_wm_help_count++;
        return 1;
    }
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

enum {
    MODE_NONE            = 0,
    MODE_DEFAULT_YESNO   = 1,
    MODE_HELP_CLOSE      = 2,
    MODE_HELP_OK         = 3,
    MODE_HELP_YES        = 4,
    MODE_NOHELP_OK       = 5,
    MODE_NOHELP_YESNO    = 6,
    MODE_NESTED_OUTER    = 7,
    MODE_NESTED_INNER    = 8,
    MODE_END_IN_HELP     = 9,
    MODE_DESTROY_OWNER   = 10
};

static int   g_mode_queue[8];
static int   g_mode_head = 0;
static int   g_mode_tail = 0;
static HWND  g_check_owner = NULL;

static HWND  g_cap_dlg = NULL;
static HWND  g_cap_wrap = NULL;
static HWND  g_cap_wrap_owner = NULL;
static BOOL  g_cap_wrap_empty = FALSE;
static BOOL  g_cap_wrap_is_window = FALSE;
static BOOL  g_cap_has_help_btn = FALSE;
static int   g_cap_focus_id = 0;
static BOOL  g_cap_owner_disabled = FALSE;
static WCHAR g_cap_title[512];
static WCHAR g_cap_body[2048];

static WCHAR g_inner_title[256];
static WCHAR g_inner_body[512];
static BOOL  g_inner_has_help_btn = FALSE;

static void reset_capture(void) {
    memset(&g_hh, 0, sizeof(g_hh));
    g_hh.ret_hwnd = (HWND)(uintptr_t)0x00004340u;
    g_owner_wm_help_count = 0;
    g_mode_head = 0;
    g_mode_tail = 0;
    g_check_owner = NULL;
    g_cap_dlg = NULL;
    g_cap_wrap = NULL;
    g_cap_wrap_owner = NULL;
    g_cap_wrap_empty = FALSE;
    g_cap_wrap_is_window = FALSE;
    g_cap_has_help_btn = FALSE;
    g_cap_focus_id = 0;
    g_cap_owner_disabled = FALSE;
    g_cap_title[0] = 0;
    g_cap_body[0] = 0;
    g_inner_title[0] = 0;
    g_inner_body[0] = 0;
    g_inner_has_help_btn = FALSE;
}

static void push_mode(int mode) {
    g_mode_queue[g_mode_tail++] = mode;
}

static LRESULT CALLBACK driver_callwndproc_hook(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && lp != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lp;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            HWND htxt = g_GetDlgItem(hdlg, G_IDTEXT);
            if (htxt != NULL && g_mode_head < g_mode_tail) {
                int mode = g_mode_queue[g_mode_head++];
                if (mode == MODE_NESTED_INNER) {
                    g_GetWindowTextW(hdlg, g_inner_title, (int)(sizeof(g_inner_title) / sizeof(WCHAR)));
                    g_GetWindowTextW(htxt, g_inner_body, (int)(sizeof(g_inner_body) / sizeof(WCHAR)));
                    HWND hhelp = g_GetDlgItem(hdlg, G_IDHELP);
                    HWND hyes  = g_GetDlgItem(hdlg, G_IDYES);
                    g_inner_has_help_btn = (hhelp != NULL) ? TRUE : FALSE;
                    if (hhelp) g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                    if (hyes)  g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                    return g_CallNextHookEx(NULL, code, wp, lp);
                }

                g_cap_dlg = hdlg;
                g_cap_wrap = g_GetWindow(hdlg, G_GW_OWNER);
                g_cap_wrap_is_window = (g_cap_wrap != NULL && g_IsWindow(g_cap_wrap)) ? TRUE : FALSE;
                g_cap_wrap_owner = (g_cap_wrap != NULL) ? g_GetWindow(g_cap_wrap, G_GW_OWNER) : NULL;
                g_cap_wrap_empty = (g_cap_wrap != NULL && g_GetDlgItem(g_cap_wrap, G_IDTEXT) == NULL) ? TRUE : FALSE;
                g_GetWindowTextW(hdlg, g_cap_title, (int)(sizeof(g_cap_title) / sizeof(WCHAR)));
                g_GetWindowTextW(htxt, g_cap_body, (int)(sizeof(g_cap_body) / sizeof(WCHAR)));
                HWND hhelp = g_GetDlgItem(hdlg, G_IDHELP);
                g_cap_has_help_btn = (hhelp != NULL) ? TRUE : FALSE;
                HWND hfocus = g_GetFocus();
                g_cap_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;
                if (g_check_owner != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_check_owner);
                }

                if (mode == MODE_DEFAULT_YESNO) {
                    HWND hyes = g_GetDlgItem(hdlg, G_IDYES);
                    HWND hno  = g_GetDlgItem(hdlg, G_IDNO);
                    if (hhelp && hyes && hno) {
                        // 1. Click Help button -> WM_HELP to #131 wrapper -> HtmlHelpA #14 cmd 0.
                        g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                        // 2. Non-repeat F1 on child button -> second HtmlHelpA #14 cmd 0.
                        g_PostMessageW(hyes, G_WM_KEYDOWN, G_VK_F1, 1);
                        // 3. Autorepeat F1 (bit 30 set) -> ignored.
                        g_PostMessageW(hyes, G_WM_KEYDOWN, G_VK_F1, 0x40000001);
                        // 4. WM_CLOSE on MB_YESNO -> ignored.
                        g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                        // 5. Click No -> dismisses returning IDNO.
                        g_PostMessageW(hno, G_BM_CLICK, 0, 0);
                    }
                } else if (mode == MODE_HELP_CLOSE) {
                    if (hhelp) g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (mode == MODE_HELP_OK) {
                    HWND hok = g_GetDlgItem(hdlg, G_IDOK);
                    if (hhelp) g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                    if (hok)   g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_HELP_YES) {
                    HWND hyes = g_GetDlgItem(hdlg, G_IDYES);
                    if (hhelp) g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                    if (hyes)  g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_NOHELP_OK) {
                    HWND hok = g_GetDlgItem(hdlg, G_IDOK);
                    if (hok) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_NOHELP_YESNO) {
                    HWND hyes = g_GetDlgItem(hdlg, G_IDYES);
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                    if (hyes) g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_NESTED_OUTER) {
                    g_hh.active_msgbox_hwnd = hdlg;
                    if (hhelp) g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_END_IN_HELP) {
                    g_hh.active_msgbox_hwnd = hdlg;
                    if (hhelp) g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_DESTROY_OWNER) {
                    g_SendMessageW(hdlg, G_WM_HELP, 0, 0);
                    if (g_IsWindow(hdlg)) {
                        g_SendMessageW(hdlg, G_WM_HELP, 0, 0);
                        HWND hok = g_GetDlgItem(hdlg, G_IDOK);
                        if (hok) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                    }
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wp, lp);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE lw  = LoadLibraryW(L"shlwapi.dll");
    CHECK(k32 && u32 && adv && lw);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32)
          && is_port_builtin(adv) && is_port_builtin(lw));

    // 0. Strict ordinal-only (-noname) resolution for #482 and #483.
    fn_SHMessageBoxHelpA pHelpA =
        (fn_SHMessageBoxHelpA)(void *)GetProcAddress(lw, MAKEINTRESOURCEA(482));
    fn_SHMessageBoxHelpW pHelpW =
        (fn_SHMessageBoxHelpW)(void *)GetProcAddress(lw, MAKEINTRESOURCEA(483));
    CHECK(pHelpA != NULL && pHelpW != NULL && (void *)pHelpA != (void *)pHelpW);
    CHECK(GetProcAddress(lw, "SHMessageBoxHelpA") == NULL);
    CHECK(GetProcAddress(lw, "SHMessageBoxHelpW") == NULL);
    CHECK(GetProcAddress(lw, "#482") == NULL);
    CHECK(GetProcAddress(lw, "#483") == NULL);

    GET(u32, fn_RegisterClassExW, RegisterClassExW);
    GET(u32, fn_UnregisterClassW, UnregisterClassW);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_DefWindowProcW, DefWindowProcW);
    GET(u32, fn_IsWindow, IsWindow);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_GetWindow, GetWindow);
    GET(u32, fn_GetDesktopWindow, GetDesktopWindow);
    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_EndDialog, EndDialog);

    GET(adv, fn_RegCreateKeyExA, RegCreateKeyExA);
    GET(adv, fn_RegSetValueExA, RegSetValueExA);
    GET(adv, fn_RegCloseKey, RegCloseKey);
    GET(adv, fn_RegDeleteTreeA, RegDeleteTreeA);

    g_SHMessageBoxHelpW = pHelpW;
    g_DefWindowProcW    = pDefWindowProcW;
    g_DestroyWindow     = pDestroyWindow;
    g_IsWindow          = pIsWindow;
    g_IsWindowEnabled   = pIsWindowEnabled;
    g_GetWindow         = pGetWindow;
    g_CallNextHookEx    = pCallNextHookEx;
    g_GetDlgItem        = pGetDlgItem;
    g_GetDlgCtrlID      = pGetDlgCtrlID;
    g_GetWindowTextW    = pGetWindowTextW;
    g_GetFocus          = pGetFocus;
    g_PostMessageW      = pPostMessageW;
    g_SendMessageW      = pSendMessageW;
    g_EndDialog         = pEndDialog;

    // Guard-page setup with 0x4000 (16 KB) Apple Silicon host page stride.
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    static const G_HR_HELP_MAP kBasicMap[1] = {
        { G_HR_ACCESS_DENIED, 0u, "basic.chm>main", "access.htm" }
    };

    // 1. Headless refusal WITHOUT any guest hook (NO auto-accept / NO auto-cancel).
    CHECK(pHelpW(NULL, L"Net", L"Cap", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pHelpW(NULL, L"UnmatchedOK", L"Cap", G_MB_OK, G_HR_UNMATCHED, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pHelpW(NULL, L"UnmatchedHelp", L"Cap", G_MB_OK | G_MB_HELP, G_HR_UNMATCHED, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pHelpW(NULL, L"Mapped", L"Cap", G_MB_OKCANCEL, G_HR_ACCESS_DENIED, kBasicMap, 1u) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    CHECK(pHelpA(NULL, "Net", "Cap", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pHelpA(NULL, "UnmatchedOK", "Cap", G_MB_OK, G_HR_UNMATCHED, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pHelpA(NULL, "Mapped", "Cap", G_MB_YESNO, G_HR_ACCESS_DENIED, kBasicMap, 1u) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    // 2. Write & register synthetic Win64 PE32+ hhctrl DLL, create owner window, install WH_CALLWNDPROC.
    pRegDeleteTreeA(HKEY_CLASSES_ROOT, kHhClsidRoot);
    char tmp_a[MAX_PATH];
    DWORD tlen = GetTempPathA(MAX_PATH, tmp_a);
    CHECK(tlen > 0u && tlen < (DWORD)(MAX_PATH - 40));
    char dll_path[MAX_PATH];
    snprintf(dll_path, sizeof(dll_path), "%szero_help434_hhctrl.dll", tmp_a);
    CHECK(write_hhctrl_test_dll(dll_path));
    CHECK(register_hhctrl_path(pRegCreateKeyExA, pRegSetValueExA, pRegCloseKey, dll_path));

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = owner_wndproc;
    wc.hInstance     = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroHelp434Owner";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND owner = pCreateWindowExW(
        0, wc.lpszClassName, L"Owner434", WS_POPUP | WS_VISIBLE,
        0, 0, 120, 40, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(owner != NULL);
    HWND desktop = pGetDesktopWindow();

    HHOOK hhk = pSetWindowsHookExW(
        G_WH_CALLWNDPROC, (void *)driver_callwndproc_hook, NULL, GetCurrentThreadId()
    );
    CHECK(hhk != NULL);

    // 2a. Negative validation & checked unaligned / PAGE_NOACCESS guard boundaries (with active hook).
    CHECK(pHelpW((HWND)(uintptr_t)0xDEADBEEFu, L"Body", L"Cap", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);
    CHECK(pHelpA((HWND)(uintptr_t)0xDEADBEEFu, "Body", "Cap", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    CHECK(pHelpW(NULL, L"Body", L"Cap", 7u, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_FLAGS);
    CHECK(pHelpW(NULL, L"Body", L"Cap", G_MB_SYSTEMMODAL | G_MB_TASKMODAL, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_FLAGS);
    CHECK(pHelpW(NULL, L"Body", L"Cap", G_MB_DEFAULT_DESKTOP_ONLY, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(pHelpW(NULL, L"Body", L"Cap", G_MB_SERVICE_NOTIFICATION, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(pHelpW(NULL, L"Body", L"Cap", G_MB_USERICON, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    CHECK(pHelpW(NULL, (LPCWSTR)(const void *)guard, L"Cap", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    CHECK(pHelpW(NULL, L"Body", (LPCWSTR)(const void *)guard, G_MB_OK, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    // Unterminated UTF-16 string straddling guard boundary.
    WCHAR *straddle_w = (WCHAR *)(void *)(guard - 8);
    straddle_w[0] = L'A'; straddle_w[1] = L'B'; straddle_w[2] = L'C'; straddle_w[3] = L'D';
    CHECK(pHelpW(NULL, straddle_w, L"Cap", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    // Map at guard, straddling guard (-12 bytes), and 2nd entry hitting guard (-24 bytes, count=2).
    CHECK(pHelpW(NULL, L"Body", L"Cap", G_MB_OK, G_HR_ACCESS_DENIED, guard, 1u) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    CHECK(pHelpA(NULL, "Body", "Cap", G_MB_OK, G_HR_ACCESS_DENIED, guard, 1u) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    memset(guard - 12, 0, 12);
    CHECK(pHelpW(NULL, L"Body", L"Cap", G_MB_OK, G_HR_ACCESS_DENIED, guard - 12, 1u) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    G_HR_HELP_MAP miss_entry;
    memset(&miss_entry, 0, sizeof(miss_entry));
    miss_entry.hr = G_HR_FILE_NOT_FOUND;
    miss_entry.pszFile = "miss.chm";
    miss_entry.pszTopic = "miss.htm";
    memcpy(guard - sizeof(G_HR_HELP_MAP), &miss_entry, sizeof(miss_entry));
    CHECK(pHelpW(NULL, L"Body", L"Cap", G_MB_OK, G_HR_ACCESS_DENIED, guard - sizeof(G_HR_HELP_MAP), 2u) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    // Huge count with guard-bounded map must fail cleanly without hanging or crashing.
    CHECK(pHelpW(NULL, L"Body", L"Cap", G_MB_OK, G_HR_ACCESS_DENIED, guard - sizeof(G_HR_HELP_MAP), 0x10000000u) == 0);
    DWORD err_huge = GetLastError();
    CHECK(err_huge == G_ERROR_NOACCESS || err_huge == G_ERROR_INVALID_PARAMETER);

    // Guard-page ANSI text/caption on SHMessageBoxHelpA must never fault (returns 0 or empty string).
    reset_capture();
    push_mode(MODE_HELP_OK);
    int r_ga1 = pHelpA(owner, (LPCSTR)(const void *)guard, "Cap", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u);
    CHECK((r_ga1 == 0 && GetLastError() == G_ERROR_NOACCESS)
          || (r_ga1 == G_IDOK && wcscmp(g_cap_body, kHelpSuffix) == 0));
    reset_capture();
    push_mode(MODE_HELP_OK);
    int r_ga2 = pHelpA(owner, "Body", (LPCSTR)(const void *)guard, G_MB_OK, G_HR_NO_NETWORK, NULL, 0u);
    CHECK((r_ga2 == 0 && GetLastError() == G_ERROR_NOACCESS)
          || (r_ga2 == G_IDOK && wcscmp(g_cap_title, L"") == 0));

    // 2b. SHMessageBoxHelpW default ERROR_NO_NETWORK (0x800704c6) -> tshoot00.chm>windefault / w0networking.htm.
    // Verifies empty #131 wrapper owns MessageBox, MB_HELP OR'd even though caller omitted it,
    // suffix appended, MB_DEFBUTTON3 focuses IDHELP, IDHELP click + non-repeat F1 invoke HtmlHelpA #14 cmd 0,
    // autorepeat F1 and WM_CLOSE on MB_YESNO ignored, owner disabled/restored, owner does NOT get WM_HELP.
    reset_capture();
    g_check_owner = owner;
    push_mode(MODE_DEFAULT_YESNO);
    int r = pHelpW(
        owner,
        L"Network unreachable.",
        L"Net Err",
        G_MB_YESNO | G_MB_DEFBUTTON3,
        G_HR_NO_NETWORK,
        NULL,
        0u
    );
    CHECK(r == G_IDNO);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_cap_dlg != NULL && !pIsWindow(g_cap_dlg));
    CHECK(g_cap_wrap != NULL && g_cap_wrap != owner && g_cap_wrap_is_window && !pIsWindow(g_cap_wrap));
    CHECK(g_cap_wrap_empty);
    CHECK(g_cap_wrap_owner == owner);
    CHECK(g_cap_has_help_btn);
    CHECK(g_cap_focus_id == G_IDHELP);
    CHECK(wcscmp(g_cap_title, L"Net Err") == 0);
    CHECK(wcscmp(g_cap_body, L"Network unreachable.\n\nFor more information, click Help.") == 0);
    CHECK(g_owner_wm_help_count == 0);
    CHECK(g_hh.w_calls == 0);
    CHECK(g_hh.calls == 2);
    for (int i = 0; i < 2; i++) {
        CHECK(g_hh.hwnd_valid[i]);
        CHECK(g_hh.hwnd[i] == NULL || g_hh.hwnd[i] == g_cap_wrap
              || g_hh.hwnd[i] == owner || g_hh.hwnd[i] == desktop);
        CHECK(g_hh.cmd[i] == G_HH_DISPLAY_TOPIC);
        CHECK(g_hh.file_nonnull[i] && strcmp(g_hh.file[i], "tshoot00.chm>windefault") == 0);
        CHECK(g_hh.topic_nonnull[i] && strcmp(g_hh.topic[i], "w0networking.htm") == 0);
    }

    // 3. SHMessageBoxHelpW custom 24-byte ANSI mapping: unaligned (+1), non-zero pad,
    // first-matching HR wins over duplicate, custom map overrides default 0x800704c6,
    // and exact-fit guard boundary fallback to default 0x800704c6.
    G_HR_HELP_MAP custom_entries[4];
    memset(custom_entries, 0, sizeof(custom_entries));
    custom_entries[0].hr       = G_HR_FILE_NOT_FOUND;
    custom_entries[0].pad      = 0x11111111u;
    custom_entries[0].pszFile  = NULL;
    custom_entries[0].pszTopic = NULL;

    custom_entries[1].hr       = G_HR_ACCESS_DENIED;
    custom_entries[1].pad      = 0x22222222u;
    custom_entries[1].pszFile  = "first.chm>main";
    custom_entries[1].pszTopic = "access_first.htm";

    custom_entries[2].hr       = G_HR_ACCESS_DENIED;
    custom_entries[2].pad      = 0x33333333u;
    custom_entries[2].pszFile  = "second.chm>dup";
    custom_entries[2].pszTopic = "access_second.htm";

    custom_entries[3].hr       = G_HR_NO_NETWORK;
    custom_entries[3].pad      = 0x44444444u;
    custom_entries[3].pszFile  = "override_net.chm>win";
    custom_entries[3].pszTopic = "custom_net.htm";

    BYTE odd_map[sizeof(custom_entries) + 2u];
    memset(odd_map, 0xCC, sizeof(odd_map));
    memcpy(odd_map + 1, custom_entries, sizeof(custom_entries));

    static const WCHAR kOddBodyW[] = L"Access denied.";
    static const WCHAR kOddCapW[]  = L"PermCap";
    BYTE odd_body_w[sizeof(kOddBodyW) + 2u];
    BYTE odd_cap_w[sizeof(kOddCapW) + 2u];
    memset(odd_body_w, 0xAA, sizeof(odd_body_w));
    memset(odd_cap_w, 0xBB, sizeof(odd_cap_w));
    memcpy(odd_body_w + 1, kOddBodyW, sizeof(kOddBodyW));
    memcpy(odd_cap_w + 1, kOddCapW, sizeof(kOddCapW));

    // 3a. First matching HR wins (entry [1], NOT duplicate entry [2]), unaligned map/text/caption.
    reset_capture();
    g_check_owner = owner;
    push_mode(MODE_HELP_CLOSE);
    r = pHelpW(
        owner,
        (LPCWSTR)(const void *)(odd_body_w + 1),
        (LPCWSTR)(const void *)(odd_cap_w + 1),
        G_MB_OKCANCEL,
        G_HR_ACCESS_DENIED,
        odd_map + 1,
        4u
    );
    CHECK(r == G_IDCANCEL);
    CHECK(odd_map[0] == 0xCC && odd_map[sizeof(odd_map) - 1u] == 0xCC);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_cap_has_help_btn);
    CHECK(wcscmp(g_cap_title, L"PermCap") == 0);
    CHECK(wcscmp(g_cap_body, L"Access denied.\n\nFor more information, click Help.") == 0);
    CHECK(g_owner_wm_help_count == 0 && g_hh.w_calls == 0 && g_hh.calls == 1);
    CHECK(g_hh.cmd[0] == G_HH_DISPLAY_TOPIC);
    CHECK(strcmp(g_hh.file[0], "first.chm>main") == 0);
    CHECK(strcmp(g_hh.topic[0], "access_first.htm") == 0);

    // 3b. Custom map entry [3] overrides built-in default ERROR_NO_NETWORK (0x800704c6).
    reset_capture();
    push_mode(MODE_HELP_OK);
    r = pHelpW(owner, L"Override net", L"OverrideCap", G_MB_OK, G_HR_NO_NETWORK, odd_map + 1, 4u);
    CHECK(r == G_IDOK);
    CHECK(g_cap_has_help_btn);
    CHECK(wcscmp(g_cap_body, L"Override net\n\nFor more information, click Help.") == 0);
    CHECK(g_hh.w_calls == 0 && g_hh.calls == 1);
    CHECK(g_hh.cmd[0] == G_HH_DISPLAY_TOPIC);
    CHECK(strcmp(g_hh.file[0], "override_net.chm>win") == 0);
    CHECK(strcmp(g_hh.topic[0], "custom_net.htm") == 0);

    // 3c. Exact-fit 2-entry map ending right at guard page without 0x800704c6 -> falls back to default.
    G_HR_HELP_MAP no_net_map[2];
    memset(no_net_map, 0, sizeof(no_net_map));
    no_net_map[0].hr = G_HR_FILE_NOT_FOUND;
    no_net_map[0].pszFile = "fnf.chm";
    no_net_map[0].pszTopic = "fnf.htm";
    no_net_map[1].hr = G_HR_ACCESS_DENIED;
    no_net_map[1].pszFile = "ad.chm";
    no_net_map[1].pszTopic = "ad.htm";
    memcpy(guard - sizeof(no_net_map), no_net_map, sizeof(no_net_map));

    reset_capture();
    push_mode(MODE_HELP_OK);
    r = pHelpW(
        owner, L"Fallback net", L"FbCap", G_MB_OK, G_HR_NO_NETWORK,
        guard - sizeof(no_net_map), 2u
    );
    CHECK(r == G_IDOK);
    CHECK(g_cap_has_help_btn);
    CHECK(g_hh.w_calls == 0 && g_hh.calls == 1);
    CHECK(g_hh.cmd[0] == G_HH_DISPLAY_TOPIC);
    CHECK(strcmp(g_hh.file[0], "tshoot00.chm>windefault") == 0);
    CHECK(strcmp(g_hh.topic[0], "w0networking.htm") == 0);

    // 3d. NULL hwndOwner with matched HR: #131 wrapper still owns MessageBox and dispatches HtmlHelpA,
    // and WM_CLOSE on MB_OK returns IDOK.
    reset_capture();
    push_mode(MODE_HELP_CLOSE);
    r = pHelpW(NULL, L"Ownerless", L"NullOwnerCap", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u);
    CHECK(r == G_IDOK);
    CHECK(g_cap_wrap != NULL && g_cap_wrap_is_window && g_cap_wrap_empty && g_cap_wrap_owner == NULL);
    CHECK(g_cap_has_help_btn);
    CHECK(g_hh.w_calls == 0 && g_hh.calls == 1);
    CHECK(g_hh.cmd[0] == G_HH_DISPLAY_TOPIC);
    CHECK(strcmp(g_hh.file[0], "tshoot00.chm>windefault") == 0);
    CHECK(strcmp(g_hh.topic[0], "w0networking.htm") == 0);

    // 3e. SHMessageBoxHelpW with NULL text and matched HR appends suffix to empty base text.
    reset_capture();
    push_mode(MODE_HELP_OK);
    r = pHelpW(owner, NULL, L"NullTextW", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u);
    CHECK(r == G_IDOK);
    CHECK(g_cap_has_help_btn);
    CHECK(wcscmp(g_cap_title, L"NullTextW") == 0);
    CHECK(wcscmp(g_cap_body, kHelpSuffix) == 0);
    CHECK(g_hh.calls == 1 && strcmp(g_hh.file[0], "tshoot00.chm>windefault") == 0);

    // 4. Unmatched HR strips caller's MB_HELP and does NOT append the help prompt.
    reset_capture();
    g_check_owner = owner;
    push_mode(MODE_NOHELP_YESNO);
    r = pHelpW(
        owner,
        L"Plain error only.",
        L"NoHelpCap",
        G_MB_YESNO | G_MB_DEFBUTTON3 | G_MB_HELP,
        G_HR_UNMATCHED,
        no_net_map,
        2u
    );
    CHECK(r == G_IDYES);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(!g_cap_has_help_btn);
    CHECK(g_cap_focus_id == G_IDYES);
    CHECK(wcscmp(g_cap_title, L"NoHelpCap") == 0);
    CHECK(wcscmp(g_cap_body, L"Plain error only.") == 0);
    CHECK(g_hh.calls == 0 && g_hh.w_calls == 0 && g_owner_wm_help_count == 0);

    reset_capture();
    push_mode(MODE_NOHELP_OK);
    r = pHelpA(owner, "Ansi plain", "AnsiNoHelp", G_MB_OK | G_MB_HELP, G_HR_UNMATCHED, NULL, 0u);
    CHECK(r == G_IDOK);
    CHECK(!g_cap_has_help_btn);
    CHECK(wcscmp(g_cap_title, L"AnsiNoHelp") == 0);
    CHECK(wcscmp(g_cap_body, L"Ansi plain") == 0);
    CHECK(g_hh.calls == 0);

    // 5. SHMessageBoxHelpA (#482): unaligned ANSI strings, NULL -> empty, exact-fit 1023/255,
    // and overflow (> WCHAR[1024] / WCHAR[256]) -> empty on failure.
    G_HR_HELP_MAP ansi_map[1];
    memset(ansi_map, 0, sizeof(ansi_map));
    ansi_map[0].hr       = G_HR_CLASSNOTREG;
    ansi_map[0].pad      = 0xCAFEBABEu;
    ansi_map[0].pszFile  = "ansi.chm>w";
    ansi_map[0].pszTopic = "ansi_topic.htm";

    BYTE odd_text_a[32];
    BYTE odd_cap_a[32];
    memset(odd_text_a, 0x55, sizeof(odd_text_a));
    memset(odd_cap_a, 0x66, sizeof(odd_cap_a));
    memcpy(odd_text_a + 1, "Ansi body", 10);
    memcpy(odd_cap_a + 1, "Ansi title", 11);

    // 5a. Normal unaligned ANSI text/caption + custom map + MB_YESNOCANCEL.
    reset_capture();
    g_check_owner = owner;
    push_mode(MODE_HELP_YES);
    r = pHelpA(
        owner,
        (LPCSTR)(odd_text_a + 1),
        (LPCSTR)(odd_cap_a + 1),
        G_MB_YESNOCANCEL,
        G_HR_CLASSNOTREG,
        ansi_map,
        1u
    );
    CHECK(r == G_IDYES);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_cap_wrap != NULL && g_cap_wrap != owner && g_cap_wrap_empty && g_cap_wrap_owner == owner);
    CHECK(g_cap_has_help_btn);
    CHECK(wcscmp(g_cap_title, L"Ansi title") == 0);
    CHECK(wcscmp(g_cap_body, L"Ansi body\n\nFor more information, click Help.") == 0);
    CHECK(g_hh.w_calls == 0 && g_hh.calls == 1);
    CHECK(g_hh.cmd[0] == G_HH_DISPLAY_TOPIC);
    CHECK(strcmp(g_hh.file[0], "ansi.chm>w") == 0);
    CHECK(strcmp(g_hh.topic[0], "ansi_topic.htm") == 0);

    // 5b. NULL text and NULL caption on SHMessageBoxHelpA (matched -> empty caption, suffix-only body).
    reset_capture();
    push_mode(MODE_HELP_OK);
    r = pHelpA(owner, NULL, NULL, G_MB_OK, G_HR_NO_NETWORK, NULL, 0u);
    CHECK(r == G_IDOK);
    CHECK(g_cap_has_help_btn);
    CHECK(wcscmp(g_cap_title, L"") == 0);
    CHECK(wcscmp(g_cap_body, kHelpSuffix) == 0);
    CHECK(g_hh.calls == 1 && strcmp(g_hh.file[0], "tshoot00.chm>windefault") == 0);

    // 5c. NULL text and NULL caption on unmatched SHMessageBoxHelpA -> empty caption and empty body.
    reset_capture();
    push_mode(MODE_NOHELP_OK);
    r = pHelpA(owner, NULL, NULL, G_MB_OK, G_HR_UNMATCHED, NULL, 0u);
    CHECK(r == G_IDOK);
    CHECK(!g_cap_has_help_btn);
    CHECK(wcscmp(g_cap_title, L"") == 0);
    CHECK(wcscmp(g_cap_body, L"") == 0);
    CHECK(g_hh.calls == 0);

    // 5d. Exact-fit max ANSI lengths: 1023 chars (WCHAR[1024]) and 255 chars (WCHAR[256]).
    char text_1023[1024];
    char cap_255[256];
    memset(text_1023, 'T', 1023);
    text_1023[1023] = '\0';
    memset(cap_255, 'C', 255);
    cap_255[255] = '\0';

    reset_capture();
    push_mode(MODE_HELP_OK);
    r = pHelpA(owner, text_1023, cap_255, G_MB_OK, G_HR_NO_NETWORK, NULL, 0u);
    CHECK(r == G_IDOK);
    CHECK(g_cap_has_help_btn);
    CHECK(wcslen(g_cap_title) == 255u);
    for (size_t i = 0; i < 255u; i++) {
        CHECK(g_cap_title[i] == L'C');
    }
    const size_t suffix_len = wcslen(kHelpSuffix);
    CHECK(wcslen(g_cap_body) == 1023u + suffix_len);
    for (size_t i = 0; i < 1023u; i++) {
        CHECK(g_cap_body[i] == L'T');
    }
    CHECK(wcscmp(g_cap_body + 1023u, kHelpSuffix) == 0);
    CHECK(g_hh.calls == 1);

    // 5e. Overflow ANSI lengths: 1024 chars (> WCHAR[1024]) and 256 chars (> WCHAR[256]) -> empty on failure.
    char text_1024[1025];
    char cap_256[257];
    memset(text_1024, 'X', 1024);
    text_1024[1024] = '\0';
    memset(cap_256, 'Y', 256);
    cap_256[256] = '\0';

    reset_capture();
    push_mode(MODE_HELP_OK);
    r = pHelpA(owner, text_1024, cap_256, G_MB_OK, G_HR_NO_NETWORK, NULL, 0u);
    CHECK(r == G_IDOK);
    CHECK(g_cap_has_help_btn);
    CHECK(wcscmp(g_cap_title, L"") == 0);
    CHECK(wcscmp(g_cap_body, kHelpSuffix) == 0);
    CHECK(g_hh.calls == 1);

    reset_capture();
    push_mode(MODE_NOHELP_OK);
    r = pHelpA(owner, text_1024, cap_256, G_MB_OK, G_HR_UNMATCHED, NULL, 0u);
    CHECK(r == G_IDOK);
    CHECK(!g_cap_has_help_btn);
    CHECK(wcscmp(g_cap_title, L"") == 0);
    CHECK(wcscmp(g_cap_body, L"") == 0);
    CHECK(g_hh.calls == 0);

    // 6. Reentrancy, missing hhctrl fallback, guard-page map strings, and owner lifetime safety.

    // 6a. Reentrant nested SHMessageBoxHelpW invoked from inside HtmlHelpA (#14).
    static const G_HR_HELP_MAP kOuterMap[1] = {
        { G_HR_ACCESS_DENIED, 0u, "outer.chm>top", "outer_topic.htm" }
    };
    reset_capture();
    g_check_owner = owner;
    g_hh.run_nested = TRUE;
    g_hh.nested_owner = owner;
    push_mode(MODE_NESTED_OUTER);
    push_mode(MODE_NESTED_INNER);
    r = pHelpW(owner, L"Outer help", L"OuterCap", G_MB_OKCANCEL, G_HR_ACCESS_DENIED, kOuterMap, 1u);
    CHECK(r == G_IDCANCEL);
    CHECK(g_hh.nested_result == G_IDYES);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_inner_has_help_btn);
    CHECK(wcscmp(g_inner_title, L"InnerCap") == 0);
    CHECK(wcscmp(g_inner_body, L"Inner modal body\n\nFor more information, click Help.") == 0);
    CHECK(g_hh.w_calls == 0 && g_hh.calls == 2);
    CHECK(g_hh.cmd[0] == G_HH_DISPLAY_TOPIC);
    CHECK(strcmp(g_hh.file[0], "outer.chm>top") == 0);
    CHECK(strcmp(g_hh.topic[0], "outer_topic.htm") == 0);
    CHECK(g_hh.cmd[1] == G_HH_DISPLAY_TOPIC);
    CHECK(strcmp(g_hh.file[1], "inner.chm>sub") == 0);
    CHECK(strcmp(g_hh.topic[1], "inner_topic.htm") == 0);

    // 6b. HtmlHelpA callback calls EndDialog on the active MessageBox.
    reset_capture();
    g_check_owner = owner;
    g_hh.end_msgbox_on_help = TRUE;
    g_hh.end_msgbox_code = G_IDRETRY;
    push_mode(MODE_END_IN_HELP);
    r = pHelpW(owner, L"EndInHelp", L"EndCap", G_MB_ABORTRETRYIGNORE, G_HR_NO_NETWORK, NULL, 0u);
    CHECK(r == G_IDRETRY);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_hh.calls == 1 && strcmp(g_hh.file[0], "tshoot00.chm>windefault") == 0);

    // 6c. Missing hhctrl CLSID registration -> WM_HELP safely no-ops and modal box still dismisses.
    pRegDeleteTreeA(HKEY_CLASSES_ROOT, kHhClsidRoot);
    reset_capture();
    push_mode(MODE_HELP_OK);
    r = pHelpW(owner, L"MissingHhctrl", L"Graceful", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u);
    CHECK(r == G_IDOK);
    CHECK(pIsWindowEnabled(owner));
    CHECK(g_cap_has_help_btn);
    CHECK(g_hh.calls == 0);
    CHECK(register_hhctrl_path(pRegCreateKeyExA, pRegSetValueExA, pRegCloseKey, dll_path));

    // 6d. Matched map entry with guard-page pszFile or pszTopic must never pass bad pointer to HtmlHelpA.
    G_HR_HELP_MAP bad_file_map[1];
    memset(bad_file_map, 0, sizeof(bad_file_map));
    bad_file_map[0].hr       = G_HR_ACCESS_DENIED;
    bad_file_map[0].pszFile  = (LPCSTR)(const void *)guard;
    bad_file_map[0].pszTopic = "safe_topic.htm";

    reset_capture();
    push_mode(MODE_HELP_OK);
    r = pHelpW(owner, L"BadFile", L"Guard", G_MB_OK, G_HR_ACCESS_DENIED, bad_file_map, 1u);
    CHECK(g_hh.calls == 0);
    CHECK((r == 0 && GetLastError() == G_ERROR_NOACCESS) || r == G_IDOK);
    CHECK(pIsWindowEnabled(owner));

    G_HR_HELP_MAP bad_topic_map[1];
    memset(bad_topic_map, 0, sizeof(bad_topic_map));
    bad_topic_map[0].hr       = G_HR_ACCESS_DENIED;
    bad_topic_map[0].pszFile  = "safe_file.chm";
    bad_topic_map[0].pszTopic = (LPCSTR)(const void *)guard;

    reset_capture();
    push_mode(MODE_HELP_OK);
    r = pHelpW(owner, L"BadTopic", L"Guard", G_MB_OK, G_HR_ACCESS_DENIED, bad_topic_map, 1u);
    CHECK(g_hh.calls == 0);
    CHECK((r == 0 && GetLastError() == G_ERROR_NOACCESS) || r == G_IDOK);
    CHECK(pIsWindowEnabled(owner));

    // 6e. Owner destroyed inside HtmlHelpA callback -> safe unwind with zero crash or dangling dialog.
    HWND owner2 = pCreateWindowExW(
        0, wc.lpszClassName, L"Owner434Disposable", WS_POPUP | WS_VISIBLE,
        0, 0, 100, 40, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(owner2 != NULL);
    reset_capture();
    g_hh.destroy_owner_on_help = TRUE;
    g_hh.owner_to_destroy = owner2;
    push_mode(MODE_DESTROY_OWNER);
    r = pHelpW(owner2, L"DestroyOwner", L"Lifetime", G_MB_OK, G_HR_NO_NETWORK, NULL, 0u);
    CHECK(r == 0 || r == G_IDOK);
    CHECK(!pIsWindow(owner2));
    CHECK(g_cap_dlg != NULL && !pIsWindow(g_cap_dlg));
    CHECK(g_cap_wrap != NULL && !pIsWindow(g_cap_wrap));
    CHECK(g_hh.calls >= 1);

    // 7. Cleanup all guest-local hooks, windows, registry keys, temp DLL, and allocations.
    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    pRegDeleteTreeA(HKEY_CLASSES_ROOT, kHhClsidRoot);
    DeleteFileA(dll_path);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(lw));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_help434");
    return 0;
}
