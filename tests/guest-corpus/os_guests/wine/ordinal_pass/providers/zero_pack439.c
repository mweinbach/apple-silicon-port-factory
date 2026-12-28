// Dynamic Win64 guest test for verified historical WS03 SP2 x64 shdocvw.dll
// ordinal-only (-noname) export #229 (SafeOpenPromptForPackager).
//
// Retail PE/PDB evidence:
// - WS03 SP2 QFE x64 shdocvw.dll 6.00.3790.5662 (KB3065822, PDB
//   F9D86C68FE0C4F86A53FCE957B1E68F62):
//   - #229 SafeOpenPromptForPackager (RVA 0xb00c0):
//     BOOL WINAPI SafeOpenPromptForPackager(HWND hwnd, LPCWSTR pszCommandLine)
//   - SafeOpenDlgProc (RVA 0xaef60) on xpsp2res.dll dialog 0x1140 (4416).
//   - Extracts leading executable token via FindExecutableName, classifies via
//     PathFindExtensionW + AssocIsDangerous + AssocGetPerceivedType, displays
//     genuine modal dialog 0x1140 (with front-ellipsified Name in 0x1143, Type
//     in 0x1145, hidden Save 0x1148 / AlwaysAsk 0x1149 / Publisher 0x1144 /
//     From 0x1146, initial focus on IDCANCEL, DownloadActivationDelay tracked
//     on WM_NCACTIVATE), and returns TRUE iff user chooses Run/Open (0x1147 ->
//     EndDialog(IDOK)).
//   - Requires genuine interactive or guest-driven modal choice even in
//     headless mode (no auto-accept or auto-cancel).
//
// Strictly guest-local; restores all temporary files, loaded DLLs, hooks,
// windows, and guest registry keys.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_WINDOWPOSCHANGED                    0x0047u
#define G_WM_NCACTIVATE                          0x0086u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u

#define G_IDOK                                   1
#define G_IDCANCEL                               2
#define G_IDC_HEADER                             0x1141
#define G_IDC_FILE_ICON                          0x1142
#define G_IDC_NAME                               0x1143
#define G_IDC_PUBLISHER                          0x1144
#define G_IDC_TYPE                               0x1145
#define G_IDC_FROM                               0x1146
#define G_IDC_RUN                                0x1147
#define G_IDC_SAVE                               0x1148
#define G_IDC_ALWAYS_ASK                         0x1149
#define G_IDC_SEPARATOR                          0x114A
#define G_IDC_WARN_ICON                          0x114B
#define G_IDC_FOOTER                             0x114C
#define G_IDC_FROM_LABEL                         0x280F
#define G_IDC_TYPE_LABEL                         0x2810
#define G_IDC_PUBLISHER_LABEL                    0x2811

#define G_DS_MODALFRAME                          0x0080u
#define G_DS_CENTER                              0x0800u
#define G_BS_PUSHBUTTON                          0x0000u
#define G_BS_DEFPUSHBUTTON                       0x0001u
#define G_BS_AUTOCHECKBOX                        0x0003u
#define G_SS_ICON                                0x0003u
#define G_SS_ETCHEDHORZ                          0x0010u
#define G_SS_NOPREFIX                            0x0080u
#define G_WS_EX_DLGMODALFRAME                    0x00000001u

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");

typedef BOOL    (WINAPI *fn_SafeOpenPromptForPackager)(HWND, LPCWSTR);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef BOOL    (WINAPI *fn_GetWindowRect)(HWND, RECT *);
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetDlgCtrlID)(HWND);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef UINT    (WINAPI *fn_GetDlgItemTextW)(HWND, int, LPWSTR, int);
typedef HWND    (WINAPI *fn_GetFocus)(void);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef UINT_PTR (WINAPI *fn_SetTimer)(HWND, UINT_PTR, UINT, void *);
typedef BOOL    (WINAPI *fn_KillTimer)(HWND, UINT_PTR);

typedef LONG    (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_RegGetValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD, LPDWORD, PVOID, LPDWORD);
typedef LONG    (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegCloseKey)(HKEY);

static fn_DefWindowProcW   g_DefWindowProcW;
static fn_IsWindowVisible  g_IsWindowVisible;
static fn_IsWindowEnabled  g_IsWindowEnabled;
static fn_GetWindowRect    g_GetWindowRect;
static fn_CallNextHookEx   g_CallNextHookEx;
static fn_GetDlgItem       g_GetDlgItem;
static fn_GetDlgCtrlID     g_GetDlgCtrlID;
static fn_GetWindowTextW   g_GetWindowTextW;
static fn_GetDlgItemTextW  g_GetDlgItemTextW;
static fn_GetFocus         g_GetFocus;
static fn_PostMessageW     g_PostMessageW;
static fn_SendMessageW     g_SendMessageW;
static fn_SetTimer         g_SetTimer;
static fn_KillTimer        g_KillTimer;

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

static LRESULT CALLBACK owner_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

// ---- Guest modal driver state ----

enum {
    MODE_CLICK_RUN = 1,
    MODE_CLICK_CANCEL = 2,
    MODE_WM_CLOSE = 3,
    MODE_SEND_SAVE = 4,
    MODE_DELAY_DEACTIVATE_THEN_CANCEL = 5,
    MODE_DELAY_EARLY_IGNORED_THEN_RUN = 6,
};

static int   g_mode = 0;
static HWND  g_check_owner = NULL;

static int   g_shown_count = 0;
static BOOL  g_owner_disabled = FALSE;
static int   g_focus_id = 0;
static BOOL  g_save_visible = TRUE;
static BOOL  g_save_enabled = TRUE;
static BOOL  g_ask_visible = TRUE;
static BOOL  g_ask_enabled = TRUE;
static BOOL  g_pub_visible = TRUE;
static BOOL  g_pub_enabled = TRUE;
static BOOL  g_from_visible = TRUE;
static BOOL  g_from_enabled = TRUE;
static BOOL  g_pub_lbl_visible = TRUE;
static BOOL  g_from_lbl_visible = TRUE;
static BOOL  g_run_visible = FALSE;
static BOOL  g_run_enabled = FALSE;
static BOOL  g_run_moved_to_save = FALSE;
static int   g_timer_fired = 0;

static WCHAR g_cap_title[256];
static WCHAR g_cap_header[256];
static WCHAR g_cap_name[256];
static WCHAR g_cap_type[256];
static WCHAR g_cap_btn_run[128];
static WCHAR g_cap_footer[512];

static void CALLBACK delay_run_timer(HWND hdlg, UINT msg, UINT_PTR id, DWORD tick) {
    (void)msg;
    (void)tick;
    g_timer_fired++;
    g_KillTimer(hdlg, id);
    HWND hrun = g_GetDlgItem(hdlg, G_IDC_RUN);
    if (hrun) {
        g_PostMessageW(hrun, G_BM_CLICK, 0, 0);
    }
}

static void reset_capture(int mode) {
    g_mode = mode;
    g_shown_count = 0;
    g_owner_disabled = FALSE;
    g_focus_id = 0;
    g_save_visible = TRUE;
    g_save_enabled = TRUE;
    g_ask_visible = TRUE;
    g_ask_enabled = TRUE;
    g_pub_visible = TRUE;
    g_pub_enabled = TRUE;
    g_from_visible = TRUE;
    g_from_enabled = TRUE;
    g_pub_lbl_visible = TRUE;
    g_from_lbl_visible = TRUE;
    g_run_visible = FALSE;
    g_run_enabled = FALSE;
    g_run_moved_to_save = FALSE;
    g_timer_fired = 0;
    g_cap_title[0] = 0;
    g_cap_header[0] = 0;
    g_cap_name[0] = 0;
    g_cap_type[0] = 0;
    g_cap_btn_run[0] = 0;
    g_cap_footer[0] = 0;
}

static LRESULT CALLBACK driver_hook(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && lp != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lp;
        // WM_SHOWWINDOW runs before the dialog's WS_VISIBLE flag is set.
        if (cwp->message == G_WM_WINDOWPOSCHANGED && g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            HWND hname = g_GetDlgItem(hdlg, G_IDC_NAME);
            HWND hrun  = g_GetDlgItem(hdlg, G_IDC_RUN);
            if (hname != NULL && hrun != NULL && g_mode != 0) {
                int mode = g_mode;
                g_mode = 0;
                g_shown_count++;

                if (g_check_owner != NULL) {
                    g_owner_disabled = !g_IsWindowEnabled(g_check_owner);
                }
                HWND hfocus = g_GetFocus();
                g_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;

                g_GetWindowTextW(hdlg, g_cap_title, (int)(sizeof(g_cap_title) / sizeof(WCHAR)));
                g_GetDlgItemTextW(hdlg, G_IDC_HEADER, g_cap_header, (int)(sizeof(g_cap_header) / sizeof(WCHAR)));
                g_GetDlgItemTextW(hdlg, G_IDC_NAME, g_cap_name, (int)(sizeof(g_cap_name) / sizeof(WCHAR)));
                g_GetDlgItemTextW(hdlg, G_IDC_TYPE, g_cap_type, (int)(sizeof(g_cap_type) / sizeof(WCHAR)));
                g_GetDlgItemTextW(hdlg, G_IDC_RUN, g_cap_btn_run, (int)(sizeof(g_cap_btn_run) / sizeof(WCHAR)));
                g_GetDlgItemTextW(hdlg, G_IDC_FOOTER, g_cap_footer, (int)(sizeof(g_cap_footer) / sizeof(WCHAR)));

                HWND hsave     = g_GetDlgItem(hdlg, G_IDC_SAVE);
                HWND hask      = g_GetDlgItem(hdlg, G_IDC_ALWAYS_ASK);
                HWND hpub      = g_GetDlgItem(hdlg, G_IDC_PUBLISHER);
                HWND hfrom     = g_GetDlgItem(hdlg, G_IDC_FROM);
                HWND hpub_lbl  = g_GetDlgItem(hdlg, G_IDC_PUBLISHER_LABEL);
                HWND hfrom_lbl = g_GetDlgItem(hdlg, G_IDC_FROM_LABEL);
                HWND hcancel   = g_GetDlgItem(hdlg, G_IDCANCEL);

                g_run_visible = g_IsWindowVisible(hrun);
                g_run_enabled = g_IsWindowEnabled(hrun);
                if (hsave) {
                    g_save_visible = g_IsWindowVisible(hsave);
                    g_save_enabled = g_IsWindowEnabled(hsave);
                    RECT rc_run, rc_save;
                    if (g_GetWindowRect(hrun, &rc_run) && g_GetWindowRect(hsave, &rc_save)) {
                        g_run_moved_to_save = (rc_run.left == rc_save.left && rc_run.top == rc_save.top);
                    }
                }
                if (hask)      { g_ask_visible = g_IsWindowVisible(hask); g_ask_enabled = g_IsWindowEnabled(hask); }
                if (hpub)      { g_pub_visible = g_IsWindowVisible(hpub); g_pub_enabled = g_IsWindowEnabled(hpub); }
                if (hfrom)     { g_from_visible = g_IsWindowVisible(hfrom); g_from_enabled = g_IsWindowEnabled(hfrom); }
                if (hpub_lbl)  { g_pub_lbl_visible = g_IsWindowVisible(hpub_lbl); }
                if (hfrom_lbl) { g_from_lbl_visible = g_IsWindowVisible(hfrom_lbl); }

                if (mode == MODE_CLICK_RUN) {
                    g_PostMessageW(hrun, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_CLICK_CANCEL) {
                    if (hcancel) g_PostMessageW(hcancel, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_WM_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (mode == MODE_SEND_SAVE) {
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDC_SAVE, (LPARAM)hsave);
                } else if (mode == MODE_DELAY_DEACTIVATE_THEN_CANCEL) {
                    // Deactivate so AllowDownloadCommand rejects Run; Cancel must still dismiss.
                    g_SendMessageW(hdlg, G_WM_NCACTIVATE, 0, 0);
                    g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDC_RUN, (LPARAM)hrun);
                    // Also queue a premature Run right after ShowWindow's WM_NCACTIVATE(1),
                    // followed by Cancel (which must win and yield FALSE).
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDC_RUN, (LPARAM)hrun);
                    if (hcancel) g_PostMessageW(hcancel, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_DELAY_EARLY_IGNORED_THEN_RUN) {
                    // Queue a premature Run (blocked during 50ms delay), then confirm via 85ms timer.
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDC_RUN, (LPARAM)hrun);
                    g_SetTimer(hdlg, 439u, 85u, (void *)delay_run_timer);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wp, lp);
}

// ---- Synthetic PE32+ xpsp2res.dll builder (RT_DIALOG 0x1140 + RT_STRING) ----

typedef struct {
    BYTE  *buf;
    size_t len;
    size_t cap;
} BinBuf;

static void bb_u16(BinBuf *b, uint16_t v) {
    if (b->len + 2u <= b->cap) {
        put_u16(b->buf + b->len, v);
    }
    b->len += 2u;
}

static void bb_u32(BinBuf *b, uint32_t v) {
    if (b->len + 4u <= b->cap) {
        put_u32(b->buf + b->len, v);
    }
    b->len += 4u;
}

static void bb_align4(BinBuf *b) {
    while ((b->len & 3u) != 0u) {
        if (b->len < b->cap) b->buf[b->len] = 0u;
        b->len++;
    }
}

static void bb_wstrz(BinBuf *b, const WCHAR *s) {
    while (*s) {
        bb_u16(b, (uint16_t)*s++);
    }
    bb_u16(b, 0u);
}

static void bb_add_ctrl(
    BinBuf *b, uint16_t cls, int id, DWORD extra,
    uint16_t x, uint16_t y, uint16_t cx, uint16_t cy, const WCHAR *title
) {
    bb_align4(b);
    bb_u32(b, WS_VISIBLE | WS_CHILD | extra);
    bb_u32(b, 0u);
    bb_u16(b, x);
    bb_u16(b, y);
    bb_u16(b, cx);
    bb_u16(b, cy);
    bb_u16(b, (uint16_t)(int16_t)id);
    bb_u16(b, 0xFFFFu);
    bb_u16(b, cls);
    bb_wstrz(b, title);
    bb_u16(b, 0u);
}

static size_t build_dialog_1140(BYTE *out, size_t cap) {
    BinBuf b = { out, 0u, cap };
    DWORD style = WS_POPUP | WS_CAPTION | WS_SYSMENU | G_DS_MODALFRAME | G_DS_CENTER;
    bb_u32(&b, style);
    bb_u32(&b, G_WS_EX_DLGMODALFRAME);
    bb_u16(&b, 17u); // cdit
    bb_u16(&b, 0u);
    bb_u16(&b, 0u);
    bb_u16(&b, 294u);
    bb_u16(&b, 176u);
    bb_u16(&b, 0u); // menu
    bb_u16(&b, 0u); // class
    bb_wstrz(&b, L"Dlg1140Default");

    bb_add_ctrl(&b, 0x0082u, G_IDC_FILE_ICON, G_SS_ICON, 7, 7, 20, 20, L"");
    bb_add_ctrl(&b, 0x0082u, G_IDC_HEADER, G_SS_NOPREFIX, 36, 7, 248, 18, L"");
    bb_add_ctrl(&b, 0x0082u, -1, 0, 36, 30, 28, 10, L"Name:");
    bb_add_ctrl(&b, 0x0082u, G_IDC_NAME, G_SS_NOPREFIX, 66, 30, 220, 10, L"");
    bb_add_ctrl(&b, 0x0082u, G_IDC_PUBLISHER_LABEL, 0, 36, 44, 34, 10, L"Publisher:");
    bb_add_ctrl(&b, 0x0082u, G_IDC_PUBLISHER, G_SS_NOPREFIX, 72, 44, 214, 10, L"");
    bb_add_ctrl(&b, 0x0082u, G_IDC_TYPE_LABEL, 0, 36, 58, 28, 10, L"Type:");
    bb_add_ctrl(&b, 0x0082u, G_IDC_TYPE, G_SS_NOPREFIX, 66, 58, 220, 10, L"");
    bb_add_ctrl(&b, 0x0082u, G_IDC_FROM_LABEL, 0, 36, 72, 28, 10, L"From:");
    bb_add_ctrl(&b, 0x0082u, G_IDC_FROM, G_SS_NOPREFIX, 66, 72, 220, 10, L"");
    bb_add_ctrl(&b, 0x0080u, G_IDC_RUN, WS_TABSTOP | G_BS_PUSHBUTTON, 128, 92, 50, 14, L"XPSP2_BTN_OPEN");
    bb_add_ctrl(&b, 0x0080u, G_IDC_SAVE, WS_TABSTOP | G_BS_PUSHBUTTON, 182, 92, 50, 14, L"&Save");
    bb_add_ctrl(&b, 0x0080u, G_IDCANCEL, WS_TABSTOP | G_BS_DEFPUSHBUTTON, 236, 92, 50, 14, L"Cancel");
    bb_add_ctrl(&b, 0x0080u, G_IDC_ALWAYS_ASK, WS_TABSTOP | G_BS_AUTOCHECKBOX, 7, 112, 270, 10, L"Always ask");
    bb_add_ctrl(&b, 0x0082u, G_IDC_SEPARATOR, G_SS_ETCHEDHORZ, 7, 128, 280, 1, L"");
    bb_add_ctrl(&b, 0x0082u, G_IDC_WARN_ICON, G_SS_ICON, 7, 136, 20, 20, L"");
    bb_add_ctrl(&b, 0x0082u, G_IDC_FOOTER, G_SS_NOPREFIX, 36, 136, 248, 30, L"");
    return b.len;
}

static size_t build_string_block(BYTE *out, size_t cap, const WCHAR *entries[16]) {
    BinBuf b = { out, 0u, cap };
    for (int i = 0; i < 16; i++) {
        const WCHAR *s = entries[i];
        if (!s) {
            bb_u16(&b, 0u);
        } else {
            uint16_t n = (uint16_t)wcslen(s);
            bb_u16(&b, n);
            for (uint16_t j = 0; j < n; j++) {
                bb_u16(&b, (uint16_t)s[j]);
            }
        }
    }
    return b.len;
}

static void write_rsrc_dir(BYTE *rsrc, size_t off, uint16_t id_count) {
    put_u32(rsrc + off + 0, 0u);
    put_u32(rsrc + off + 4, 0u);
    put_u16(rsrc + off + 8, 0u);
    put_u16(rsrc + off + 10, 0u);
    put_u16(rsrc + off + 12, 0u);
    put_u16(rsrc + off + 14, id_count);
}

static void write_rsrc_entry(BYTE *rsrc, size_t off, uint32_t id, uint32_t target) {
    put_u32(rsrc + off + 0, id);
    put_u32(rsrc + off + 4, target);
}

static void write_rsrc_data_entry(BYTE *rsrc, size_t off, uint32_t rva, uint32_t size) {
    put_u32(rsrc + off + 0, rva);
    put_u32(rsrc + off + 4, size);
    put_u32(rsrc + off + 8, 0u);
    put_u32(rsrc + off + 12, 0u);
}

static int write_synthetic_xpsp2res_dll(const char *path) {
    const size_t img_size = 0x5000u; // headers 0x1000, .text 0x1000, .rsrc 0x3000
    BYTE *img = (BYTE *)VirtualAlloc(NULL, img_size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!img) return 0;
    memset(img, 0, img_size);

    // DOS header
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    // PE32+ header
    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // AMD64
    put_u16(img + 0x86, 2u);      // .text, .rsrc
    put_u32(img + 0x88, 0x67004390u);
    put_u16(img + 0x94, 0xF0u);   // SizeOfOptionalHeader
    put_u16(img + 0x96, 0x2022u); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE | DLL

    const size_t opt = 0x98u;
    put_u16(img + opt + 0, 0x020Bu);          // PE32+
    put_u32(img + opt + 16, 0x1000u);         // AddressOfEntryPoint
    put_u32(img + opt + 20, 0x1000u);         // BaseOfCode
    put_u64(img + opt + 24, 0x183400000ULL);  // ImageBase
    put_u32(img + opt + 32, 0x1000u);         // SectionAlignment
    put_u32(img + opt + 36, 0x1000u);         // FileAlignment
    put_u16(img + opt + 40, 5u);              // MajorOSVersion
    put_u16(img + opt + 42, 2u);              // MinorOSVersion
    put_u16(img + opt + 48, 5u);              // MajorSubsystemVersion
    put_u16(img + opt + 50, 2u);              // MinorSubsystemVersion
    put_u32(img + opt + 56, (uint32_t)img_size); // SizeOfImage
    put_u32(img + opt + 60, 0x1000u);         // SizeOfHeaders
    put_u16(img + opt + 68, 3u);              // IMAGE_SUBSYSTEM_WINDOWS_CUI
    put_u16(img + opt + 70, 0x0160u);         // DllCharacteristics
    put_u32(img + opt + 108, 16u);            // NumberOfRvaAndSizes
    // DataDirectory[2] = RESOURCE
    put_u32(img + opt + 112 + 2 * 8, 0x2000u);
    put_u32(img + opt + 112 + 2 * 8 + 4, 0x3000u);

    // Section 0: .text (RVA 0x1000, size 0x1000)
    const size_t sec = opt + 0xF0u;
    memcpy(img + sec + 0, ".text", 5);
    put_u32(img + sec + 8, 0x1000u);
    put_u32(img + sec + 12, 0x1000u);
    put_u32(img + sec + 16, 0x1000u);
    put_u32(img + sec + 20, 0x1000u);
    put_u32(img + sec + 36, 0x60000020u);

    // Section 1: .rsrc (RVA 0x2000, size 0x3000)
    memcpy(img + sec + 40, ".rsrc", 5);
    put_u32(img + sec + 40 + 8, 0x3000u);
    put_u32(img + sec + 40 + 12, 0x2000u);
    put_u32(img + sec + 40 + 16, 0x3000u);
    put_u32(img + sec + 40 + 20, 0x2000u);
    put_u32(img + sec + 40 + 36, 0x40000040u);

    // DllMain at RVA 0x1000: mov eax, 1; ret
    img[0x1000] = 0xB8u;
    put_u32(img + 0x1001, 1u);
    img[0x1005] = 0xC3u;

    // Build .rsrc at offset 0x2000 (RVA 0x2000)
    BYTE *rsrc = img + 0x2000u;
    const uint32_t RSRC_RVA = 0x2000u;
    const uint32_t SUBDIR_BIT = 0x80000000u;

    // Fixed layout inside .rsrc:
    // 0x000: L1 root (2 entries: RT_DIALOG=5, RT_STRING=6) -> 32 bytes
    // 0x020: L2 RT_DIALOG (1 entry: 0x1140) -> 24 bytes
    // 0x038: L2 RT_STRING (3 entries: 0x27f, 0x280, 0x281) -> 40 bytes
    // 0x060: L3 dlg 0x1140 (1 entry: 0x0409) -> 24 bytes
    // 0x078: L3 str 0x27f  (1 entry: 0x0409) -> 24 bytes
    // 0x090: L3 str 0x280  (1 entry: 0x0409) -> 24 bytes
    // 0x0A8: L3 str 0x281  (1 entry: 0x0409) -> 24 bytes
    // 0x0C0: DataEntry dlg 0x1140 (16 bytes)
    // 0x0D0: DataEntry str 0x27f  (16 bytes)
    // 0x0E0: DataEntry str 0x280  (16 bytes)
    // 0x0F0: DataEntry str 0x281  (16 bytes)
    // 0x100+: raw payloads
    write_rsrc_dir(rsrc, 0x000u, 2u);
    write_rsrc_entry(rsrc, 0x010u, 5u, SUBDIR_BIT | 0x020u); // RT_DIALOG
    write_rsrc_entry(rsrc, 0x018u, 6u, SUBDIR_BIT | 0x038u); // RT_STRING

    write_rsrc_dir(rsrc, 0x020u, 1u);
    write_rsrc_entry(rsrc, 0x030u, 0x1140u, SUBDIR_BIT | 0x060u);

    write_rsrc_dir(rsrc, 0x038u, 3u);
    write_rsrc_entry(rsrc, 0x048u, 0x027Fu, SUBDIR_BIT | 0x078u);
    write_rsrc_entry(rsrc, 0x050u, 0x0280u, SUBDIR_BIT | 0x090u);
    write_rsrc_entry(rsrc, 0x058u, 0x0281u, SUBDIR_BIT | 0x0A8u);

    write_rsrc_dir(rsrc, 0x060u, 1u);
    write_rsrc_entry(rsrc, 0x070u, 0x0409u, 0x0C0u);
    write_rsrc_dir(rsrc, 0x078u, 1u);
    write_rsrc_entry(rsrc, 0x088u, 0x0409u, 0x0D0u);
    write_rsrc_dir(rsrc, 0x090u, 1u);
    write_rsrc_entry(rsrc, 0x0A0u, 0x0409u, 0x0E0u);
    write_rsrc_dir(rsrc, 0x0A8u, 1u);
    write_rsrc_entry(rsrc, 0x0B8u, 0x0409u, 0x0F0u);

    size_t cursor = 0x100u;
    size_t dlg_off = cursor;
    size_t dlg_sz = build_dialog_1140(rsrc + dlg_off, 0x3000u - dlg_off);
    cursor = (dlg_off + dlg_sz + 3u) & ~3u;
    write_rsrc_data_entry(rsrc, 0x0C0u, RSRC_RVA + (uint32_t)dlg_off, (uint32_t)dlg_sz);

    // Block 0x27f: 0x27ed (idx 13), 0x27ef (idx 15)
    const WCHAR *blk27f[16] = { 0 };
    blk27f[0x0D] = L"XPSP2_HDR_OPEN";
    blk27f[0x0F] = L"XPSP2_HDR_RUN";
    size_t s0_off = cursor;
    size_t s0_sz = build_string_block(rsrc + s0_off, 0x3000u - s0_off, blk27f);
    cursor = (s0_off + s0_sz + 3u) & ~3u;
    write_rsrc_data_entry(rsrc, 0x0D0u, RSRC_RVA + (uint32_t)s0_off, (uint32_t)s0_sz);

    // Block 0x280: 0x27f1 (idx 1), 0x27f5 (idx 5), 0x27f6 (idx 6), 0x27fb (idx 11)
    const WCHAR *blk280[16] = { 0 };
    blk280[0x01] = L"XPSP2_BTN_RUN";
    blk280[0x05] = L"XPSP2_FTR_APP";
    blk280[0x06] = L"XPSP2_FTR_DANG";
    blk280[0x0B] = L"XPSP2_FTR_SAFE";
    size_t s1_off = cursor;
    size_t s1_sz = build_string_block(rsrc + s1_off, 0x3000u - s1_off, blk280);
    cursor = (s1_off + s1_sz + 3u) & ~3u;
    write_rsrc_data_entry(rsrc, 0x0E0u, RSRC_RVA + (uint32_t)s1_off, (uint32_t)s1_sz);

    // Block 0x281: 0x280a (idx 10), 0x280c (idx 12), 0x280e (idx 14)
    const WCHAR *blk281[16] = { 0 };
    blk281[0x0A] = L"XPSP2_UNK_TYPE";
    blk281[0x0C] = L"[%s] XPSP2_WARN";
    blk281[0x0E] = L"XPSP2_TITLE";
    size_t s2_off = cursor;
    size_t s2_sz = build_string_block(rsrc + s2_off, 0x3000u - s2_off, blk281);
    cursor = (s2_off + s2_sz + 3u) & ~3u;
    write_rsrc_data_entry(rsrc, 0x0F0u, RSRC_RVA + (uint32_t)s2_off, (uint32_t)s2_sz);

    int ok = 0;
    if (cursor <= 0x3000u) {
        HANDLE hf = CreateFileA(
            path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
        );
        if (hf != INVALID_HANDLE_VALUE) {
            DWORD written = 0u;
            ok = WriteFile(hf, img, (DWORD)img_size, &written, NULL) && written == (DWORD)img_size;
            CloseHandle(hf);
        }
    }
    VirtualFree(img, 0u, MEM_RELEASE);
    return ok;
}

static int set_reg_sz(
    fn_RegCreateKeyExW pCreate, fn_RegSetValueExW pSet, fn_RegCloseKey pClose,
    HKEY root, LPCWSTR subkey, LPCWSTR name, LPCWSTR val
) {
    HKEY hk = NULL;
    DWORD disp = 0u;
    if (pCreate(root, subkey, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &hk, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    DWORD bytes = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    LONG rc = pSet(hk, name, 0u, REG_SZ, (const BYTE *)val, bytes);
    pClose(hk);
    return rc == ERROR_SUCCESS;
}

static int set_reg_dword(
    fn_RegCreateKeyExW pCreate, fn_RegSetValueExW pSet, fn_RegCloseKey pClose,
    HKEY root, LPCWSTR subkey, LPCWSTR name, DWORD val
) {
    HKEY hk = NULL;
    DWORD disp = 0u;
    if (pCreate(root, subkey, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &hk, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    LONG rc = pSet(hk, name, 0u, REG_DWORD, (const BYTE *)&val, sizeof(DWORD));
    pClose(hk);
    return rc == ERROR_SUCCESS;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE shd = LoadLibraryW(L"shdocvw.dll");
    CHECK(k32 && u32 && adv && shd);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32)
          && is_port_builtin(adv) && is_port_builtin(shd));

    // 0. Strict ordinal-only (-noname) identity for shdocvw #229.
    fn_SafeOpenPromptForPackager pPrompt =
        (fn_SafeOpenPromptForPackager)(void *)GetProcAddress(shd, MAKEINTRESOURCEA(229));
    CHECK(pPrompt != NULL);
    CHECK(GetProcAddress(shd, "SafeOpenPromptForPackager") == NULL);
    CHECK(GetProcAddress(shd, "#229") == NULL);

    GET(u32, fn_RegisterClassExW, RegisterClassExW);
    GET(u32, fn_UnregisterClassW, UnregisterClassW);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_DefWindowProcW, DefWindowProcW);
    GET(u32, fn_IsWindowVisible, IsWindowVisible);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_GetWindowRect, GetWindowRect);
    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetDlgItemTextW, GetDlgItemTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_SetTimer, SetTimer);
    GET(u32, fn_KillTimer, KillTimer);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegGetValueW, RegGetValueW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    g_DefWindowProcW  = pDefWindowProcW;
    g_IsWindowVisible = pIsWindowVisible;
    g_IsWindowEnabled = pIsWindowEnabled;
    g_GetWindowRect   = pGetWindowRect;
    g_CallNextHookEx  = pCallNextHookEx;
    g_GetDlgItem      = pGetDlgItem;
    g_GetDlgCtrlID    = pGetDlgCtrlID;
    g_GetWindowTextW  = pGetWindowTextW;
    g_GetDlgItemTextW = pGetDlgItemTextW;
    g_GetFocus        = pGetFocus;
    g_PostMessageW    = pPostMessageW;
    g_SendMessageW    = pSendMessageW;
    g_SetTimer        = pSetTimer;
    g_KillTimer       = pKillTimer;

    // Create guest owner window.
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = owner_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroPack439OwnerCls";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND owner = pCreateWindowExW(
        0, wc.lpszClassName, L"ZeroPack439Owner", WS_POPUP | WS_VISIBLE,
        0, 0, 200, 100, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(owner != NULL);
    g_check_owner = owner;

    // Guard-page allocation with 0x4000 (16 KB) Apple Silicon host page stride.
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // 1. Validation, checked unaligned / guard-page reads, and headless refusal.
    SetLastError(0u);
    CHECK(!pPrompt((HWND)(uintptr_t)0xDEADBEEFu, L"C:\\Tools\\notes.txt"));
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0u);
    CHECK(!pPrompt(owner, NULL));
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(!pPrompt(owner, (LPCWSTR)(const void *)guard));
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    // Unterminated UTF-16LE string running into PAGE_NOACCESS guard page.
    WCHAR *straddle = (WCHAR *)(void *)(guard - 8u);
    straddle[0] = L'A';
    straddle[1] = L'.';
    straddle[2] = L't';
    straddle[3] = L'x';
    SetLastError(0u);
    CHECK(!pPrompt(owner, straddle));
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    // Empty command line fails cleanly without UI.
    CHECK(!pPrompt(owner, L""));

    // Without an interactive GUI or guest hook driver, must refuse (no auto-accept/cancel).
    SetLastError(0u);
    CHECK(!pPrompt(owner, L"C:\\Tools\\notes.txt"));
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    // Save existing DownloadActivationDelay (if any) before overriding.
    static const WCHAR kDownloadKey[] = L"Software\\Microsoft\\Internet Explorer\\Download";
    static const WCHAR kDelayVal[]    = L"DownloadActivationDelay";
    DWORD orig_delay = 0u;
    DWORD orig_delay_cb = sizeof(DWORD);
    BOOL had_orig_delay = (pRegGetValueW(
        HKEY_CURRENT_USER, kDownloadKey, kDelayVal, 0x00000010u, NULL, &orig_delay, &orig_delay_cb
    ) == ERROR_SUCCESS && orig_delay_cb == sizeof(DWORD));
    CHECK(set_reg_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                        HKEY_CURRENT_USER, kDownloadKey, kDelayVal, 0u));

    // Register temporary guest file associations (restored before exit).
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CLASSES_ROOT, L".app439", NULL, L"Pack439AppProgId"));
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CLASSES_ROOT, L".app439", L"PerceivedType", L"application"));
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CLASSES_ROOT, L"Pack439AppProgId", NULL, L"Pack439 Application"));

    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CLASSES_ROOT, L".dang439", NULL, L"Pack439DangProgId"));
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CLASSES_ROOT, L"Pack439DangProgId", NULL, L"Pack439 Script"));
    CHECK(set_reg_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                        HKEY_CLASSES_ROOT, L"Pack439DangProgId", L"EditFlags", 0x00020000u));

    // Install genuine guest modal driver hook.
    HHOOK hhk = pSetWindowsHookExW(
        G_WH_CALLWNDPROC, (void *)driver_hook, NULL, GetCurrentThreadId()
    );
    CHECK(hhk != NULL);

    // 2. Built-in 0x1140 modal interaction: non-dangerous .txt, user chooses IDOK via 0x1147.
    reset_capture(MODE_CLICK_RUN);
    CHECK(pPrompt(owner, L"C:\\Tools\\notes.txt /readonly") == TRUE);
    CHECK(g_shown_count == 1);
    CHECK(g_owner_disabled);
    CHECK(pIsWindowEnabled(owner));
    CHECK(g_focus_id == G_IDCANCEL);
    CHECK(wcscmp(g_cap_title, L"Open File") == 0);
    CHECK(wcscmp(g_cap_header, L"Do you want to open this file?") == 0);
    CHECK(wcscmp(g_cap_name, L"C:\\Tools\\notes.txt /readonly") == 0);
    CHECK(wcscmp(g_cap_btn_run, L"&Open") == 0);
    CHECK(wcslen(g_cap_footer) > 0u);
    CHECK(g_run_visible);
    CHECK(g_run_enabled);
    CHECK(g_run_moved_to_save);
    CHECK(!g_save_visible && !g_save_enabled);
    CHECK(!g_ask_visible && !g_ask_enabled);
    CHECK(!g_pub_visible && !g_pub_enabled && !g_pub_lbl_visible);
    CHECK(!g_from_visible && !g_from_enabled && !g_from_lbl_visible);

    // 3. Unaligned odd-byte UTF-16LE pszCommandLine (base + 1).
    static const WCHAR kOddCmd[] = L"C:\\Tools\\odd_unaligned.txt";
    memcpy(pages + 1, kOddCmd, sizeof(kOddCmd));
    reset_capture(MODE_CLICK_RUN);
    CHECK(pPrompt(owner, (LPCWSTR)(const void *)(pages + 1)) == TRUE);
    CHECK(g_shown_count == 1);
    CHECK(wcscmp(g_cap_name, kOddCmd) == 0);

    // 4. Dangerous custom extension (.dang439 with FTA_ALWAYS_UNSAFE): Security Warning + Cancel -> FALSE.
    reset_capture(MODE_CLICK_CANCEL);
    CHECK(pPrompt(owner, L"C:\\Tools\\script.dang439 /s") == FALSE);
    CHECK(g_shown_count == 1);
    CHECK(wcscmp(g_cap_title, L"Open File - Security Warning") == 0);
    CHECK(wcscmp(g_cap_header, L"Do you want to open this file?") == 0);
    CHECK(wcscmp(g_cap_type, L"Pack439 Script") == 0);
    CHECK(wcscmp(g_cap_btn_run, L"&Open") == 0);

    // Save command (0x1148 -> EndDialog(0x1106) != IDOK) must also return FALSE.
    reset_capture(MODE_SEND_SAVE);
    CHECK(pPrompt(owner, L"C:\\Tools\\script.dang439") == FALSE);
    CHECK(g_shown_count == 1);

    // 5. Perceived application (.app439): "&Run" button, "Do you want to run this file?", WM_CLOSE -> FALSE, then Run -> TRUE.
    static const WCHAR kAppCmd[] = L"  C:\\Tools\\launcher.app439 --go";
    reset_capture(MODE_WM_CLOSE);
    CHECK(pPrompt(owner, kAppCmd) == FALSE);
    CHECK(g_shown_count == 1);
    CHECK(wcscmp(g_cap_title, L"Open File - Security Warning") == 0);
    CHECK(wcscmp(g_cap_header, L"Do you want to run this file?") == 0);
    CHECK(wcscmp(g_cap_name, kAppCmd) == 0);
    CHECK(wcscmp(g_cap_type, L"Pack439 Application") == 0);
    CHECK(wcscmp(g_cap_btn_run, L"&Run") == 0);

    reset_capture(MODE_CLICK_RUN);
    CHECK(pPrompt(owner, kAppCmd) == TRUE);
    CHECK(g_shown_count == 1);

    // 6. Long command line (> 88 WCHARs): front-ellipsified ("..." + tail) in 0x1143.
    static const WCHAR kLongCmd[] =
        L"C:\\long_directory_segment_one\\long_directory_segment_two\\long_directory_segment_three\\tail_marker_439.txt";
    CHECK(wcslen(kLongCmd) > 88u);
    reset_capture(MODE_CLICK_RUN);
    CHECK(pPrompt(owner, kLongCmd) == TRUE);
    CHECK(g_shown_count == 1);
    CHECK(wcsncmp(g_cap_name, L"...", 3u) == 0);
    size_t name_len = wcslen(g_cap_name);
    size_t tail_len = wcslen(L"\\tail_marker_439.txt");
    CHECK(name_len < 96u && name_len > tail_len);
    CHECK(wcscmp(g_cap_name + (name_len - tail_len), L"\\tail_marker_439.txt") == 0);

    // 7. DownloadActivationDelay & WM_NCACTIVATE anti-clickjacking enforcement.
    CHECK(set_reg_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                        HKEY_CURRENT_USER, kDownloadKey, kDelayVal, 50u));

    reset_capture(MODE_DELAY_DEACTIVATE_THEN_CANCEL);
    CHECK(pPrompt(owner, L"C:\\Tools\\payload.exe") == FALSE);
    CHECK(g_shown_count == 1);

    reset_capture(MODE_DELAY_EARLY_IGNORED_THEN_RUN);
    CHECK(pPrompt(owner, L"C:\\Tools\\payload.exe") == TRUE);
    CHECK(g_shown_count == 1);
    CHECK(g_timer_fired == 1);

    // Restore 0ms delay for xpsp2res.dll tests.
    CHECK(set_reg_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                        HKEY_CURRENT_USER, kDownloadKey, kDelayVal, 0u));

    // 8. Guest-supplied xpsp2res.dll PE32+ with RT_DIALOG 0x1140 + RT_STRING table.
    char temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathA(MAX_PATH, temp_dir);
    CHECK(tlen > 0u && tlen + 32u < MAX_PATH);
    char xpsp2_path[MAX_PATH];
    snprintf(xpsp2_path, sizeof(xpsp2_path), "%sxpsp2res.dll", temp_dir);
    CHECK(write_synthetic_xpsp2res_dll(xpsp2_path));

    HMODULE h_xpsp2 = LoadLibraryA(xpsp2_path);
    CHECK(h_xpsp2 != NULL);

    // 8a. Non-dangerous unknown extension -> 0x280e, 0x27ed, 0x27fb, 0x280a.
    reset_capture(MODE_CLICK_RUN);
    CHECK(pPrompt(owner, L"C:\\Tools\\item.unk439") == TRUE);
    CHECK(g_shown_count == 1);
    CHECK(wcscmp(g_cap_title, L"XPSP2_TITLE") == 0);
    CHECK(wcscmp(g_cap_header, L"XPSP2_HDR_OPEN") == 0);
    CHECK(wcscmp(g_cap_footer, L"XPSP2_FTR_SAFE") == 0);
    CHECK(wcscmp(g_cap_type, L"XPSP2_UNK_TYPE") == 0);
    CHECK(wcscmp(g_cap_btn_run, L"XPSP2_BTN_OPEN") == 0);

    // 8b. Dangerous .exe -> 0x280c formatting 0x280e, 0x27ed, 0x27f6.
    reset_capture(MODE_CLICK_CANCEL);
    CHECK(pPrompt(owner, L"C:\\Tools\\danger.exe") == FALSE);
    CHECK(g_shown_count == 1);
    CHECK(wcscmp(g_cap_title, L"[XPSP2_TITLE] XPSP2_WARN") == 0);
    CHECK(wcscmp(g_cap_header, L"XPSP2_HDR_OPEN") == 0);
    CHECK(wcscmp(g_cap_footer, L"XPSP2_FTR_DANG") == 0);

    // 8c. Perceived application .app439 -> 0x280c formatting 0x280e, 0x27ef, 0x27f5, 0x27f1.
    reset_capture(MODE_CLICK_RUN);
    CHECK(pPrompt(owner, L"C:\\Tools\\run.app439") == TRUE);
    CHECK(g_shown_count == 1);
    CHECK(wcscmp(g_cap_title, L"[XPSP2_TITLE] XPSP2_WARN") == 0);
    CHECK(wcscmp(g_cap_header, L"XPSP2_HDR_RUN") == 0);
    CHECK(wcscmp(g_cap_footer, L"XPSP2_FTR_APP") == 0);
    CHECK(wcscmp(g_cap_btn_run, L"XPSP2_BTN_RUN") == 0);

    CHECK(FreeLibrary(h_xpsp2));
    DeleteFileA(xpsp2_path);

    // 9. Cleanup all guest-local hooks, windows, registry keys, and allocations.
    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));

    pRegDeleteTreeW(HKEY_CLASSES_ROOT, L".app439");
    pRegDeleteTreeW(HKEY_CLASSES_ROOT, L"Pack439AppProgId");
    pRegDeleteTreeW(HKEY_CLASSES_ROOT, L".dang439");
    pRegDeleteTreeW(HKEY_CLASSES_ROOT, L"Pack439DangProgId");

    if (had_orig_delay) {
        set_reg_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                      HKEY_CURRENT_USER, kDownloadKey, kDelayVal, orig_delay);
    } else {
        HKEY hk = NULL;
        DWORD disp = 0u;
        if (pRegCreateKeyExW(HKEY_CURRENT_USER, kDownloadKey, 0u, NULL, 0u,
                             KEY_ALL_ACCESS, NULL, &hk, &disp) == ERROR_SUCCESS) {
            pRegDeleteValueW(hk, kDelayVal);
            pRegCloseKey(hk);
        }
    }

    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(shd));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_pack439");
    return 0;
}
