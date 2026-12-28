// Dynamic Win64 guest test for shdocvw.dll #188 (SHIEErrorMsgBox, dialog290).
//
// Exercises:
//   - Ordinal-only (-noname) resolution in Wine 12 shdocvw.spec (#188 present;
//     "SHIEErrorMsgBox" and "#188" absent from named exports)
//   - Verified 7-argument Win64 ABI (int return) matching retail Win10 x64
//     ieframe.dll!SHIEErrorMsgBox (RVA 0x1b9890..0x1b9ba8)
//   - Guard, negative, missing/corrupt MUI, and headless-refusal cases:
//       * NULL, hidden, or invalid HWND without psb -> IDCANCEL (2)
//       * missing / garbage / truncated / non-RT_STRING MUI -> 0 + ERROR_OUTOFMEMORY (14)
//       * headless without guest hook -> 0 + ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459)
//       * invalid/unsupported uType (7, SYSTEMMODAL|TASKMODAL, MB_HELP, MB_USERICON)
//       * missing idError (0x2299) -> 0 + ERROR_OUTOFMEMORY; hostile %3 -> ERROR_INVALID_PARAMETER
//       * 0x4000 PAGE_NOACCESS guard boundaries for pszUrl and invalid psb vtable -> ERROR_NOACCESS
//   - Positive interactive modal dialog tests via real guest WH_CALLWNDPROC hook + real Button
//     BM_CLICK / WM_CLOSE + real guest Win64 COM IShellBrowser & IServiceProvider vtables:
//       * All 5 retail special HRESULTs (0x80072EE5..0x800C0007 -> 0x1000..0x1004)
//       * 16-bit idError truncation (0x000102F4 -> 0x02F4), mshtml.dll.mui 0x08CB title,
//         owner disable/re-enable, IShellBrowser::EnableModelessSB(FALSE) observed while modal
//         and EnableModelessSB(TRUE) after close, balanced AddRef/Release refcounts
//       * Hidden HWND resolved via psb->GetWindow (slot 3) + FormatMessageW system error
//       * Hidden inner psb resolved via IServiceProvider::QueryService(SID_STopLevelBrowser,
//         IID_IShellBrowser) + wininet.dll.mui RT_MESSAGETABLE (0x80072EFD = 12029) +
//         MB_YESNO|MB_DEFBUTTON2 focus & WM_CLOSE ignore
//       * Unknown HRESULT -> 0x02DF fallback, NULL pszUrl -> "", "Program Manager" +
//         pszDesktopTitleW title property, MB_OK WM_CLOSE -> IDOK
//       * Unaligned (+1) pszUrl, exact-fit guard boundary pszUrl, PE32 flat shdocvw.dll.mui
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_ERROR_OUTOFMEMORY                      14u
#define G_ERROR_NOT_SUPPORTED                    50u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_INVALID_FLAGS                    1004u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_S_OK                                   ((HRESULT)0x00000000L)
#define G_E_NOINTERFACE                          ((HRESULT)0x80004002L)
#define G_E_FAIL                                 ((HRESULT)0x80004005L)

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_SHOWWINDOW                          0x0018u
#define G_BM_CLICK                               0x00F5u

#define G_IDICON                                 20
#define G_IDTEXT                                 0xFFFF

#define G_MB_OK                                  0x00000000u
#define G_MB_OKCANCEL                            0x00000001u
#define G_MB_YESNO                               0x00000004u
#define G_MB_ICONERROR                           0x00000010u
#define G_MB_USERICON                            0x00000080u
#define G_MB_DEFBUTTON2                          0x00000100u
#define G_MB_SYSTEMMODAL                         0x00001000u
#define G_MB_TASKMODAL                           0x00002000u
#define G_MB_HELP                                0x00004000u

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");

typedef int (WINAPI *fn_SHIEErrorMsgBox)(
    void   *psb,
    HWND    hwnd,
    HRESULT hrError,
    LPCWSTR pszErrorUnused,
    LPCWSTR pszUrl,
    UINT    idError,
    UINT    uType
);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetDlgCtrlID)(HWND);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef HWND    (WINAPI *fn_GetFocus)(void);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef BOOL    (WINAPI *fn_SetPropW)(HWND, LPCWSTR, HANDLE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);

static fn_CallNextHookEx  g_CallNextHookEx  = NULL;
static fn_GetDlgItem      g_GetDlgItem      = NULL;
static fn_GetDlgCtrlID    g_GetDlgCtrlID    = NULL;
static fn_GetWindowTextW  g_GetWindowTextW  = NULL;
static fn_GetFocus        g_GetFocus        = NULL;
static fn_PostMessageW    g_PostMessageW    = NULL;
static fn_IsWindowEnabled g_IsWindowEnabled = NULL;

static const GUID G_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_IShellBrowser = {
    0x000214E2u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_IServiceProvider = {
    0x6D5140C1u, 0x7436u, 0x11CEu, { 0x80, 0x34, 0x00, 0xAA, 0x00, 0x60, 0x09, 0xFA }
};
static const GUID G_SID_STopLevelBrowser = {
    0xA9227C3Cu, 0x7F8Eu, 0x11D0u, { 0x8C, 0xB0, 0x00, 0xA0, 0xC9, 0x2D, 0xBF, 0xE8 }
};

/* ------------------------------------------------------------------------- */
/* Minimal synthetic guest COM IShellBrowser & IServiceProvider              */
/* ------------------------------------------------------------------------- */

typedef struct GuestBrowser GuestBrowser;
typedef struct GuestSP GuestSP;

struct GuestSP {
    const void *const *vtbl;
    LONG               refs;
    GuestBrowser      *top_browser;
    int                qs_calls;
};

struct GuestBrowser {
    const void *const *vtbl;
    LONG               refs;
    HWND               hwnd;
    GuestSP           *sp;
    int                get_window_calls;
    int                disable_calls;
    int                restore_calls;
    volatile int       modeless_enabled;
};

static HRESULT WINAPI gsp_qi(GuestSP *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_FAIL;
    *ppv = NULL;
    if (riid && (memcmp(riid, &G_IID_IUnknown, sizeof(GUID)) == 0
              || memcmp(riid, &G_IID_IServiceProvider, sizeof(GUID)) == 0)) {
        self->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gsp_addref(GuestSP *self) {
    return (ULONG)(++self->refs);
}

static ULONG WINAPI gsp_release(GuestSP *self) {
    return (ULONG)(--self->refs);
}

static HRESULT WINAPI gsp_query_service(
    GuestSP *self, const GUID *sid, const GUID *iid, void **ppv
) {
    if (!ppv) return G_E_FAIL;
    *ppv = NULL;
    self->qs_calls++;
    if (sid && iid && self->top_browser
        && memcmp(sid, &G_SID_STopLevelBrowser, sizeof(GUID)) == 0
        && memcmp(iid, &G_IID_IShellBrowser, sizeof(GUID)) == 0) {
        self->top_browser->refs++;
        *ppv = self->top_browser;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static const void *const g_sp_vtbl[4] = {
    (const void *)gsp_qi,
    (const void *)gsp_addref,
    (const void *)gsp_release,
    (const void *)gsp_query_service,
};

static HRESULT WINAPI gsb_qi(GuestBrowser *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_FAIL;
    *ppv = NULL;
    if (!riid) return G_E_NOINTERFACE;
    if (memcmp(riid, &G_IID_IServiceProvider, sizeof(GUID)) == 0 && self->sp) {
        self->sp->refs++;
        *ppv = self->sp;
        return G_S_OK;
    }
    if (memcmp(riid, &G_IID_IUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &G_IID_IShellBrowser, sizeof(GUID)) == 0) {
        self->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gsb_addref(GuestBrowser *self) {
    return (ULONG)(++self->refs);
}

static ULONG WINAPI gsb_release(GuestBrowser *self) {
    return (ULONG)(--self->refs);
}

static HRESULT WINAPI gsb_get_window(GuestBrowser *self, HWND *phwnd) {
    self->get_window_calls++;
    if (!phwnd) return G_E_FAIL;
    *phwnd = self->hwnd;
    return self->hwnd ? G_S_OK : G_E_FAIL;
}

static HRESULT WINAPI gsb_unused(GuestBrowser *self) {
    (void)self;
    return G_E_FAIL;
}

static HRESULT WINAPI gsb_enable_modeless(GuestBrowser *self, BOOL fEnable) {
    if (!fEnable) {
        self->disable_calls++;
        self->modeless_enabled = 0;
    } else {
        self->restore_calls++;
        self->modeless_enabled = 1;
    }
    return G_S_OK;
}

static const void *const g_sb_vtbl[10] = {
    (const void *)gsb_qi,
    (const void *)gsb_addref,
    (const void *)gsb_release,
    (const void *)gsb_get_window,
    (const void *)gsb_unused,
    (const void *)gsb_unused,
    (const void *)gsb_unused,
    (const void *)gsb_unused,
    (const void *)gsb_unused,
    (const void *)gsb_enable_modeless,
};

/* ------------------------------------------------------------------------- */
/* Synthetic PE32/PE32+ RT_STRING and RT_MESSAGETABLE builders               */
/* ------------------------------------------------------------------------- */

typedef struct {
    uint16_t       id;
    const wchar_t *text;
} ResStr;

static void put16(BYTE *buf, size_t off, uint16_t v) {
    buf[off]     = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put32(BYTE *buf, size_t off, uint32_t v) {
    buf[off]     = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
    buf[off + 2] = (BYTE)((v >> 16) & 0xFFu);
    buf[off + 3] = (BYTE)((v >> 24) & 0xFFu);
}

static size_t wrap_rsrc_pe(int pe32_plus, const BYTE *rsrc, size_t rsrc_len, BYTE *out, size_t cap) {
    enum { RSRC_RVA = 0x1000u, RSRC_RAW_OFF = 0x200u };
    uint32_t rsrc_vsize    = (uint32_t)rsrc_len;
    uint32_t rsrc_raw_size = (uint32_t)((rsrc_len + 0x1FFu) & ~(size_t)0x1FFu);
    uint32_t size_of_image = RSRC_RVA + ((rsrc_vsize + 0xFFFu) & ~0xFFFu);
    size_t   total_size    = (size_t)RSRC_RAW_OFF + (size_t)rsrc_raw_size;
    if (total_size > cap) return 0;

    memset(out, 0, total_size);
    out[0] = 'M';
    out[1] = 'Z';
    put32(out, 0x3Cu, 0x40u);
    out[0x40] = 'P';
    out[0x41] = 'E';

    uint16_t machine     = pe32_plus ? 0x8664u : 0x014Cu;
    uint16_t opt_size    = pe32_plus ? 240u    : 224u;
    uint16_t opt_magic   = pe32_plus ? 0x020Bu : 0x010Bu;
    size_t   num_rva_rel = pe32_plus ? 108u    : 92u;
    size_t   dd_rel      = pe32_plus ? 112u    : 96u;

    put16(out, 0x44u, machine);
    put16(out, 0x46u, 1u);
    put16(out, 0x54u, opt_size);
    put16(out, 0x56u, 0x2102u);

    size_t opt_off = 0x58u;
    put16(out, opt_off, opt_magic);
    put32(out, opt_off + 56u, size_of_image);
    put32(out, opt_off + 60u, RSRC_RAW_OFF);
    put32(out, opt_off + num_rva_rel, 16u);
    put32(out, opt_off + dd_rel + 16u, RSRC_RVA);
    put32(out, opt_off + dd_rel + 20u, rsrc_vsize);

    size_t sec_off = opt_off + opt_size;
    memcpy(out + sec_off, ".rsrc", 5);
    put32(out, sec_off + 8u,  rsrc_vsize);
    put32(out, sec_off + 12u, RSRC_RVA);
    put32(out, sec_off + 16u, rsrc_raw_size);
    put32(out, sec_off + 20u, RSRC_RAW_OFF);
    put32(out, sec_off + 36u, 0x40000040u);

    memcpy(out + RSRC_RAW_OFF, rsrc, rsrc_len);
    return total_size;
}

static size_t build_mui_pe(
    int pe32_plus, uint16_t lang_id, const ResStr *entries, size_t count, BYTE *out, size_t cap
) {
    enum { MAX_BLOCKS = 16, RSRC_RVA = 0x1000u };
    uint16_t block_ids[MAX_BLOCKS];
    const wchar_t *block_strs[MAX_BLOCKS][16];
    size_t block_count = 0;

    for (size_t i = 0; i < count; i++) {
        uint16_t bid = (uint16_t)((entries[i].id >> 4) + 1u);
        size_t slot = (size_t)(entries[i].id & 0x0Fu);
        size_t bi = block_count;
        for (size_t j = 0; j < block_count; j++) {
            if (block_ids[j] == bid) { bi = j; break; }
        }
        if (bi == block_count) {
            if (block_count >= MAX_BLOCKS) return 0;
            block_ids[block_count] = bid;
            for (size_t s = 0; s < 16; s++) block_strs[block_count][s] = NULL;
            block_count++;
        }
        block_strs[bi][slot] = entries[i].text;
    }
    if (block_count == 0) return 0;

    for (size_t i = 0; i < block_count; i++) {
        for (size_t j = i + 1; j < block_count; j++) {
            if (block_ids[j] < block_ids[i]) {
                uint16_t tid = block_ids[i];
                block_ids[i] = block_ids[j];
                block_ids[j] = tid;
                for (size_t s = 0; s < 16; s++) {
                    const wchar_t *ts = block_strs[i][s];
                    block_strs[i][s] = block_strs[j][s];
                    block_strs[j][s] = ts;
                }
            }
        }
    }

    size_t name_dir_off      = 24u;
    size_t lang_dirs_base    = name_dir_off + 16u + block_count * 8u;
    size_t data_entries_base = lang_dirs_base + block_count * 24u;
    size_t rsrc_pos          = (data_entries_base + block_count * 16u + 3u) & ~(size_t)3u;

    static BYTE rsrc[16384];
    if (rsrc_pos >= sizeof(rsrc)) return 0;
    memset(rsrc, 0, sizeof(rsrc));

    put16(rsrc, 14u, 1u);
    put32(rsrc, 16u, 6u); /* RT_STRING */
    put32(rsrc, 20u, 0x80000000u | (uint32_t)name_dir_off);
    put16(rsrc, name_dir_off + 14u, (uint16_t)block_count);

    for (size_t i = 0; i < block_count; i++) {
        size_t lang_dir_off   = lang_dirs_base + i * 24u;
        size_t data_entry_off = data_entries_base + i * 16u;

        put32(rsrc, name_dir_off + 16u + i * 8u, (uint32_t)block_ids[i]);
        put32(rsrc, name_dir_off + 20u + i * 8u, 0x80000000u | (uint32_t)lang_dir_off);

        put16(rsrc, lang_dir_off + 14u, 1u);
        put32(rsrc, lang_dir_off + 16u, (uint32_t)lang_id);
        put32(rsrc, lang_dir_off + 20u, (uint32_t)data_entry_off);

        rsrc_pos = (rsrc_pos + 3u) & ~(size_t)3u;
        size_t blob_off = rsrc_pos;
        for (size_t s = 0; s < 16; s++) {
            const wchar_t *w = block_strs[i][s];
            size_t len = w ? wcslen(w) : 0u;
            if (rsrc_pos + 2u + len * 2u > sizeof(rsrc)) return 0;
            put16(rsrc, rsrc_pos, (uint16_t)len);
            rsrc_pos += 2u;
            for (size_t k = 0; k < len; k++) {
                put16(rsrc, rsrc_pos, (uint16_t)w[k]);
                rsrc_pos += 2u;
            }
        }
        put32(rsrc, data_entry_off,      (uint32_t)(RSRC_RVA + blob_off));
        put32(rsrc, data_entry_off + 4u, (uint32_t)(rsrc_pos - blob_off));
    }

    return wrap_rsrc_pe(pe32_plus, rsrc, rsrc_pos, out, cap);
}

static size_t build_msgtable_pe(
    uint16_t lang_id, uint32_t msg_id, const wchar_t *text, BYTE *out, size_t cap
) {
    enum { RSRC_RVA = 0x1000u };
    size_t name_dir_off   = 24u;
    size_t lang_dir_off   = name_dir_off + 24u;
    size_t data_entry_off = lang_dir_off + 24u;
    size_t blob_off       = (data_entry_off + 16u + 3u) & ~(size_t)3u;

    size_t text_len = wcslen(text) + 1u;
    size_t entry_len = (4u + text_len * 2u + 3u) & ~(size_t)3u;
    size_t blob_len = 16u + entry_len;

    static BYTE rsrc[4096];
    if (blob_off + blob_len > sizeof(rsrc)) return 0;
    memset(rsrc, 0, blob_off + blob_len);

    put16(rsrc, 14u, 1u);
    put32(rsrc, 16u, 11u); /* RT_MESSAGETABLE */
    put32(rsrc, 20u, 0x80000000u | (uint32_t)name_dir_off);

    put16(rsrc, name_dir_off + 14u, 1u);
    put32(rsrc, name_dir_off + 16u, 1u);
    put32(rsrc, name_dir_off + 20u, 0x80000000u | (uint32_t)lang_dir_off);

    put16(rsrc, lang_dir_off + 14u, 1u);
    put32(rsrc, lang_dir_off + 16u, (uint32_t)lang_id);
    put32(rsrc, lang_dir_off + 20u, (uint32_t)data_entry_off);

    put32(rsrc, data_entry_off,      (uint32_t)(RSRC_RVA + blob_off));
    put32(rsrc, data_entry_off + 4u, (uint32_t)blob_len);

    put32(rsrc, blob_off + 0u,  1u);
    put32(rsrc, blob_off + 4u,  msg_id);
    put32(rsrc, blob_off + 8u,  msg_id);
    put32(rsrc, blob_off + 12u, 16u);
    put16(rsrc, blob_off + 16u, (uint16_t)entry_len);
    put16(rsrc, blob_off + 18u, 1u); /* MESSAGE_RESOURCE_UNICODE */
    for (size_t i = 0; i < text_len; i++) {
        put16(rsrc, blob_off + 20u + i * 2u, (uint16_t)text[i]);
    }

    return wrap_rsrc_pe(1, rsrc, blob_off + blob_len, out, cap);
}

static int write_exact_file(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

typedef struct {
    WCHAR path[MAX_PATH];
    WCHAR bak[MAX_PATH];
    BOOL  had_orig;
} StagedFile;

static int stage_prepare(StagedFile *sf, LPCWSTR path, LPCWSTR suffix) {
    memset(sf, 0, sizeof(*sf));
    swprintf(sf->path, MAX_PATH, L"%ls", path);
    swprintf(sf->bak,  MAX_PATH, L"%ls.%ls", path, suffix);
    sf->had_orig = (GetFileAttributesW(sf->path) != INVALID_FILE_ATTRIBUTES);
    if (sf->had_orig) {
        DeleteFileW(sf->bak);
        if (!MoveFileW(sf->path, sf->bak)) return 0;
    }
    return 1;
}

static void stage_restore(StagedFile *sf) {
    DeleteFileW(sf->path);
    if (sf->had_orig) {
        MoveFileW(sf->bak, sf->path);
    }
}

/* ------------------------------------------------------------------------- */
/* WH_CALLWNDPROC guest interaction driver                                   */
/* ------------------------------------------------------------------------- */

enum {
    ACT_CLICK_BUTTON     = 0,
    ACT_CLOSE            = 1,
    ACT_CLOSE_THEN_CLICK = 2
};

static volatile BOOL        g_hook_armed          = FALSE;
static volatile BOOL        g_hook_fired          = FALSE;
static int                  g_hook_action         = ACT_CLICK_BUTTON;
static int                  g_hook_button_id      = IDOK;
static HWND                 g_hook_owner_check    = NULL;
static const GuestBrowser  *g_hook_browser_check  = NULL;
static BOOL                 g_cap_owner_disabled  = FALSE;
static int                  g_cap_modeless_state  = -99;
static BOOL                 g_cap_has_icon        = FALSE;
static int                  g_cap_focus_id        = 0;
static WCHAR                g_cap_title[256];
static WCHAR                g_cap_body[1024];

static void arm_hook(int action, int button_id, HWND owner_check, const GuestBrowser *sb_check) {
    g_hook_fired         = FALSE;
    g_hook_action        = action;
    g_hook_button_id     = button_id;
    g_hook_owner_check   = owner_check;
    g_hook_browser_check = sb_check;
    g_cap_owner_disabled = FALSE;
    g_cap_modeless_state = -99;
    g_cap_has_icon       = FALSE;
    g_cap_focus_id       = 0;
    g_cap_title[0]       = 0;
    g_cap_body[0]        = 0;
    g_hook_armed         = TRUE;
}

static LRESULT CALLBACK guest_callwndproc_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_hook_armed && !g_hook_fired) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            HWND htxt = g_GetDlgItem(hdlg, G_IDTEXT);
            if (htxt != NULL) {
                g_hook_fired = TRUE;
                g_GetWindowTextW(hdlg, g_cap_title, 255);
                g_GetWindowTextW(htxt, g_cap_body, 1023);
                g_cap_has_icon = (g_GetDlgItem(hdlg, G_IDICON) != NULL);
                HWND hfocus = g_GetFocus();
                g_cap_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;
                if (g_hook_owner_check != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_hook_owner_check);
                }
                if (g_hook_browser_check != NULL) {
                    g_cap_modeless_state = g_hook_browser_check->modeless_enabled;
                }
                if (g_hook_action == ACT_CLICK_BUTTON) {
                    HWND hbtn = g_GetDlgItem(hdlg, g_hook_button_id);
                    if (hbtn != NULL) g_PostMessageW(hbtn, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (g_hook_action == ACT_CLOSE_THEN_CLICK) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                    HWND hbtn = g_GetDlgItem(hdlg, g_hook_button_id);
                    if (hbtn != NULL) g_PostMessageW(hbtn, G_BM_CLICK, 0, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE doc = LoadLibraryW(L"shdocvw.dll");
    CHECK(k32 != NULL && u32 != NULL && doc != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(doc));

    /* #188 is ordinal-only (-noname) in Wine 12 shdocvw.spec. */
    fn_SHIEErrorMsgBox pSHIEErrorMsgBox =
        (fn_SHIEErrorMsgBox)(void *)GetProcAddress(doc, MAKEINTRESOURCEA(188));
    CHECK(pSHIEErrorMsgBox != NULL);
    CHECK(GetProcAddress(doc, "SHIEErrorMsgBox") == NULL);
    CHECK(GetProcAddress(doc, "#188") == NULL);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_SetPropW, SetPropW);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);

    g_CallNextHookEx  = pCallNextHookEx;
    g_GetDlgItem      = pGetDlgItem;
    g_GetDlgCtrlID    = pGetDlgCtrlID;
    g_GetWindowTextW  = pGetWindowTextW;
    g_GetFocus        = pGetFocus;
    g_PostMessageW    = pPostMessageW;
    g_IsWindowEnabled = pIsWindowEnabled;

    /* Prepare guest %SystemRoot%\System32\en-US and flat MUI slots with backup/restore. */
    WCHAR sys_dir[MAX_PATH] = {0};
    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    CHECK(sys_len > 0 && sys_len < MAX_PATH - 64);
    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(sys_dir, NULL);

    WCHAR en_dir[MAX_PATH] = {0};
    swprintf(en_dir, MAX_PATH, L"%ls\\en-US", sys_dir);
    CreateDirectoryW(en_dir, NULL);

    WCHAR p_ie_en[MAX_PATH], p_ie_flat[MAX_PATH];
    WCHAR p_doc_en[MAX_PATH], p_doc_flat[MAX_PATH];
    WCHAR p_lc_en[MAX_PATH], p_lc_flat[MAX_PATH];
    WCHAR p_ms_en[MAX_PATH], p_ms_flat[MAX_PATH];
    WCHAR p_wi_en[MAX_PATH], p_wi_flat[MAX_PATH];

    swprintf(p_ie_en,    MAX_PATH, L"%ls\\ieframe.dll.mui", en_dir);
    swprintf(p_ie_flat,  MAX_PATH, L"%ls\\ieframe.dll.mui", sys_dir);
    swprintf(p_doc_en,   MAX_PATH, L"%ls\\shdocvw.dll.mui", en_dir);
    swprintf(p_doc_flat, MAX_PATH, L"%ls\\shdocvw.dll.mui", sys_dir);
    swprintf(p_lc_en,    MAX_PATH, L"%ls\\shdoclc.dll.mui", en_dir);
    swprintf(p_lc_flat,  MAX_PATH, L"%ls\\shdoclc.dll.mui", sys_dir);
    swprintf(p_ms_en,    MAX_PATH, L"%ls\\mshtml.dll.mui",  en_dir);
    swprintf(p_ms_flat,  MAX_PATH, L"%ls\\mshtml.dll.mui",  sys_dir);
    swprintf(p_wi_en,    MAX_PATH, L"%ls\\wininet.dll.mui", en_dir);
    swprintf(p_wi_flat,  MAX_PATH, L"%ls\\wininet.dll.mui", sys_dir);

    StagedFile sf[10];
    CHECK(stage_prepare(&sf[0], p_ie_en,    L"shdoc290_bak"));
    CHECK(stage_prepare(&sf[1], p_ie_flat,  L"shdoc290_bak"));
    CHECK(stage_prepare(&sf[2], p_doc_en,   L"shdoc290_bak"));
    CHECK(stage_prepare(&sf[3], p_doc_flat, L"shdoc290_bak"));
    CHECK(stage_prepare(&sf[4], p_lc_en,    L"shdoc290_bak"));
    CHECK(stage_prepare(&sf[5], p_lc_flat,  L"shdoc290_bak"));
    CHECK(stage_prepare(&sf[6], p_ms_en,    L"shdoc290_bak"));
    CHECK(stage_prepare(&sf[7], p_ms_flat,  L"shdoc290_bak"));
    CHECK(stage_prepare(&sf[8], p_wi_en,    L"shdoc290_bak"));
    CHECK(stage_prepare(&sf[9], p_wi_flat,  L"shdoc290_bak"));

    HWND hidden = pCreateWindowExW(
        0, L"Static", L"Hidden", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    HWND visible = pCreateWindowExW(
        0, L"Static", L"Visible Owner", WS_POPUP | WS_VISIBLE,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(hidden != NULL && visible != NULL);

    /* --------------------------------------------------------------------- */
    /* 1. Negative, missing/corrupt MUI, headless-refusal & guard cases      */
    /* --------------------------------------------------------------------- */
    CHECK(pSHIEErrorMsgBox(NULL, NULL, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_OK) == IDCANCEL);
    CHECK(pSHIEErrorMsgBox(NULL, hidden, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_OK) == IDCANCEL);
    CHECK(pSHIEErrorMsgBox(NULL, (HWND)(uintptr_t)0xDEADBEEFu, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_OK) == IDCANCEL);

    /* Missing MUI -> 0 + ERROR_OUTOFMEMORY (zero invented strings). */
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_OUTOFMEMORY);

    /* Non-PE garbage rejected cleanly. */
    const BYTE garbage[] = "not a PE resource mui";
    CHECK(write_exact_file(p_ie_en, garbage, (DWORD)sizeof(garbage)));
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_OUTOFMEMORY);

    const ResStr ie_entries[] = {
        { 0x02DFu, L"Generic IE failure" },
        { 0x02F4u, L"Cannot open %1: %2" },
        { 0x0341u, L"Download %1 failed (%2!s!)" },
        { 0x0399u, L"Hostile %3 insert" },
        { 0x1000u, L"Invalid URL syntax" },
        { 0x1001u, L"Server name not resolved" },
        { 0x1002u, L"Unknown protocol" },
        { 0x1003u, L"Redirect failed" },
        { 0x1004u, L"Data not available" },
    };
    static BYTE pe_buf[32768];
    size_t ie_len = build_mui_pe(
        1, 0x0409u, ie_entries, sizeof(ie_entries) / sizeof(ie_entries[0]), pe_buf, sizeof(pe_buf)
    );
    CHECK(ie_len > 0x240u);

    /* Truncated PE rejected cleanly. */
    CHECK(write_exact_file(p_ie_en, pe_buf, 0x220u));
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_OUTOFMEMORY);

    /* Non-RT_STRING PE (type patched to 16) rejected cleanly. */
    put32(pe_buf, 0x200u + 16u, 16u);
    CHECK(write_exact_file(p_ie_en, pe_buf, (DWORD)ie_len));
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_OUTOFMEMORY);
    put32(pe_buf, 0x200u + 16u, 6u);

    /* Stage valid PE32+ ieframe.dll.mui, mshtml.dll.mui, wininet.dll.mui. */
    CHECK(write_exact_file(p_ie_en, pe_buf, (DWORD)ie_len));

    /* Headless without guest hook MUST refuse even MB_OK (zero headless auto-acceptance). */
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_YESNO) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* Invalid/unsupported uType, missing template, hostile %3. */
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, 7u) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_FLAGS);
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_SYSTEMMODAL | G_MB_TASKMODAL) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_FLAGS);
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_HELP) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_USERICON) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2299u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_OUTOFMEMORY);
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, NULL, 0x0399u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 0x4000 PAGE_NOACCESS guard checks for pszUrl and psb. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, (LPCWSTR)(void *)guard, 0x2F4u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    WCHAR *unterm = (WCHAR *)(void *)(guard - 6);
    unterm[0] = L'h'; unterm[1] = L't'; unterm[2] = L't';
    CHECK(pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80070005L, NULL, unterm, 0x2F4u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    CHECK(pSHIEErrorMsgBox((void *)guard, visible, (HRESULT)0x80070005L, NULL, NULL, 0x2F4u, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    /* Stage mshtml.dll.mui (0x08CB caption) and wininet.dll.mui (12029 RT_MESSAGETABLE). */
    const ResStr ms_entries[] = { { 0x08CBu, L"Web Browser Title" } };
    size_t ms_len = build_mui_pe(1, 0x0409u, ms_entries, 1u, pe_buf, sizeof(pe_buf));
    CHECK(ms_len > 0 && write_exact_file(p_ms_en, pe_buf, (DWORD)ms_len));

    size_t wi_len = build_msgtable_pe(0x0409u, 12029u, L"Cannot connect to server", pe_buf, sizeof(pe_buf));
    CHECK(wi_len > 0 && write_exact_file(p_wi_en, pe_buf, (DWORD)wi_len));

    /* --------------------------------------------------------------------- */
    /* 2. Positive interactive modal & guest COM IShellBrowser tests         */
    /* --------------------------------------------------------------------- */
    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_callwndproc_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. Special HRESULT 0x80072EE7 (-> 0x1001) + 16-bit idError truncation +
     *     IShellBrowser EnableModelessSB(FALSE/TRUE) ordering + mshtml 0x08CB title. */
    GuestBrowser top_sb = { g_sb_vtbl, 1, visible, NULL, 0, 0, 0, 1 };
    arm_hook(ACT_CLICK_BUTTON, IDCANCEL, visible, &top_sb);
    int r = pSHIEErrorMsgBox(
        &top_sb, visible, (HRESULT)0x80072EE7L, L"ignored",
        L"https://example.test/nav", 0x000102F4u, G_MB_OKCANCEL | G_MB_ICONERROR
    );
    g_hook_armed = FALSE;
    CHECK(r == IDCANCEL && g_hook_fired && g_cap_has_icon && g_cap_owner_disabled);
    CHECK(g_cap_modeless_state == 0);
    CHECK(pIsWindowEnabled(visible));
    CHECK(wcscmp(g_cap_title, L"Web Browser Title") == 0);
    CHECK(wcscmp(g_cap_body, L"Cannot open https://example.test/nav: Server name not resolved") == 0);
    CHECK(top_sb.disable_calls == 1 && top_sb.restore_calls == 1 && top_sb.modeless_enabled == 1);
    CHECK(top_sb.refs == 1);

    /* 2b. Verify remaining 4 special HRESULTs (0x1000, 0x1002, 0x1003, 0x1004). */
    const struct { HRESULT hr; const wchar_t *expect; } specials[4] = {
        { (HRESULT)0x80072EE5L, L"Cannot open u: Invalid URL syntax" },
        { (HRESULT)0x800C000DL, L"Cannot open u: Unknown protocol" },
        { (HRESULT)0x800C0014L, L"Cannot open u: Redirect failed" },
        { (HRESULT)0x800C0007L, L"Cannot open u: Data not available" },
    };
    for (size_t i = 0; i < 4; i++) {
        arm_hook(ACT_CLICK_BUTTON, IDOK, NULL, NULL);
        r = pSHIEErrorMsgBox(NULL, visible, specials[i].hr, NULL, L"u", 0x02F4u, G_MB_OK);
        g_hook_armed = FALSE;
        CHECK(r == IDOK && g_hook_fired);
        CHECK(wcscmp(g_cap_body, specials[i].expect) == 0);
    }

    /* 2c. Hidden HWND -> psb->GetWindow resolves visible window + system FormatMessageW. */
    arm_hook(ACT_CLICK_BUTTON, IDOK, visible, &top_sb);
    r = pSHIEErrorMsgBox(
        &top_sb, hidden, (HRESULT)0x80070005L, NULL, L"C:\\doc.htm", 0x02F4u, G_MB_OK
    );
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired && g_cap_modeless_state == 0);
    CHECK(top_sb.get_window_calls == 1);
    CHECK(top_sb.disable_calls == 2 && top_sb.restore_calls == 2 && top_sb.refs == 1);
    CHECK(wcsncmp(g_cap_body, L"Cannot open C:\\doc.htm: Access is denied.", 41) == 0);

    /* 2d. Inner psb with hidden GetWindow -> IServiceProvider::QueryService(SID_STopLevelBrowser,
     *     IID_IShellBrowser) -> top_sb->GetWindow + wininet.dll.mui RT_MESSAGETABLE (12029) +
     *     MB_YESNO | MB_DEFBUTTON2 focus & WM_CLOSE ignore. */
    GuestSP sp = { g_sp_vtbl, 1, &top_sb, 0 };
    GuestBrowser inner_sb = { g_sb_vtbl, 1, hidden, &sp, 0, 0, 0, 1 };
    arm_hook(ACT_CLOSE_THEN_CLICK, IDNO, visible, &top_sb);
    r = pSHIEErrorMsgBox(
        &inner_sb, hidden, (HRESULT)0x80072EFDL, NULL, L"https://net.test/dl",
        0x0341u, G_MB_YESNO | G_MB_DEFBUTTON2
    );
    g_hook_armed = FALSE;
    CHECK(r == IDNO && g_hook_fired && g_cap_focus_id == IDNO && g_cap_modeless_state == 0);
    CHECK(wcscmp(g_cap_body, L"Download https://net.test/dl failed (Cannot connect to server)") == 0);
    CHECK(inner_sb.get_window_calls == 1 && inner_sb.disable_calls == 0 && inner_sb.refs == 1);
    CHECK(sp.qs_calls == 1 && sp.refs == 1);
    CHECK(top_sb.get_window_calls == 2 && top_sb.disable_calls == 3 && top_sb.restore_calls == 3 && top_sb.refs == 1);

    /* 2e. Remove mshtml.dll.mui -> owner text fallback + "Program Manager" pszDesktopTitleW prop +
     *     unknown HRESULT -> 0x02DF fallback + NULL pszUrl -> "" + MB_OK WM_CLOSE -> IDOK. */
    DeleteFileW(p_ms_en);
    HWND pm = pCreateWindowExW(
        0, L"Static", L"Program Manager", WS_POPUP | WS_VISIBLE,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(pm != NULL);
    static const WCHAR desktop_caption[] = L"Desktop Custom Caption";
    CHECK(pSetPropW(pm, L"pszDesktopTitleW", (HANDLE)(uintptr_t)desktop_caption));

    arm_hook(ACT_CLOSE, 0, pm, NULL);
    r = pSHIEErrorMsgBox(NULL, pm, (HRESULT)0x80049999L, NULL, NULL, 0x02F4u, G_MB_OK);
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Desktop Custom Caption") == 0);
    CHECK(wcscmp(g_cap_body, L"Cannot open : Generic IE failure") == 0);

    /* 2f. Unaligned (+1) pszUrl + exact-fit NUL-terminated pszUrl ending right at guard page. */
    BYTE raw_url[64];
    memset(raw_url, 0xCC, sizeof(raw_url));
    memcpy(raw_url + 1, L"odd://1", (wcslen(L"odd://1") + 1u) * sizeof(WCHAR));
    arm_hook(ACT_CLICK_BUTTON, IDOK, NULL, NULL);
    r = pSHIEErrorMsgBox(
        NULL, visible, (HRESULT)0x80072EE5L, NULL, (LPCWSTR)(void *)(raw_url + 1), 0x02F4u, G_MB_OK
    );
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired && raw_url[0] == 0xCC);
    CHECK(wcscmp(g_cap_title, L"Visible Owner") == 0);
    CHECK(wcscmp(g_cap_body, L"Cannot open odd://1: Invalid URL syntax") == 0);

    WCHAR *exact_url = (WCHAR *)(void *)(guard - 8);
    exact_url[0] = L'U'; exact_url[1] = L'R'; exact_url[2] = L'L'; exact_url[3] = 0;
    arm_hook(ACT_CLICK_BUTTON, IDOK, NULL, NULL);
    r = pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80072EE5L, NULL, exact_url, 0x02F4u, G_MB_OK);
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(wcscmp(g_cap_body, L"Cannot open URL: Invalid URL syntax") == 0);

    /* --------------------------------------------------------------------- */
    /* 3. PE32 (0x10B) flat shdocvw.dll.mui fallback when ieframe.mui absent */
    /* --------------------------------------------------------------------- */
    DeleteFileW(p_ie_en);
    const ResStr pe32_entries[] = {
        { 0x02DFu, L"PE32 fallback" },
        { 0x02F4u, L"Flat[%1]=%2" },
    };
    size_t pe32_len = build_mui_pe(0, 0x0000u, pe32_entries, 2u, pe_buf, sizeof(pe_buf));
    CHECK(pe32_len > 0 && write_exact_file(p_doc_flat, pe_buf, (DWORD)pe32_len));

    arm_hook(ACT_CLICK_BUTTON, IDOK, NULL, NULL);
    r = pSHIEErrorMsgBox(NULL, visible, (HRESULT)0x80049999L, NULL, L"p32", 0x02F4u, G_MB_OK);
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(wcscmp(g_cap_body, L"Flat[p32]=PE32 fallback") == 0);

    /* Cleanup */
    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(pm));
    CHECK(pDestroyWindow(visible));
    CHECK(pDestroyWindow(hidden));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    for (size_t i = 0; i < 10; i++) {
        stage_restore(&sf[i]);
    }

    CHECK(FreeLibrary(doc));
    CHECK(FreeLibrary(u32));
    puts("PASS zero_shdoc290");
    return 0;
}
