// Dynamic Win64 guest test for windows.storage.dll!STORAGE_SHConfirmOperation (confirm273).
//
// Exercises:
//   - Named-only resolution in Wine 12 windows.storage.spec (must not hijack retail #557)
//   - Verified 3-argument Win64 ABI (HRESULT return), exact 0x60 CONFIRMOP / 0x68 CONFIRMOP_WITH_SIZE
//     layout, exact STGOP / CONFIRM_FLAGS / STCONFIRM_* / CONFIRMATIONRESPONSE enums
//   - Guard, negative, missing/corrupt MUI, and headless-refusal cases:
//       * NULL pco, wrong cbSize, NULL pResponse, overlapping pResponse/pfAll -> E_INVALIDARG
//       * mutually exclusive dwFlags bits 0x1/0x2 or text bit without pszMsg -> E_INVALIDARG
//       * invalid hwndOwner -> 0x80070578
//       * missing / garbage / truncated / non-RT_STRING shell32.dll.mui -> E_FAIL (zero invented strings)
//       * headless without guest hook -> 0x800705B3 (zero headless auto-acceptance)
//       * conflict proxy GUID with NULL or non-IShellItem2 COM objects -> E_POINTER / E_NOINTERFACE
//       * 0x4000 PAGE_NOACCESS guard boundaries for pco, partial pco, pResponse, pfAll, pszMsg
//   - Positive interactive modal confirmation tests via guest WH_CALLWNDPROC + real Button/Checkbox
//     BM_CLICK / WM_CLOSE / WM_TIMER and guest IShellItem2 / IConfirmationAutoRetry COM vtables:
//       * Table 1 single & multi-item (cItems > 1 auto-sets 0x20), ApplyAll (0x4117) + 0x4220 count,
//         owner disable/re-enable, IDRETRY clearing *pfAll
//       * Elevated CONFIRM_FLAG_ELEVATED (0x40) -> 0x421a, focus 0x64, initial *pfAll == TRUE
//       * Table 2 (STCONFIRM_STREAM_LOSS_STREAM) & Table 3 (STCONFIRM_PROPERTIES_LOSS_STREAM)
//       * Multiple delete (STCONFIRM_RECYCLE_MULTIPLE) with comma formatting & ApplyAll hidden
//       * Unexpected error (STCONFIRM_UNEXPECTED_ERROR) Table 4 hit & miss (0x41E9/0x41EA)
//       * Cloud file delete (STCONFIRM_DELETE_CLOUDFILE) with IDC_DO_NOT_SHOW (0x4252) & IDYES focus
//       * Conflict proxy (STCONFIRM_REPLACE_STREAM) with two guest IShellItem2 objects
//       * Auto-retry COM callback (pAutoRetry) dismissing via WM_TIMER -> CONFRESP_RETRY (2)
//       * Unaligned (+1 byte) struct/outputs/pszMsg + unknown GUID fallback + PE32 flat MUI fallback
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                               0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_S_OK                                    ((HRESULT)0x00000000L)
#define G_S_FALSE                                 ((HRESULT)0x00000001L)
#define G_E_NOINTERFACE                           ((HRESULT)0x80004002L)
#define G_E_POINTER                               ((HRESULT)0x80004003L)
#define G_E_FAIL                                  ((HRESULT)0x80004005L)
#define G_E_INVALIDARG                            ((HRESULT)0x80070057L)
#define G_HR_NOACCESS                             ((HRESULT)0x800703E6L)
#define G_HR_INVALID_HWND                         ((HRESULT)0x80070578L)
#define G_HR_REQUIRES_INTERACTIVE                 ((HRESULT)0x800705B3L)

#define G_CONFIRM_FLAG_CLIP_TEXT                  0x00000001u
#define G_CONFIRM_FLAG_TEXT_NO_CLIP               0x00000002u
#define G_CONFIRM_FLAG_APPLY_TO_ALL               0x00000008u
#define G_CONFIRM_FLAG_ELEVATED                   0x00000040u

#define G_STGOP_MOVE                              1u
#define G_STGOP_COPY                              2u
#define G_STGOP_RENAME                            6u

#define G_CONFRESP_YES                            0u
#define G_CONFRESP_NO                             1u
#define G_CONFRESP_RETRY                          2u
#define G_CONFRESP_CANCEL                         4u
#define G_CONFRESP_CONTINUE_ELEVATED              7u

#define G_IDC_ELEVATE                             0x0064
#define G_IDC_APPLY_ALL                           0x4117
#define G_IDC_DESCRIPTION                         0x418B
#define G_IDC_DO_NOT_SHOW                         0x4252
#define G_IDC_DESCRIPTION_LINK                    0x4260

#define G_WH_CALLWNDPROC                          4
#define G_WM_CLOSE                                0x0010u
#define G_WM_SHOWWINDOW                           0x0018u
#define G_WM_TIMER                                0x0113u
#define G_BM_CLICK                                0x00F5u

typedef struct {
    DWORD  dwFlags;
    DWORD  op;
    DWORD  fFolder;
    GUID   cop;
    DWORD  itemIndex;
    DWORD  itemTotal;
    DWORD  cItems;
    void  *psiItem;
    void  *psiDest;
    HRESULT hrError;
    DWORD  _pad1;
    LPCWSTR pszMsg;
    void  *pAutoRetry;
    HWND   hwndOwner;
    DWORD  cRemainingItems;
    DWORD  _pad2;
} G_CONFIRMOP;

typedef struct {
    DWORD       cbSize;
    DWORD       _pad0;
    G_CONFIRMOP op;
} G_CONFIRMOP_WITH_SIZE;

_Static_assert(sizeof(G_CONFIRMOP) == 0x60, "CONFIRMOP size");
_Static_assert(sizeof(G_CONFIRMOP_WITH_SIZE) == 0x68, "CONFIRMOP_WITH_SIZE size");

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");

typedef HRESULT (WINAPI *fn_STORAGE_SHConfirmOperation)(
    const void *pco,
    DWORD      *pResponse,
    BOOL       *pfAll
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
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef void   *(WINAPI *fn_CoTaskMemAlloc)(SIZE_T);

static fn_CallNextHookEx  g_CallNextHookEx  = NULL;
static fn_GetDlgItem      g_GetDlgItem      = NULL;
static fn_GetDlgCtrlID    g_GetDlgCtrlID    = NULL;
static fn_GetWindowTextW  g_GetWindowTextW  = NULL;
static fn_GetFocus        g_GetFocus        = NULL;
static fn_PostMessageW    g_PostMessageW    = NULL;
static fn_IsWindowEnabled g_IsWindowEnabled = NULL;
static fn_CoTaskMemAlloc  g_CoTaskMemAlloc  = NULL;

static GUID make_stconfirm(uint32_t id) {
    GUID g;
    memset(&g, 0, sizeof(g));
    g.Data1 = id;
    return g;
}

static const GUID G_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IShellItem2 = {
    0x7e9fb0d3u, 0x919fu, 0x4307u, {0xab, 0x2e, 0x9b, 0x18, 0x60, 0x31, 0x0c, 0x93}
};

/* Minimal guest IShellItem2 mock COM object. */
typedef struct {
    void *const   *vtbl;
    LONG           refs;
    const wchar_t *name;
    const wchar_t *owner;
    BOOL           support_item2;
} GuestShellItem;

static HRESULT WINAPI guest_item_qi(void *self, const GUID *riid, void **ppv) {
    GuestShellItem *it = (GuestShellItem *)self;
    if (!ppv) return G_E_POINTER;
    if (memcmp(riid, &G_IID_IUnknown, sizeof(GUID)) == 0 ||
        (it->support_item2 && memcmp(riid, &G_IID_IShellItem2, sizeof(GUID)) == 0)) {
        it->refs++;
        *ppv = self;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}

static ULONG WINAPI guest_item_addref(void *self) {
    GuestShellItem *it = (GuestShellItem *)self;
    return (ULONG)(++it->refs);
}

static ULONG WINAPI guest_item_release(void *self) {
    GuestShellItem *it = (GuestShellItem *)self;
    if (it->refs > 0) it->refs--;
    return (ULONG)it->refs;
}

static HRESULT WINAPI guest_item_stub(void *self) {
    (void)self;
    return G_E_NOINTERFACE;
}

static HRESULT WINAPI guest_item_get_display_name(void *self, DWORD sigdn, LPWSTR *ppsz) {
    (void)sigdn;
    GuestShellItem *it = (GuestShellItem *)self;
    if (!ppsz || !it->name) return G_E_FAIL;
    size_t n = wcslen(it->name) + 1u;
    WCHAR *mem = (WCHAR *)g_CoTaskMemAlloc(n * sizeof(WCHAR));
    if (!mem) return G_E_FAIL;
    memcpy(mem, it->name, n * sizeof(WCHAR));
    *ppsz = mem;
    return G_S_OK;
}

static HRESULT WINAPI guest_item_get_string(void *self, const void *pkey, LPWSTR *ppsz) {
    (void)pkey;
    GuestShellItem *it = (GuestShellItem *)self;
    if (!ppsz || !it->owner) return G_E_FAIL;
    size_t n = wcslen(it->owner) + 1u;
    WCHAR *mem = (WCHAR *)g_CoTaskMemAlloc(n * sizeof(WCHAR));
    if (!mem) return G_E_FAIL;
    memcpy(mem, it->owner, n * sizeof(WCHAR));
    *ppsz = mem;
    return G_S_OK;
}

static void *const g_item_vtbl[18] = {
    (void *)guest_item_qi,               /* 0: QueryInterface */
    (void *)guest_item_addref,           /* 1: AddRef */
    (void *)guest_item_release,          /* 2: Release */
    (void *)guest_item_stub,             /* 3: BindToHandler */
    (void *)guest_item_stub,             /* 4: GetParent */
    (void *)guest_item_get_display_name, /* 5: GetDisplayName */
    (void *)guest_item_stub,             /* 6 */
    (void *)guest_item_stub,             /* 7 */
    (void *)guest_item_stub,             /* 8 */
    (void *)guest_item_stub,             /* 9 */
    (void *)guest_item_stub,             /* 10 */
    (void *)guest_item_stub,             /* 11 */
    (void *)guest_item_stub,             /* 12 */
    (void *)guest_item_stub,             /* 13 */
    (void *)guest_item_stub,             /* 14 */
    (void *)guest_item_stub,             /* 15 */
    (void *)guest_item_stub,             /* 16 */
    (void *)guest_item_get_string,       /* 17: IShellItem2::GetString */
};

/* Minimal guest IConfirmationAutoRetry mock COM object. */
typedef struct {
    void *const *vtbl;
    DWORD        interval_ms;
    DWORD        polls;
} GuestAutoRetry;

static HRESULT WINAPI guest_ar_qi(void *self, const GUID *riid, void **ppv) {
    (void)self; (void)riid;
    if (ppv) *ppv = NULL;
    return G_E_NOINTERFACE;
}

static ULONG WINAPI guest_ar_ref(void *self) {
    (void)self;
    return 1u;
}

static HRESULT WINAPI guest_ar_get_interval(void *self, DWORD *pms) {
    GuestAutoRetry *ar = (GuestAutoRetry *)self;
    *pms = ar->interval_ms;
    return G_S_OK;
}

static HRESULT WINAPI guest_ar_should_retry(void *self) {
    GuestAutoRetry *ar = (GuestAutoRetry *)self;
    ar->polls++;
    return G_S_OK;
}

static void *const g_ar_vtbl[5] = {
    (void *)guest_ar_qi,
    (void *)guest_ar_ref,
    (void *)guest_ar_ref,
    (void *)guest_ar_get_interval,
    (void *)guest_ar_should_retry,
};

/* Synthetic PE32 / PE32+ RT_STRING resource builder (same layout as zero_confirm213.c). */
typedef struct _ResStr {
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

static size_t build_synthetic_mui_pe(
    int pe32_plus,
    uint16_t lang_id,
    const ResStr *entries,
    size_t entry_count,
    BYTE *out,
    size_t out_cap
) {
    enum { MAX_BLOCKS = 48, RSRC_RVA = 0x1000u, RSRC_RAW_OFF = 0x200u };
    uint16_t block_ids[MAX_BLOCKS];
    const wchar_t *block_strs[MAX_BLOCKS][16];
    size_t block_count = 0;

    for (size_t i = 0; i < entry_count; i++) {
        uint16_t bid = (uint16_t)((entries[i].id >> 4) + 1u);
        size_t slot = (size_t)(entries[i].id & 0x0Fu);
        size_t bi = block_count;
        for (size_t j = 0; j < block_count; j++) {
            if (block_ids[j] == bid) {
                bi = j;
                break;
            }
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
                uint16_t tmp_id = block_ids[i];
                block_ids[i] = block_ids[j];
                block_ids[j] = tmp_id;
                for (size_t s = 0; s < 16; s++) {
                    const wchar_t *tmp_s = block_strs[i][s];
                    block_strs[i][s] = block_strs[j][s];
                    block_strs[j][s] = tmp_s;
                }
            }
        }
    }

    size_t name_dir_off      = 16u + 8u;
    size_t lang_dirs_base    = name_dir_off + 16u + block_count * 8u;
    size_t data_entries_base = lang_dirs_base + block_count * 24u;
    size_t rsrc_pos          = (data_entries_base + block_count * 16u + 3u) & ~(size_t)3u;

    static BYTE rsrc[32768];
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
        size_t blob_len = rsrc_pos - blob_off;
        put32(rsrc, data_entry_off,      (uint32_t)(RSRC_RVA + blob_off));
        put32(rsrc, data_entry_off + 4u, (uint32_t)blob_len);
    }

    uint32_t rsrc_vsize    = (uint32_t)rsrc_pos;
    uint32_t rsrc_raw_size = (uint32_t)((rsrc_pos + 0x1FFu) & ~(size_t)0x1FFu);
    uint32_t size_of_image = RSRC_RVA + ((rsrc_vsize + 0xFFFu) & ~0xFFFu);
    size_t total_size      = (size_t)RSRC_RAW_OFF + (size_t)rsrc_raw_size;
    if (total_size > out_cap) return 0;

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

    memcpy(out + RSRC_RAW_OFF, rsrc, rsrc_pos);
    return total_size;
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

/* WH_CALLWNDPROC driver for genuine guest modal dialog inspection & interaction. */
enum {
    ACT_CLICK_BUTTON = 0,
    ACT_CLOSE        = 1,
    ACT_SEND_TIMER   = 2
};

static volatile BOOL g_hook_armed           = FALSE;
static volatile BOOL g_hook_fired           = FALSE;
static int           g_hook_action          = ACT_CLICK_BUTTON;
static BOOL          g_hook_toggle_all      = FALSE;
static int           g_hook_button_id       = IDYES;
static HWND          g_hook_owner_check     = NULL;
static BOOL          g_cap_owner_disabled   = FALSE;
static BOOL          g_cap_has_apply_all    = FALSE;
static BOOL          g_cap_has_do_not_show  = FALSE;
static BOOL          g_cap_has_skip         = FALSE;
static int           g_cap_focus_id         = 0;
static WCHAR         g_cap_title[256];
static WCHAR         g_cap_body[1024];
static WCHAR         g_cap_apply_all[256];

static void arm_hook(int action, BOOL toggle_all, int button_id, HWND owner_check) {
    g_hook_fired          = FALSE;
    g_hook_action         = action;
    g_hook_toggle_all     = toggle_all;
    g_hook_button_id      = button_id;
    g_hook_owner_check    = owner_check;
    g_cap_owner_disabled  = FALSE;
    g_cap_has_apply_all   = FALSE;
    g_cap_has_do_not_show = FALSE;
    g_cap_has_skip        = FALSE;
    g_cap_focus_id        = 0;
    g_cap_title[0]        = 0;
    g_cap_body[0]         = 0;
    g_cap_apply_all[0]    = 0;
    g_hook_armed          = TRUE;
}

static LRESULT CALLBACK guest_callwndproc_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_hook_armed && !g_hook_fired) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            HWND hdesc = g_GetDlgItem(hdlg, G_IDC_DESCRIPTION);
            if (!hdesc) hdesc = g_GetDlgItem(hdlg, G_IDC_DESCRIPTION_LINK);
            if (hdesc != NULL) {
                g_hook_fired = TRUE;
                g_GetWindowTextW(hdlg, g_cap_title, 255);
                g_GetWindowTextW(hdesc, g_cap_body, 1023);
                HWND hchk = g_GetDlgItem(hdlg, G_IDC_APPLY_ALL);
                g_cap_has_apply_all = (hchk != NULL);
                if (hchk != NULL) {
                    g_GetWindowTextW(hchk, g_cap_apply_all, 255);
                }
                g_cap_has_do_not_show = (g_GetDlgItem(hdlg, G_IDC_DO_NOT_SHOW) != NULL);
                g_cap_has_skip = (g_GetDlgItem(hdlg, IDNO) != NULL);
                HWND hfocus = g_GetFocus();
                g_cap_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;
                if (g_hook_owner_check != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_hook_owner_check);
                }

                if (g_hook_action == ACT_CLICK_BUTTON) {
                    if (g_hook_toggle_all && hchk != NULL) {
                        g_PostMessageW(hchk, G_BM_CLICK, 0, 0);
                    }
                    HWND hbtn = g_GetDlgItem(hdlg, g_hook_button_id);
                    if (hbtn != NULL) {
                        g_PostMessageW(hbtn, G_BM_CLICK, 0, 0);
                    }
                } else if (g_hook_action == ACT_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (g_hook_action == ACT_SEND_TIMER) {
                    g_PostMessageW(hdlg, G_WM_TIMER, 1u, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

static G_CONFIRMOP_WITH_SIZE make_op(uint32_t cop_id) {
    G_CONFIRMOP_WITH_SIZE s;
    memset(&s, 0, sizeof(s));
    s.cbSize = sizeof(G_CONFIRMOP_WITH_SIZE);
    s.op.op = G_STGOP_COPY;
    s.op.cop = make_stconfirm(cop_id);
    s.op.cItems = 1u;
    return s;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE ws  = LoadLibraryW(L"windows.storage.dll");
    CHECK(k32 != NULL && u32 != NULL && ole != NULL && ws != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(ole) && is_port_builtin(ws));

    GET(ws, fn_STORAGE_SHConfirmOperation, STORAGE_SHConfirmOperation);

    /* Named-only in Wine 12 windows.storage.spec; must not alias retail ordinal #557. */
    FARPROC ord557 = GetProcAddress(ws, MAKEINTRESOURCEA(557));
    CHECK((void *)ord557 != (void *)pSTORAGE_SHConfirmOperation);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(ole, fn_CoTaskMemAlloc, CoTaskMemAlloc);

    g_CallNextHookEx  = pCallNextHookEx;
    g_GetDlgItem      = pGetDlgItem;
    g_GetDlgCtrlID    = pGetDlgCtrlID;
    g_GetWindowTextW  = pGetWindowTextW;
    g_GetFocus        = pGetFocus;
    g_PostMessageW    = pPostMessageW;
    g_IsWindowEnabled = pIsWindowEnabled;
    g_CoTaskMemAlloc  = pCoTaskMemAlloc;

    /* Prepare guest %SystemRoot%\System32\en-US\shell32.dll.mui and flat fallback. */
    WCHAR sys_dir[MAX_PATH] = {0};
    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    CHECK(sys_len > 0 && sys_len < MAX_PATH - 64);
    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(sys_dir, NULL);

    WCHAR en_dir[MAX_PATH]   = {0};
    WCHAR en_mui[MAX_PATH]   = {0};
    WCHAR en_bak[MAX_PATH]   = {0};
    WCHAR flat_mui[MAX_PATH] = {0};
    WCHAR flat_bak[MAX_PATH] = {0};
    swprintf(en_dir,   MAX_PATH, L"%ls\\en-US", sys_dir);
    swprintf(en_mui,   MAX_PATH, L"%ls\\en-US\\shell32.dll.mui", sys_dir);
    swprintf(en_bak,   MAX_PATH, L"%ls\\en-US\\shell32.dll.mui.confirm273_bak", sys_dir);
    swprintf(flat_mui, MAX_PATH, L"%ls\\shell32.dll.mui", sys_dir);
    swprintf(flat_bak, MAX_PATH, L"%ls\\shell32.dll.mui.confirm273_bak", sys_dir);
    CreateDirectoryW(en_dir, NULL);

    BOOL had_en   = (GetFileAttributesW(en_mui) != INVALID_FILE_ATTRIBUTES);
    BOOL had_flat = (GetFileAttributesW(flat_mui) != INVALID_FILE_ATTRIBUTES);
    if (had_en) {
        DeleteFileW(en_bak);
        CHECK(MoveFileW(en_mui, en_bak));
    }
    if (had_flat) {
        DeleteFileW(flat_bak);
        CHECK(MoveFileW(flat_mui, flat_bak));
    }

    /* --------------------------------------------------------------------- */
    /* 1. Negative, missing/corrupt MUI, headless-refusal & guard cases      */
    /* --------------------------------------------------------------------- */
    DWORD resp = 0xDEADBEEFu;
    BOOL  f_all = 99;
    G_CONFIRMOP_WITH_SIZE op = make_op(0x05u); /* STCONFIRM_RECYCLE_STREAM */

    CHECK(pSTORAGE_SHConfirmOperation(NULL, &resp, &f_all) == G_E_INVALIDARG);
    CHECK(resp == 0xDEADBEEFu && f_all == 99);

    op.cbSize = 0x60u;
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_E_INVALIDARG);
    op.cbSize = sizeof(G_CONFIRMOP_WITH_SIZE);

    CHECK(pSTORAGE_SHConfirmOperation(&op, NULL, &f_all) == G_E_INVALIDARG);
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, (BOOL *)&resp) == G_E_INVALIDARG);

    op.op.dwFlags = G_CONFIRM_FLAG_CLIP_TEXT | G_CONFIRM_FLAG_TEXT_NO_CLIP;
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_E_INVALIDARG);
    op.op.dwFlags = G_CONFIRM_FLAG_CLIP_TEXT;
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_E_INVALIDARG);
    op.op.dwFlags = G_CONFIRM_FLAG_TEXT_NO_CLIP;
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_E_INVALIDARG);
    op.op.dwFlags = 0u;

    op.op.hwndOwner = (HWND)(uintptr_t)0xDEADBEEFu;
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_HR_INVALID_HWND);
    op.op.hwndOwner = NULL;

    /* Missing MUI -> E_FAIL (zero invented strings). */
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_E_FAIL);
    CHECK(resp == 0xDEADBEEFu);

    /* Non-PE garbage rejected cleanly. */
    const BYTE garbage[] = "not a PE resource mui";
    CHECK(write_exact_file(en_mui, garbage, (DWORD)sizeof(garbage)));
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_E_FAIL);

    const ResStr pe64_entries[] = {
        { 0x41EDu, L"Delete File" },
        { 0x4152u, L"Recycle file %1?" },
        { 0x4198u, L"Delete Multiple Items" },
        { 0x419Eu, L"Recycle %1 items?" },
        { 0x4144u, L"File Access Denied" },
        { 0x41B5u, L"Need permission from %4 to change %1" },
        { 0x42C3u, L"Need admin permission to copy file" },
        { 0x4132u, L"Confirm Stream Loss" },
        { 0x416Du, L"Move %1 without extra properties?" },
        { 0x41C0u, L"Confirm Property Loss" },
        { 0x41CFu, L"Rename %1 losing properties?" },
        { 0x41ECu, L"Error Copying File" },
        { 0x1802u, L"Item %1 could not be found" },
        { 0x42E2u, L"Unexpected error: %5 (%3)" },
        { 0x41E9u, L"Error 0x%08X: %s" },
        { 0x41EAu, L"Unspecified shell error" },
        { 0x4254u, L"Delete cloud file?" },
        { 0x4284u, L"Replace or Skip Files" },
        { 0x4285u, L"Replace %2 with %1?" },
        { 0x4220u, L"Do this for the next %1 conflicts" },
        { 0x4142u, L"File In Use" },
        { 0x41ABu, L"The file is open in another program" },
    };

    static BYTE pe_buf[49152];
    size_t pe64_len = build_synthetic_mui_pe(
        1, 0x0409u, pe64_entries, sizeof(pe64_entries) / sizeof(pe64_entries[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe64_len > 0x240u);

    /* Truncated PE rejected cleanly. */
    CHECK(write_exact_file(en_mui, pe_buf, 0x220u));
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_E_FAIL);

    /* Non-RT_STRING PE rejected cleanly. */
    put32(pe_buf, 0x200u + 16u, 16u);
    CHECK(write_exact_file(en_mui, pe_buf, (DWORD)pe64_len));
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_E_FAIL);
    put32(pe_buf, 0x200u + 16u, 6u);

    /* Stage valid PE32+ shell32.dll.mui fixture. */
    CHECK(write_exact_file(en_mui, pe_buf, (DWORD)pe64_len));

    /* Headless without any guest hook MUST refuse honestly (zero headless auto-acceptance). */
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_HR_REQUIRES_INTERACTIVE);
    CHECK(resp == 0xDEADBEEFu && f_all == 99);

    /* Conflict proxy GUID requires two valid IShellItem2 objects. */
    G_CONFIRMOP_WITH_SIZE conflict_op = make_op(0x10u); /* STCONFIRM_REPLACE_STREAM */
    CHECK(pSTORAGE_SHConfirmOperation(&conflict_op, &resp, &f_all) == G_E_POINTER);

    GuestShellItem bad_item  = { g_item_vtbl, 1, L"a.txt", NULL, FALSE };
    GuestShellItem item_a    = { g_item_vtbl, 1, L"report.docx", L"Alice", TRUE };
    GuestShellItem item_b    = { g_item_vtbl, 1, L"dest.docx", NULL, TRUE };
    conflict_op.op.psiItem = &bad_item;
    conflict_op.op.psiDest = &item_b;
    CHECK(pSTORAGE_SHConfirmOperation(&conflict_op, &resp, &f_all) == G_E_NOINTERFACE);

    /* 0x4000 PAGE_NOACCESS guard boundaries. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(pSTORAGE_SHConfirmOperation(guard, &resp, &f_all) == G_HR_NOACCESS);
    put32(guard - 16, 0, sizeof(G_CONFIRMOP_WITH_SIZE));
    CHECK(pSTORAGE_SHConfirmOperation(guard - 16, &resp, &f_all) == G_HR_NOACCESS);
    put32(guard - 4, 0, 0x40u);
    CHECK(pSTORAGE_SHConfirmOperation(guard - 4, &resp, &f_all) == G_E_INVALIDARG);

    CHECK(pSTORAGE_SHConfirmOperation(&op, (DWORD *)(void *)guard, &f_all) == G_HR_NOACCESS);
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, (BOOL *)(void *)guard) == G_HR_NOACCESS);
    op.op.pszMsg = (LPCWSTR)(void *)guard;
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_HR_NOACCESS);
    op.op.pszMsg = NULL;

    /* --------------------------------------------------------------------- */
    /* 2. Positive interactive tests via real guest modal dialog interaction */
    /* --------------------------------------------------------------------- */
    HWND owner = pCreateWindowExW(
        0, L"Static", L"Owner", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_callwndproc_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. Table 1 single-item STCONFIRM_RECYCLE_STREAM + ApplyAll + cRemainingItems + owner disable. */
    op = make_op(0x05u);
    op.op.hwndOwner = owner;
    op.op.dwFlags = G_CONFIRM_FLAG_APPLY_TO_ALL;
    op.op.cRemainingItems = 1234u;
    op.op.psiItem = &item_a;
    arm_hook(ACT_CLICK_BUTTON, TRUE, IDYES, owner);
    CHECK(pSTORAGE_SHConfirmOperation(&op, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_YES && f_all == TRUE);
    CHECK(g_hook_fired && g_cap_owner_disabled && g_cap_has_apply_all);
    CHECK(pIsWindowEnabled(owner));
    CHECK(wcscmp(g_cap_title, L"Delete File") == 0);
    CHECK(wcscmp(g_cap_body, L"Recycle file report.docx?") == 0);
    CHECK(wcscmp(g_cap_apply_all, L"Do this for the next 1,234 conflicts") == 0);

    /* 2b. Table 1 multi-item (cItems > 1 auto-sets 0x20 -> 0x4200 Skip present) + IDRETRY clears *pfAll. */
    G_CONFIRMOP_WITH_SIZE acc = make_op(0x2Fu); /* STCONFIRM_ACCESS_DENIED_STREAM */
    acc.op.dwFlags = G_CONFIRM_FLAG_APPLY_TO_ALL;
    acc.op.cItems = 3u;
    acc.op.psiItem = &item_a;
    arm_hook(ACT_CLICK_BUTTON, TRUE, IDRETRY, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&acc, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_RETRY && f_all == FALSE);
    CHECK(g_hook_fired && g_cap_has_skip);
    CHECK(wcscmp(g_cap_body, L"Need permission from Alice to change report.docx") == 0);

    /* 2c. Elevated CONFIRM_FLAG_ELEVATED (0x40) -> 0x421a, focus 0x64, initial fAll == TRUE. */
    acc.op.dwFlags = G_CONFIRM_FLAG_ELEVATED | G_CONFIRM_FLAG_APPLY_TO_ALL;
    acc.op.op = G_STGOP_COPY;
    arm_hook(ACT_CLICK_BUTTON, FALSE, G_IDC_ELEVATE, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&acc, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_CONTINUE_ELEVATED && f_all == TRUE);
    CHECK(g_hook_fired && g_cap_focus_id == G_IDC_ELEVATE);
    CHECK(wcscmp(g_cap_body, L"Need admin permission to copy file") == 0);

    /* 2d. Table 2 (STCONFIRM_STREAM_LOSS_STREAM, STGOP_MOVE) with optional pfAll == NULL. */
    G_CONFIRMOP_WITH_SIZE t2 = make_op(0x2Au);
    t2.op.op = G_STGOP_MOVE;
    t2.op.psiItem = &item_a;
    arm_hook(ACT_CLICK_BUTTON, FALSE, IDNO, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&t2, &resp, NULL) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_NO && g_hook_fired);
    CHECK(wcscmp(g_cap_body, L"Move report.docx without extra properties?") == 0);

    /* 2e. Table 3 (STCONFIRM_PROPERTIES_LOSS_STREAM, STGOP_RENAME) + WM_CLOSE -> CONFRESP_CANCEL (4). */
    G_CONFIRMOP_WITH_SIZE t3 = make_op(0x4Fu);
    t3.op.op = G_STGOP_RENAME;
    t3.op.psiItem = &item_a;
    arm_hook(ACT_CLOSE, FALSE, 0, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&t3, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_CANCEL && g_hook_fired);
    CHECK(wcscmp(g_cap_body, L"Rename report.docx losing properties?") == 0);

    /* 2f. Multiple delete (STCONFIRM_RECYCLE_MULTIPLE) with comma formatting & ApplyAll hidden. */
    G_CONFIRMOP_WITH_SIZE dm = make_op(0x31u);
    dm.op.dwFlags = G_CONFIRM_FLAG_APPLY_TO_ALL;
    dm.op.cItems = 2500u;
    arm_hook(ACT_CLICK_BUTTON, FALSE, IDYES, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&dm, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_YES && g_hook_fired && !g_cap_has_apply_all);
    CHECK(wcscmp(g_cap_body, L"Recycle 2,500 items?") == 0);

    /* 2g. Unexpected error: Table 4 hit (0x80070002) and miss (0x80001234 + 0x41E9/0x41EA + pszMsg). */
    G_CONFIRMOP_WITH_SIZE unexp = make_op(0xFFu);
    unexp.op.op = G_STGOP_COPY;
    unexp.op.hrError = (HRESULT)0x80070002L;
    unexp.op.psiItem = &item_a;
    arm_hook(ACT_CLICK_BUTTON, FALSE, IDCANCEL, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&unexp, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_CANCEL && g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Error Copying File") == 0);
    CHECK(wcscmp(g_cap_body, L"Item report.docx could not be found") == 0);

    unexp.op.hrError = (HRESULT)0x80001234L;
    unexp.op.dwFlags = G_CONFIRM_FLAG_CLIP_TEXT;
    unexp.op.pszMsg  = L"disk";
    arm_hook(ACT_CLICK_BUTTON, FALSE, IDCANCEL, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&unexp, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_CANCEL && g_hook_fired);
    CHECK(wcscmp(g_cap_body, L"Unexpected error: Error 0x80001234: Unspecified shell error (disk)") == 0);

    /* 2h. Cloud file delete shows IDC_DO_NOT_SHOW (0x4252) and focuses IDYES. */
    G_CONFIRMOP_WITH_SIZE cloud = make_op(0x83u);
    arm_hook(ACT_CLICK_BUTTON, FALSE, IDYES, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&cloud, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_YES && g_hook_fired && g_cap_has_do_not_show);
    CHECK(g_cap_focus_id == IDYES);
    CHECK(wcscmp(g_cap_body, L"Delete cloud file?") == 0);

    /* 2i. Conflict proxy (STCONFIRM_REPLACE_STREAM) with two guest IShellItem2 objects. */
    conflict_op = make_op(0x10u);
    conflict_op.op.dwFlags = G_CONFIRM_FLAG_APPLY_TO_ALL;
    conflict_op.op.psiItem = &item_a;
    conflict_op.op.psiDest = &item_b;
    arm_hook(ACT_CLICK_BUTTON, TRUE, IDNO, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&conflict_op, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_NO && f_all == TRUE && g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Replace or Skip Files") == 0);
    CHECK(wcscmp(g_cap_body, L"Replace dest.docx with report.docx?") == 0);

    /* 2j. Auto-retry COM callback dismisses dialog via WM_TIMER -> CONFRESP_RETRY (2). */
    GuestAutoRetry ar = { g_ar_vtbl, 50u, 0u };
    G_CONFIRMOP_WITH_SIZE inuse = make_op(0x2Du);
    inuse.op.pAutoRetry = &ar;
    arm_hook(ACT_SEND_TIMER, FALSE, 0, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(&inuse, &resp, &f_all) == G_S_OK);
    g_hook_armed = FALSE;
    CHECK(resp == G_CONFRESP_RETRY && ar.polls >= 1u);

    /* --------------------------------------------------------------------- */
    /* 3. Unaligned (+1 byte) struct/outputs/pszMsg + PE32 flat MUI fallback */
    /* --------------------------------------------------------------------- */
    DeleteFileW(en_mui);
    const ResStr pe32_entries[] = {
        { 0x4112u, L"FlatTitle" },
        { 0x4183u, L"Fallback %3" },
    };
    size_t pe32_len = build_synthetic_mui_pe(
        0, 0x0000u, pe32_entries, sizeof(pe32_entries) / sizeof(pe32_entries[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe32_len > 0);
    CHECK(write_exact_file(flat_mui, pe_buf, (DWORD)pe32_len));

    BYTE raw_msg[24];
    BYTE raw_op[sizeof(G_CONFIRMOP_WITH_SIZE) + 4u];
    BYTE raw_out[16];
    memset(raw_msg, 0xAA, sizeof(raw_msg));
    memset(raw_op,  0x55, sizeof(raw_op));
    memset(raw_out, 0xCC, sizeof(raw_out));
    memcpy(raw_msg + 1, L"Odd", (wcslen(L"Odd") + 1u) * sizeof(WCHAR));

    G_CONFIRMOP_WITH_SIZE unk = make_op(0x1234u);
    unk.op.dwFlags = G_CONFIRM_FLAG_TEXT_NO_CLIP;
    unk.op.pszMsg  = (LPCWSTR)(void *)(raw_msg + 1);
    memcpy(raw_op + 1, &unk, sizeof(unk));

    arm_hook(ACT_CLICK_BUTTON, FALSE, IDRETRY, NULL);
    CHECK(pSTORAGE_SHConfirmOperation(
        raw_op + 1,
        (DWORD *)(void *)(raw_out + 1),
        (BOOL *)(void *)(raw_out + 7)
    ) == G_S_OK);
    g_hook_armed = FALSE;
    DWORD unaligned_resp = 0;
    BOOL  unaligned_all  = TRUE;
    memcpy(&unaligned_resp, raw_out + 1, sizeof(DWORD));
    memcpy(&unaligned_all,  raw_out + 7, sizeof(BOOL));
    CHECK(unaligned_resp == G_CONFRESP_RETRY && unaligned_all == FALSE && g_hook_fired);
    CHECK(raw_msg[0] == 0xAA && raw_op[0] == 0x55 && raw_out[0] == 0xCC);
    CHECK(wcscmp(g_cap_title, L"FlatTitle") == 0);
    CHECK(wcscmp(g_cap_body, L"Fallback Odd") == 0);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    /* Clean up or restore staged MUI fixtures. */
    DeleteFileW(en_mui);
    DeleteFileW(flat_mui);
    if (had_en)   CHECK(MoveFileW(en_bak, en_mui));
    if (had_flat) CHECK(MoveFileW(flat_bak, flat_mui));

    CHECK(FreeLibrary(ws));
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(u32));
    puts("PASS zero_confirm273");
    return 0;
}
