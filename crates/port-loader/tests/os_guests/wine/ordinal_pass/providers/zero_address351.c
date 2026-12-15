// Dynamic Win64 guest test for mapi32.dll & mapistub.dll BMAPIAddress (ord 225)
// and BMAPIGetAddress (ord 226).
//
// Exercises:
//   - Named + ordinal (#225 / #226) resolution on both mapi32.dll and mapistub.dll
//   - Verified 10-arg BMAPIAddress Win64 ABI (including BSTR* pointer indirection
//     for caption/label) and 3-arg BMAPIGetAddress Win64 ABI (msoe.dll 0x375e0 / 0x377c0)
//   - Negative, guard-page, draft-isolation, and headless-refusal cases (no hook):
//       * non-zero ulReserved, nEditFields > 4 (MAPI_E_INVALID_EDITFIELDS),
//         unsupported flags / MAPI_NEW_SESSION / session==0 + MAPI_LOGON_UI
//       * NULL / guard-straddling / overlapping lplInfo & lpnRecipients
//       * guard-straddling BSTR* caption/label, invalid owner HWND
//       * self-asserted draft / SMTP / store-kind EntryID rejected
//       * headless refusal without hook -> MAPI_E_NOT_SUPPORTED + LastError 1459
//   - Real modal Win32 dialog via WH_CALLWNDPROC hook (zero host UI):
//       * live guest session QueryIdentity rows only (zero draft leakage)
//       * BSTR* caption/label verification, owner modal disable, initial
//         SAFEARRAY pre-selection, multi-select + OK, UTF-16 readback via
//         BMAPIGetAddress, tail-slot preservation, and delivery via BMAPISendMail
//       * mapistub.dll #225/#226 round-trip with unaligned (+1) output slots
//         and LBN_DBLCLK acceptance
//       * cancellation via IDCANCEL and WM_CLOSE -> MAPI_USER_ABORT
//       * browse-only (nEditFields == 0) -> 0 recipients, handle 0
//       * one-shot handle cleanup (cRecipients == 0), count mismatch, undersized
//         SAFEARRAY, and stale/forged handle rejection
//       * post-callback revalidation: reentrant call, output PAGE_READONLY,
//         owner DestroyWindow, target session logoff, caller session logoff
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define SUCCESS_SUCCESS                          0u
#define MAPI_USER_ABORT                          1u
#define MAPI_E_FAILURE                           2u
#define MAPI_E_UNKNOWN_RECIPIENT                 14u
#define MAPI_E_INVALID_SESSION                   19u
#define MAPI_E_INVALID_EDITFIELDS                24u
#define MAPI_E_INVALID_RECIPS                    25u
#define MAPI_E_NOT_SUPPORTED                     26u

#define MAPI_ORIG                                0u
#define MAPI_TO                                  1u
#define MAPI_CC                                  2u
#define MAPI_BCC                                 3u

#define MAPI_LOGON_UI                            0x00000001u
#define MAPI_NEW_SESSION                         0x00000002u
#define MAPI_AB_NOMODIFY                         0x00000400u

#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_SHOWWINDOW                          0x0018u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u

#define G_LB_ADDSTRING                           0x0180u
#define G_LB_SETSEL                              0x0185u
#define G_LB_GETSEL                              0x0187u
#define G_LB_GETTEXT                             0x0189u
#define G_LB_GETTEXTLEN                          0x018Au
#define G_LB_GETCOUNT                            0x018Bu
#define G_LB_GETITEMDATA                         0x0199u
#define G_LB_SETITEMDATA                         0x019Au
#define G_LB_SETCARETINDEX                       0x019Eu
#define G_LB_GETCARETINDEX                       0x019Fu
#define G_LBN_DBLCLK                             2u
#define G_LBS_NOTIFY                             0x0001u
#define G_LBS_MULTIPLESEL                        0x0008u
#define G_LBS_EXTENDEDSEL                        0x0800u

#define G_IDC_ADDRESS_LABEL                      0x0401
#define G_IDC_ADDRESS_LIST                       0x0402

typedef ULONG_PTR LHANDLE_64;
typedef WCHAR *BSTR_64;

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

typedef struct {
    ULONG   ulReserved;
    ULONG   _pad0;
    BSTR_64 bstrSubject;
    BSTR_64 bstrNoteText;
    BSTR_64 bstrMessageType;
    BSTR_64 bstrDateReceived;
    BSTR_64 bstrConversationID;
    ULONG   flFlags;
    ULONG   nRecipCount;
    ULONG   nFileCount;
    ULONG   _pad1;
} GuestVbMessage;

typedef struct {
    ULONG   ulReserved;
    ULONG   ulRecipClass;
    BSTR_64 bstrName;
    BSTR_64 bstrAddress;
    ULONG   ulEIDSize;
    ULONG   _pad;
    BSTR_64 bstrEID;
} GuestVbRecip;

typedef struct {
    ULONG  cElements;
    LONG   lLbound;
} GuestSafeArrayBound;

typedef struct {
    WORD                cDims;
    WORD                fFeatures;
    ULONG               cbElements;
    ULONG               cLocks;
    ULONG               _pad;
    LPVOID              pvData;
    GuestSafeArrayBound rgsabound[1];
} GuestSafeArray;

typedef struct {
    ULONG  ulReserved;
    ULONG  ulRecipClass;
    LPSTR  lpszName;
    LPSTR  lpszAddress;
    ULONG  ulEIDSize;
    ULONG  _pad;
    LPVOID lpEntryID;
} GuestMapiRecipDesc;

typedef struct {
    ULONG               ulReserved;
    ULONG               _pad0;
    LPSTR               lpszSubject;
    LPSTR               lpszNoteText;
    LPSTR               lpszMessageType;
    LPSTR               lpszDateReceived;
    LPSTR               lpszConversationID;
    ULONG               flFlags;
    ULONG               _pad1;
    GuestMapiRecipDesc *lpOriginator;
    ULONG               nRecipCount;
    ULONG               _pad2;
    GuestMapiRecipDesc *lpRecips;
    ULONG               nFileCount;
    ULONG               _pad3;
    LPVOID              lpFiles;
} GuestMapiMessage;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");
_Static_assert(sizeof(GuestVbMessage) == 0x40, "VB_Message Win64 size");
_Static_assert(sizeof(GuestVbRecip) == 0x28, "VB_Recip Win64 size");
_Static_assert(sizeof(GuestSafeArray) == 0x20, "SAFEARRAY Win64 size");
_Static_assert(sizeof(GuestMapiRecipDesc) == 0x28, "MapiRecipDesc Win64 size");
_Static_assert(sizeof(GuestMapiMessage) == 0x60, "MapiMessage Win64 size");

typedef ULONG (WINAPI *fn_BMAPIAddress)(
    ULONG_PTR *, LHANDLE_64, ULONG, BSTR_64 *, ULONG, BSTR_64 *, ULONG *, GuestSafeArray **, ULONG, ULONG
);
typedef ULONG (WINAPI *fn_BMAPIGetAddress)(ULONG, ULONG, GuestSafeArray **);
typedef ULONG (WINAPI *fn_BMAPISendMail)(
    LHANDLE_64, ULONG, GuestVbMessage *, GuestSafeArray **, GuestSafeArray **, ULONG, ULONG
);
typedef ULONG (WINAPI *fn_MAPILogon)(ULONG_PTR, LPSTR, LPSTR, ULONG, ULONG, LHANDLE_64 *);
typedef ULONG (WINAPI *fn_MAPILogoff)(LHANDLE_64, ULONG_PTR, ULONG, ULONG);
typedef ULONG (WINAPI *fn_MAPISaveMail)(LHANDLE_64, ULONG_PTR, GuestMapiMessage *, ULONG, ULONG, LPSTR);
typedef ULONG (WINAPI *fn_MAPIFindNext)(LHANDLE_64, ULONG_PTR, LPSTR, LPSTR, ULONG, ULONG, LPSTR);
typedef ULONG (WINAPI *fn_MAPIFreeBuffer)(LPVOID);
typedef HRESULT (WINAPI *fn_ScMAPIXFromSMAPI)(LHANDLE_64, ULONG, const void *, void **);
typedef ULONG (WINAPI *fn_CchOfEncoding)(ULONG);
typedef void  (WINAPI *fn_EncodeID)(const BYTE *, ULONG, LPSTR);
typedef BOOL  (WINAPI *fn_FDecodeID)(LPCSTR, BYTE *, ULONG *);
typedef HRESULT (WINAPI *fn_QueryIdentity)(void *, ULONG *, BYTE **);
typedef ULONG   (WINAPI *fn_ComRelease)(void *);

typedef BSTR_64 (WINAPI *fn_SysAllocString)(LPCWSTR);
typedef BSTR_64 (WINAPI *fn_SysAllocStringByteLen)(LPCSTR, UINT);
typedef void    (WINAPI *fn_SysFreeString)(BSTR_64);
typedef UINT    (WINAPI *fn_SysStringLen)(BSTR_64);
typedef UINT    (WINAPI *fn_SysStringByteLen)(BSTR_64);
typedef HRESULT (WINAPI *fn_SafeArrayAllocDescriptor)(UINT, GuestSafeArray **);
typedef HRESULT (WINAPI *fn_SafeArrayAllocData)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayAccessData)(GuestSafeArray *, LPVOID *);
typedef HRESULT (WINAPI *fn_SafeArrayUnaccessData)(GuestSafeArray *);
typedef HRESULT (WINAPI *fn_SafeArrayDestroy)(GuestSafeArray *);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, HOOKPROC, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef HWND    (WINAPI *fn_GetParent)(HWND);

static fn_BMAPIAddress             g_BMAPIAddress;
static fn_MAPILogoff               g_MAPILogoff;
static fn_MAPIFreeBuffer           g_MAPIFreeBuffer;
static fn_ScMAPIXFromSMAPI         g_ScMAPIXFromSMAPI;
static fn_CchOfEncoding            g_CchOfEncoding;
static fn_EncodeID                 g_EncodeID;
static fn_FDecodeID                g_FDecodeID;

static fn_SysAllocString           g_SysAllocString;
static fn_SysAllocStringByteLen    g_SysAllocStringByteLen;
static fn_SysFreeString            g_SysFreeString;
static fn_SysStringLen             g_SysStringLen;
static fn_SysStringByteLen         g_SysStringByteLen;
static fn_SafeArrayAllocDescriptor g_SafeArrayAllocDescriptor;
static fn_SafeArrayAllocData       g_SafeArrayAllocData;
static fn_SafeArrayAccessData      g_SafeArrayAccessData;
static fn_SafeArrayUnaccessData    g_SafeArrayUnaccessData;
static fn_SafeArrayDestroy         g_SafeArrayDestroy;

static fn_CallNextHookEx           g_CallNextHookEx;
static fn_GetDlgItem               g_GetDlgItem;
static fn_GetWindowTextW           g_GetWindowTextW;
static fn_SendMessageW             g_SendMessageW;
static fn_PostMessageW             g_PostMessageW;
static fn_IsWindowEnabled          g_IsWindowEnabled;
static fn_CreateWindowExW          g_CreateWindowExW;
static fn_DestroyWindow            g_DestroyWindow;
static fn_GetParent                g_GetParent;

static BSTR_64 make_bstr_a(const char *s) {
    return g_SysAllocStringByteLen(s, (UINT)strlen(s));
}

static BSTR_64 make_bstr_w_from_ascii(const char *s) {
    size_t n = strlen(s);
    WCHAR buf[256];
    if (n >= 255u) return NULL;
    for (size_t i = 0; i < n; i++) buf[i] = (WCHAR)(unsigned char)s[i];
    buf[n] = 0;
    return g_SysAllocString(buf);
}

static int bstr_w_eq(BSTR_64 b, const WCHAR *expected) {
    if (!b || !expected) return 0;
    UINT len = g_SysStringLen(b);
    size_t elen = wcslen(expected);
    return len == (UINT)elen && memcmp(b, expected, elen * sizeof(WCHAR)) == 0;
}

static GuestSafeArray *make_record_sa(ULONG elem_size, ULONG count) {
    GuestSafeArray *psa = NULL;
    if (g_SafeArrayAllocDescriptor(1u, &psa) != S_OK || !psa) return NULL;
    psa->cbElements = elem_size;
    psa->rgsabound[0].cElements = count;
    psa->rgsabound[0].lLbound = 0;
    if (g_SafeArrayAllocData(psa) != S_OK) {
        g_SafeArrayDestroy(psa);
        return NULL;
    }
    return psa;
}

static void free_vb_recip(GuestVbRecip *r) {
    if (r->bstrName)    g_SysFreeString(r->bstrName);
    if (r->bstrAddress) g_SysFreeString(r->bstrAddress);
    if (r->bstrEID)     g_SysFreeString(r->bstrEID);
    memset(r, 0, sizeof(*r));
}

static void free_recip_sa(GuestSafeArray *psa, ULONG count) {
    LPVOID raw = NULL;
    if (g_SafeArrayAccessData(psa, &raw) == S_OK && raw) {
        GuestVbRecip *elems = (GuestVbRecip *)raw;
        for (ULONG i = 0; i < count; i++) free_vb_recip(&elems[i]);
        g_SafeArrayUnaccessData(psa);
    }
    g_SafeArrayDestroy(psa);
}

static int query_session_eid(LHANDLE_64 sess, BYTE out_eid[28]) {
    void *mapix = NULL;
    if (g_ScMAPIXFromSMAPI(sess, 0u, NULL, &mapix) != S_OK || !mapix) return 0;
    void **vtbl = *(void ***)mapix;
    ULONG cb = 0;
    BYTE *lp = NULL;
    HRESULT hr = ((fn_QueryIdentity)vtbl[16])(mapix, &cb, &lp);
    ((fn_ComRelease)vtbl[2])(mapix);
    if (hr != S_OK || cb != 28u || !lp) return 0;
    memcpy(out_eid, lp, 28u);
    g_MAPIFreeBuffer(lp);
    return 1;
}

static int encode_eid_bstr_w(const BYTE *raw, ULONG len, ULONG *out_sz, BSTR_64 *out_bstr) {
    ULONG cap = g_CchOfEncoding(len);
    if (cap == 0 || cap >= 256u) return 0;
    char ascii[256];
    memset(ascii, 0, sizeof(ascii));
    g_EncodeID(raw, len, ascii);
    BSTR_64 b = make_bstr_w_from_ascii(ascii);
    if (!b) return 0;
    *out_sz = g_SysStringByteLen(b) + 2u;
    *out_bstr = b;
    return 1;
}

static int decode_bstr_w_eid(BSTR_64 b, BYTE out_eid[28]) {
    if (!b) return 0;
    UINT wlen = g_SysStringLen(b);
    if (wlen == 0 || wlen >= 255u) return 0;
    char ascii[256];
    for (UINT i = 0; i < wlen; i++) {
        if (b[i] > 0x7Fu) return 0;
        ascii[i] = (char)b[i];
    }
    ascii[wlen] = '\0';
    BYTE buf[64];
    ULONG decoded = 0;
    if (!g_FDecodeID(ascii, buf, &decoded) || decoded != 28u) return 0;
    memcpy(out_eid, buf, 28u);
    return 1;
}

enum {
    ACT_SELECT_OK            = 0,
    ACT_DBLCLK_SID           = 1,
    ACT_OK_BROWSE            = 2,
    ACT_CANCEL               = 3,
    ACT_CLOSE                = 4,
    ACT_REENTRANT            = 5,
    ACT_LOGOFF_SESS          = 6,
    ACT_DESTROY_OWNER        = 7,
    ACT_PROTECT_OUT_RO       = 8,
    ACT_CANCEL_OK_ON_HIDE    = 9,
    ACT_CANCEL_IN_COLLECT_OK = 10,
    ACT_CANCEL_IN_COLLECT_DB = 11,
    ACT_CANCEL_IN_INIT       = 12,
    ACT_REPLACE_LIST_INIT    = 13,
    ACT_REPLACE_LIST_BROWSE  = 14,
    ACT_HEAP_FREE_OUT        = 15,
    ACT_HEAP_DESTROY_OUT     = 16,
    ACT_VFREE_REUSE_OUT      = 17,
    ACT_HEAP_REUSE_OUT       = 18
};

static volatile BOOL g_hook_armed        = FALSE;
static volatile BOOL g_hook_fired        = FALSE;
static volatile BOOL g_hook_nested_fired = FALSE;
static int           g_hook_action       = ACT_SELECT_OK;
static LHANDLE_64    g_hook_select[4];
static int           g_hook_select_cnt   = 0;
static HWND          g_hook_owner_check  = NULL;
static LHANDLE_64    g_hook_target_sess  = 0;
static void         *g_hook_protect_page = NULL;
static HANDLE        g_hook_heap         = NULL;
static void         *g_hook_heap_block   = NULL;

static WCHAR         g_cap_title[256];
static WCHAR         g_cap_label[256];
static int           g_cap_count         = 0;
static LHANDLE_64    g_cap_sids[16];
static BOOL          g_cap_init_sel[16];
static WCHAR         g_cap_items[16][128];
static BOOL          g_cap_owner_disabled = FALSE;
static ULONG         g_cap_reentrant_rc  = 0xFFFFFFFFu;

static void arm_hook(int action, HWND owner_check, LHANDLE_64 target_sess, void *protect_page) {
    g_hook_fired         = FALSE;
    g_hook_nested_fired  = FALSE;
    g_hook_action        = action;
    g_hook_select_cnt    = 0;
    g_hook_owner_check   = owner_check;
    g_hook_target_sess   = target_sess;
    g_hook_protect_page  = protect_page;
    g_hook_heap          = NULL;
    g_hook_heap_block    = NULL;
    g_cap_title[0]       = 0;
    g_cap_label[0]       = 0;
    g_cap_count          = 0;
    g_cap_owner_disabled = FALSE;
    g_cap_reentrant_rc   = 0xFFFFFFFFu;
    memset(g_cap_sids, 0, sizeof(g_cap_sids));
    memset(g_cap_init_sel, 0, sizeof(g_cap_init_sel));
    memset(g_cap_items, 0, sizeof(g_cap_items));
    g_hook_armed         = TRUE;
}

static void replace_guest_listbox(HWND hdlg, const LHANDLE_64 *sids, int count, BOOL multi) {
    HWND old_list = g_GetDlgItem(hdlg, G_IDC_ADDRESS_LIST);
    if (old_list != NULL) {
        g_DestroyWindow(old_list);
    }
    DWORD style = WS_CHILD | WS_VISIBLE | G_LBS_NOTIFY;
    if (multi) style |= G_LBS_MULTIPLESEL | G_LBS_EXTENDEDSEL;
    HWND nl = g_CreateWindowExW(
        0u, L"ListBox", L"", style, 10, 30, 260, 116,
        hdlg, (HMENU)(uintptr_t)G_IDC_ADDRESS_LIST, NULL, NULL);
    if (nl != NULL) {
        for (int i = 0; i < count; i++) {
            LRESULT added = g_SendMessageW(nl, G_LB_ADDSTRING, 0u, (LPARAM)L"Fake");
            if (added == (LRESULT)i) {
                g_SendMessageW(nl, G_LB_SETITEMDATA, (WPARAM)added, (LPARAM)sids[i]);
            }
        }
    }
}

static LRESULT CALLBACK guest_address_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_hook_armed) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;

        if (!g_hook_nested_fired) {
            if (g_hook_action == ACT_CANCEL_OK_ON_HIDE && g_hook_fired
                && cwp->message == G_WM_SHOWWINDOW && cwp->wParam == 0u) {
                HWND hdlg = cwp->hwnd;
                HWND hok = g_GetDlgItem(hdlg, IDOK);
                HWND hlist = g_GetDlgItem(hdlg, G_IDC_ADDRESS_LIST);
                g_hook_nested_fired = TRUE;
                if (hok != NULL) g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDOK, (LPARAM)hok);
                if (hlist != NULL) {
                    WPARAM wp = ((WPARAM)G_LBN_DBLCLK << 16) | (WPARAM)G_IDC_ADDRESS_LIST;
                    g_SendMessageW(hdlg, G_WM_COMMAND, wp, (LPARAM)hlist);
                }
                return g_CallNextHookEx(NULL, code, wParam, lParam);
            }
            if (g_hook_action == ACT_CANCEL_IN_COLLECT_OK && g_hook_fired
                && cwp->message == G_LB_GETCOUNT) {
                HWND hdlg = g_GetParent(cwp->hwnd);
                if (hdlg != NULL) {
                    HWND hcancel = g_GetDlgItem(hdlg, IDCANCEL);
                    g_hook_nested_fired = TRUE;
                    g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDCANCEL, (LPARAM)hcancel);
                }
                return g_CallNextHookEx(NULL, code, wParam, lParam);
            }
            if (g_hook_action == ACT_CANCEL_IN_COLLECT_DB && g_hook_fired
                && cwp->message == G_LB_GETCARETINDEX) {
                HWND hdlg = g_GetParent(cwp->hwnd);
                if (hdlg != NULL) {
                    g_hook_nested_fired = TRUE;
                    g_SendMessageW(hdlg, G_WM_CLOSE, 0u, 0);
                }
                return g_CallNextHookEx(NULL, code, wParam, lParam);
            }
            if (g_hook_action == ACT_CANCEL_IN_INIT && cwp->message == G_LB_ADDSTRING) {
                HWND hdlg = g_GetParent(cwp->hwnd);
                if (hdlg != NULL) {
                    HWND hcancel = g_GetDlgItem(hdlg, IDCANCEL);
                    HWND hok = g_GetDlgItem(hdlg, IDOK);
                    g_hook_fired = TRUE;
                    g_hook_nested_fired = TRUE;
                    g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDCANCEL, (LPARAM)hcancel);
                    if (hok != NULL) g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDOK, (LPARAM)hok);
                }
                return g_CallNextHookEx(NULL, code, wParam, lParam);
            }
            if (g_hook_action == ACT_REPLACE_LIST_INIT && cwp->message == G_LB_ADDSTRING) {
                HWND hdlg = g_GetParent(cwp->hwnd);
                if (hdlg != NULL) {
                    g_hook_fired = TRUE;
                    g_hook_nested_fired = TRUE;
                    replace_guest_listbox(hdlg, NULL, 0, TRUE);
                }
                return g_CallNextHookEx(NULL, code, wParam, lParam);
            }
        }

        if (!g_hook_fired && cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            HWND hlist = g_GetDlgItem(hdlg, G_IDC_ADDRESS_LIST);
            if (hlist != NULL) {
                g_hook_fired = TRUE;
                g_GetWindowTextW(hdlg, g_cap_title, 255);
                HWND hlbl = g_GetDlgItem(hdlg, G_IDC_ADDRESS_LABEL);
                if (hlbl != NULL) {
                    g_GetWindowTextW(hlbl, g_cap_label, 255);
                }
                g_cap_count = (int)g_SendMessageW(hlist, G_LB_GETCOUNT, 0, 0);
                for (int i = 0; i < g_cap_count && i < 16; i++) {
                    g_cap_sids[i] = (LHANDLE_64)g_SendMessageW(hlist, G_LB_GETITEMDATA, (WPARAM)i, 0);
                    g_cap_init_sel[i] = (g_SendMessageW(hlist, G_LB_GETSEL, (WPARAM)i, 0) > 0);
                    LRESULT tlen = g_SendMessageW(hlist, G_LB_GETTEXTLEN, (WPARAM)i, 0);
                    if (tlen > 0 && tlen < 127) {
                        g_SendMessageW(hlist, G_LB_GETTEXT, (WPARAM)i, (LPARAM)g_cap_items[i]);
                    }
                }
                if (g_hook_owner_check != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_hook_owner_check);
                }
                HWND hok = g_GetDlgItem(hdlg, IDOK);
                HWND hcancel = g_GetDlgItem(hdlg, IDCANCEL);

                if (g_hook_action == ACT_SELECT_OK) {
                    g_SendMessageW(hlist, G_LB_SETSEL, 0u, (LPARAM)-1);
                    for (int i = 0; i < g_cap_count && i < 16; i++) {
                        for (int j = 0; j < g_hook_select_cnt; j++) {
                            if (g_cap_sids[i] == g_hook_select[j]) {
                                g_SendMessageW(hlist, G_LB_SETSEL, 1u, (LPARAM)i);
                            }
                        }
                    }
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_DBLCLK_SID) {
                    g_SendMessageW(hlist, G_LB_SETSEL, 0u, (LPARAM)-1);
                    int target_idx = -1;
                    for (int i = 0; i < g_cap_count && i < 16; i++) {
                        if (g_cap_sids[i] == g_hook_target_sess) {
                            target_idx = i;
                            break;
                        }
                    }
                    if (target_idx >= 0) {
                        g_SendMessageW(hlist, G_LB_SETCARETINDEX, (WPARAM)target_idx, 0);
                        WPARAM wp = ((WPARAM)G_LBN_DBLCLK << 16) | (WPARAM)G_IDC_ADDRESS_LIST;
                        g_PostMessageW(hdlg, G_WM_COMMAND, wp, (LPARAM)hlist);
                    } else if (hcancel != NULL) {
                        g_PostMessageW(hcancel, G_BM_CLICK, 0, 0);
                    }
                } else if (g_hook_action == ACT_OK_BROWSE || g_hook_action == ACT_CANCEL_IN_COLLECT_OK) {
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_CANCEL_IN_COLLECT_DB) {
                    g_SendMessageW(hlist, G_LB_SETCARETINDEX, 0u, 0);
                    WPARAM wp = ((WPARAM)G_LBN_DBLCLK << 16) | (WPARAM)G_IDC_ADDRESS_LIST;
                    g_PostMessageW(hdlg, G_WM_COMMAND, wp, (LPARAM)hlist);
                } else if (g_hook_action == ACT_CANCEL || g_hook_action == ACT_CANCEL_OK_ON_HIDE) {
                    if (hcancel != NULL) g_PostMessageW(hcancel, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (g_hook_action == ACT_REENTRANT) {
                    ULONG_PTR dummy_h = 0;
                    ULONG dummy_n = 0;
                    BSTR_64 empty_bstr = NULL;
                    g_cap_reentrant_rc = g_BMAPIAddress(
                        &dummy_h, g_hook_target_sess, 0u, &empty_bstr, 1u, &empty_bstr, &dummy_n, NULL, 0u, 0u);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_LOGOFF_SESS) {
                    g_MAPILogoff(g_hook_target_sess, 0u, 0u, 0u);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_DESTROY_OWNER) {
                    if (g_hook_owner_check != NULL) g_DestroyWindow(g_hook_owner_check);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_PROTECT_OUT_RO) {
                    DWORD old_prot = 0;
                    if (g_hook_protect_page != NULL) {
                        VirtualProtect(g_hook_protect_page, PAGE_STRIDE, PAGE_READONLY, &old_prot);
                    }
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_REPLACE_LIST_BROWSE) {
                    replace_guest_listbox(hdlg, g_cap_sids, g_cap_count < 16 ? g_cap_count : 16, FALSE);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_HEAP_FREE_OUT) {
                    if (g_hook_heap != NULL && g_hook_heap_block != NULL) {
                        HeapFree(g_hook_heap, 0u, g_hook_heap_block);
                    }
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_HEAP_REUSE_OUT) {
                    if (HeapFree(g_hook_heap, 0, g_hook_heap_block)) {
                        g_hook_heap_block = HeapAlloc(g_hook_heap, HEAP_ZERO_MEMORY, 8192);
                    } else {
                        g_hook_heap_block = NULL;
                    }
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_HEAP_DESTROY_OUT) {
                    if (g_hook_heap != NULL) {
                        HeapDestroy(g_hook_heap);
                    }
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_VFREE_REUSE_OUT) {
                    if (g_hook_protect_page != NULL) {
                        VirtualFree(g_hook_protect_page, 0u, MEM_RELEASE);
                        g_hook_protect_page = VirtualAlloc(
                            g_hook_protect_page, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
                    }
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

int main(void) {
    HMODULE k32  = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32  = LoadLibraryW(L"user32.dll");
    HMODULE ole  = LoadLibraryA("oleaut32.dll");
    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(k32 && u32 && ole && mapi && stub);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(ole)
          && is_port_builtin(mapi) && is_port_builtin(stub));

    /* Resolve BMAPIAddress (#225) and BMAPIGetAddress (#226) on mapi32 and mapistub. */
    GET(mapi, fn_BMAPIAddress, BMAPIAddress);
    GET(mapi, fn_BMAPIGetAddress, BMAPIGetAddress);
    CHECK((void *)pBMAPIAddress == (void *)GetProcAddress(mapi, MAKEINTRESOURCEA(225)));
    CHECK((void *)pBMAPIGetAddress == (void *)GetProcAddress(mapi, MAKEINTRESOURCEA(226)));

    fn_BMAPIAddress pAddrStub = (fn_BMAPIAddress)(void *)GetProcAddress(stub, "BMAPIAddress");
    fn_BMAPIGetAddress pGetStub = (fn_BMAPIGetAddress)(void *)GetProcAddress(stub, "BMAPIGetAddress");
    CHECK(pAddrStub != NULL && pGetStub != NULL);
    CHECK((void *)pAddrStub == (void *)GetProcAddress(stub, MAKEINTRESOURCEA(225)));
    CHECK((void *)pGetStub == (void *)GetProcAddress(stub, MAKEINTRESOURCEA(226)));

    GET(mapi, fn_BMAPISendMail, BMAPISendMail);
    GET(mapi, fn_MAPILogon, MAPILogon);
    GET(mapi, fn_MAPILogoff, MAPILogoff);
    GET(mapi, fn_MAPISaveMail, MAPISaveMail);
    GET(mapi, fn_MAPIFindNext, MAPIFindNext);
    GET(mapi, fn_MAPIFreeBuffer, MAPIFreeBuffer);
    GET(mapi, fn_ScMAPIXFromSMAPI, ScMAPIXFromSMAPI);
    fn_CchOfEncoding pCchOfEncoding = (fn_CchOfEncoding)(void *)GetProcAddress(mapi, "CchOfEncoding@4");
    fn_EncodeID      pEncodeID      = (fn_EncodeID)(void *)GetProcAddress(mapi, "EncodeID@12");
    fn_FDecodeID     pFDecodeID     = (fn_FDecodeID)(void *)GetProcAddress(mapi, "FDecodeID@12");
    CHECK(pCchOfEncoding && pEncodeID && pFDecodeID);

    GET(ole, fn_SysAllocString, SysAllocString);
    GET(ole, fn_SysAllocStringByteLen, SysAllocStringByteLen);
    GET(ole, fn_SysFreeString, SysFreeString);
    GET(ole, fn_SysStringLen, SysStringLen);
    GET(ole, fn_SysStringByteLen, SysStringByteLen);
    GET(ole, fn_SafeArrayAllocDescriptor, SafeArrayAllocDescriptor);
    GET(ole, fn_SafeArrayAllocData, SafeArrayAllocData);
    GET(ole, fn_SafeArrayAccessData, SafeArrayAccessData);
    GET(ole, fn_SafeArrayUnaccessData, SafeArrayUnaccessData);
    GET(ole, fn_SafeArrayDestroy, SafeArrayDestroy);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_GetParent, GetParent);

    g_BMAPIAddress             = pBMAPIAddress;
    g_MAPILogoff               = pMAPILogoff;
    g_MAPIFreeBuffer           = pMAPIFreeBuffer;
    g_ScMAPIXFromSMAPI         = pScMAPIXFromSMAPI;
    g_CchOfEncoding            = pCchOfEncoding;
    g_EncodeID                 = pEncodeID;
    g_FDecodeID                = pFDecodeID;
    g_SysAllocString           = pSysAllocString;
    g_SysAllocStringByteLen    = pSysAllocStringByteLen;
    g_SysFreeString            = pSysFreeString;
    g_SysStringLen             = pSysStringLen;
    g_SysStringByteLen         = pSysStringByteLen;
    g_SafeArrayAllocDescriptor = pSafeArrayAllocDescriptor;
    g_SafeArrayAllocData       = pSafeArrayAllocData;
    g_SafeArrayAccessData      = pSafeArrayAccessData;
    g_SafeArrayUnaccessData    = pSafeArrayUnaccessData;
    g_SafeArrayDestroy         = pSafeArrayDestroy;
    g_CallNextHookEx           = pCallNextHookEx;
    g_GetDlgItem               = pGetDlgItem;
    g_GetWindowTextW           = pGetWindowTextW;
    g_SendMessageW             = pSendMessageW;
    g_PostMessageW             = pPostMessageW;
    g_IsWindowEnabled          = pIsWindowEnabled;
    g_CreateWindowExW          = pCreateWindowExW;
    g_DestroyWindow            = pDestroyWindow;
    g_GetParent                = pGetParent;

    /* Create three live guest sessions and retrieve their authoritative QueryIdentity EIDs. */
    LHANDLE_64 sess_a = 0, sess_b = 0, sess_c = 0;
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &sess_a) == SUCCESS_SUCCESS && sess_a != 0);
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &sess_b) == SUCCESS_SUCCESS && sess_b != 0);
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &sess_c) == SUCCESS_SUCCESS && sess_c != 0);

    BYTE eid_b[28], eid_c[28];
    CHECK(query_session_eid(sess_b, eid_b));
    CHECK(query_session_eid(sess_c, eid_c));

    /* Save a spoofed draft in sess_a; it must never appear in the picker or satisfy EID binding. */
    GuestMapiRecipDesc draft_recip;
    memset(&draft_recip, 0, sizeof(draft_recip));
    draft_recip.ulRecipClass = MAPI_TO;
    draft_recip.lpszName     = (LPSTR)"Spoofed Draft Contact";
    draft_recip.lpszAddress  = (LPSTR)"SMTP:spoof@example.invalid";
    GuestMapiMessage draft_msg;
    memset(&draft_msg, 0, sizeof(draft_msg));
    draft_msg.lpszSubject = (LPSTR)"Draft";
    draft_msg.lpszNoteText = (LPSTR)"Body";
    draft_msg.nRecipCount = 1u;
    draft_msg.lpRecips = &draft_recip;
    char draft_id[64];
    memset(draft_id, 0, sizeof(draft_id));
    CHECK(pMAPISaveMail(sess_a, 0, &draft_msg, 0, 0, draft_id) == SUCCESS_SUCCESS);

    /* --------------------------------------------------------------------- */
    /* 1. Negative, guard-page, draft-isolation, and headless-refusal cases  */
    /* --------------------------------------------------------------------- */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    ULONG_PTR info = (ULONG_PTR)0x11223344u;
    ULONG count = 0u;
    BSTR_64 empty = NULL;
    BSTR_64 cap_bstr = make_bstr_a("Select Guests");
    BSTR_64 lbl_bstr = make_bstr_a("Pick Live:");
    CHECK(cap_bstr != NULL && lbl_bstr != NULL);

    /* Headless refusal without active guest hook -> MAPI_E_NOT_SUPPORTED + LastError 1459. */
    SetLastError(0u);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &cap_bstr, 1u, &lbl_bstr, &count, NULL, 0u, 0u)
          == MAPI_E_NOT_SUPPORTED);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(info == (ULONG_PTR)0x11223344u && count == 0u);

    /* Scalar, flag, session, owner, overlap, and guard-page checks. */
    CHECK(pBMAPIAddress(&info, sess_a, 0u, NULL, 1u, &empty, &count, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &empty, 1u, NULL, &count, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &empty, 1u, &empty, &count, NULL, 0u, 1u) == MAPI_E_FAILURE);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, NULL, 5u, NULL, &count, NULL, 0u, 0u) == MAPI_E_INVALID_EDITFIELDS);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &empty, 1u, &empty, &count, NULL, MAPI_NEW_SESSION, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &empty, 1u, &empty, &count, NULL, 0x8000u, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(pBMAPIAddress(&info, 0u, 0u, &empty, 1u, &empty, &count, NULL, MAPI_LOGON_UI, 0u) == MAPI_E_NOT_SUPPORTED);
    CHECK(pBMAPIAddress(&info, 0u, 0u, &empty, 1u, &empty, &count, NULL, 0u, 0u) == MAPI_E_INVALID_SESSION);
    CHECK(pBMAPIAddress(NULL, sess_a, 0u, &empty, 1u, &empty, &count, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &empty, 1u, &empty, NULL, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &empty, 1u, &empty, (ULONG *)&info, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(pBMAPIAddress((ULONG_PTR *)(void *)(guard - 4), sess_a, 0u, &empty, 1u, &empty, &count, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, (BSTR_64 *)(void *)(guard - 4), 1u, &empty, &count, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &empty, 1u, (BSTR_64 *)(void *)(guard - 4), &count, NULL, 0u, 0u) == MAPI_E_FAILURE);

    SetLastError(0u);
    CHECK(pBMAPIAddress(&info, sess_a, 0x12345u, &empty, 1u, &empty, &count, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    /* Reject self-asserted SMTP/draft recipient and non-identity (kind=1 store) EID. */
    GuestSafeArray *bad_sa = make_record_sa((ULONG)sizeof(GuestVbRecip), 1u);
    CHECK(bad_sa != NULL);
    LPVOID raw = NULL;
    CHECK(pSafeArrayAccessData(bad_sa, &raw) == S_OK && raw != NULL);
    GuestVbRecip *bad_r = (GuestVbRecip *)raw;
    memset(bad_r, 0, sizeof(*bad_r));
    bad_r->ulRecipClass = MAPI_TO;
    bad_r->bstrName     = make_bstr_w_from_ascii("Spoofed Draft Contact");
    bad_r->bstrAddress  = make_bstr_w_from_ascii("SMTP:spoof@example.invalid");
    CHECK(pSafeArrayUnaccessData(bad_sa) == S_OK);
    ULONG one = 1u;
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &empty, 1u, &empty, &one, &bad_sa, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);

    BYTE fake_store_eid[28];
    memcpy(fake_store_eid, eid_b, 28u);
    fake_store_eid[20] = 1u; /* kind = 1 (store), not 4 (identity) */
    CHECK(pSafeArrayAccessData(bad_sa, &raw) == S_OK);
    bad_r = (GuestVbRecip *)raw;
    CHECK(encode_eid_bstr_w(fake_store_eid, 28u, &bad_r->ulEIDSize, &bad_r->bstrEID));
    CHECK(pSafeArrayUnaccessData(bad_sa) == S_OK);
    CHECK(pBMAPIAddress(&info, sess_a, 0u, &empty, 1u, &empty, &one, &bad_sa, 0u, 0u) == MAPI_E_UNKNOWN_RECIPIENT);
    free_recip_sa(bad_sa, 1u);

    /* Stale/forged handle rejection on BMAPIGetAddress. */
    CHECK(pBMAPIGetAddress(0u, 0u, NULL) == SUCCESS_SUCCESS);
    CHECK(pBMAPIGetAddress(0u, 1u, NULL) == MAPI_E_INVALID_RECIPS);
    CHECK(pBMAPIGetAddress(0x7FFF1234u, 0u, NULL) == SUCCESS_SUCCESS);
    CHECK(pBMAPIGetAddress(0x7FFF1234u, 1u, NULL) == MAPI_E_INVALID_RECIPS);

    /* --------------------------------------------------------------------- */
    /* 2. Real modal dialog via WH_CALLWNDPROC guest hook                    */
    /* --------------------------------------------------------------------- */
    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, guest_address_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    HWND owner = pCreateWindowExW(
        0u, L"Static", L"Address351Owner", WS_POPUP, 0, 0, 120, 40, NULL, NULL, NULL, NULL);
    CHECK(owner != NULL);

    /* Pre-select sess_b (MAPI_CC = 2) via input SAFEARRAY; pick sess_b + sess_c in modal dialog. */
    GuestSafeArray *in_sa = make_record_sa((ULONG)sizeof(GuestVbRecip), 1u);
    CHECK(in_sa != NULL);
    CHECK(pSafeArrayAccessData(in_sa, &raw) == S_OK);
    GuestVbRecip *in_r = (GuestVbRecip *)raw;
    memset(in_r, 0, sizeof(*in_r));
    in_r->ulRecipClass = MAPI_CC;
    in_r->bstrName     = make_bstr_w_from_ascii("Ignored Self-Asserted Label");
    in_r->bstrAddress  = make_bstr_w_from_ascii("SMTP:ignored@example.invalid");
    CHECK(encode_eid_bstr_w(eid_b, 28u, &in_r->ulEIDSize, &in_r->bstrEID));
    CHECK(pSafeArrayUnaccessData(in_sa) == S_OK);

    arm_hook(ACT_SELECT_OK, owner, 0u, NULL);
    g_hook_select[0]  = sess_b;
    g_hook_select[1]  = sess_c;
    g_hook_select_cnt = 2;

    ULONG io_count = 1u;
    ULONG_PTR out_handle = 0u;
    CHECK(pBMAPIAddress(
              &out_handle, sess_a, (ULONG)(uintptr_t)owner, &cap_bstr, 1u, &lbl_bstr,
              &io_count, &in_sa, 0u, 0u)
          == SUCCESS_SUCCESS);
    CHECK(g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Select Guests") == 0);
    CHECK(wcscmp(g_cap_label, L"Pick Live:") == 0);
    CHECK(g_cap_owner_disabled);
    CHECK(pIsWindowEnabled(owner));
    CHECK(g_cap_count >= 3);
    {
        int saw_a = 0, saw_b = 0, saw_c = 0, saw_b_pre = 0;
        for (int i = 0; i < g_cap_count && i < 16; i++) {
            CHECK(wcsstr(g_cap_items[i], L"Spoofed") == NULL);
            if (g_cap_sids[i] == sess_a) saw_a = 1;
            if (g_cap_sids[i] == sess_b) { saw_b = 1; saw_b_pre = g_cap_init_sel[i]; }
            if (g_cap_sids[i] == sess_c) saw_c = 1;
        }
        CHECK(saw_a && saw_b && saw_c && saw_b_pre);
    }
    CHECK(io_count == 2u && out_handle != 0u && out_handle <= 0xFFFFFFFFu);
    free_recip_sa(in_sa, 1u);

    /* Unpack into 3-slot SAFEARRAY (old BSTR in slot 0 freed, tail slot 2 preserved). */
    GuestSafeArray *out_sa = make_record_sa((ULONG)sizeof(GuestVbRecip), 3u);
    CHECK(out_sa != NULL);
    CHECK(pSafeArrayAccessData(out_sa, &raw) == S_OK);
    GuestVbRecip *out_elems = (GuestVbRecip *)raw;
    memset(out_elems, 0, sizeof(GuestVbRecip) * 3u);
    out_elems[0].bstrName = make_bstr_w_from_ascii("OldToFree");
    out_elems[2].bstrName = make_bstr_w_from_ascii("TailPreserved");
    CHECK(pSafeArrayUnaccessData(out_sa) == S_OK);

    CHECK(pBMAPIGetAddress((ULONG)out_handle, io_count, &out_sa) == SUCCESS_SUCCESS);
    /* Stale handle second readback must fail cleanly. */
    CHECK(pBMAPIGetAddress((ULONG)out_handle, io_count, &out_sa) == MAPI_E_INVALID_RECIPS);

    CHECK(pSafeArrayAccessData(out_sa, &raw) == S_OK);
    out_elems = (GuestVbRecip *)raw;
    WCHAR exp_name_b[64], exp_addr_b[64], exp_name_c[64], exp_addr_c[64];
    swprintf(exp_name_b, 64, L"Session %llu", (unsigned long long)sess_b);
    swprintf(exp_addr_b, 64, L"LOCAL:SESSION-%llu", (unsigned long long)sess_b);
    swprintf(exp_name_c, 64, L"Session %llu", (unsigned long long)sess_c);
    swprintf(exp_addr_c, 64, L"LOCAL:SESSION-%llu", (unsigned long long)sess_c);
    CHECK(out_elems[0].ulRecipClass == MAPI_CC);
    CHECK(bstr_w_eq(out_elems[0].bstrName, exp_name_b));
    CHECK(bstr_w_eq(out_elems[0].bstrAddress, exp_addr_b));
    BYTE dec_b[28], dec_c[28];
    CHECK(decode_bstr_w_eid(out_elems[0].bstrEID, dec_b) && memcmp(dec_b, eid_b, 28u) == 0);
    CHECK(out_elems[1].ulRecipClass == MAPI_TO);
    CHECK(bstr_w_eq(out_elems[1].bstrName, exp_name_c));
    CHECK(bstr_w_eq(out_elems[1].bstrAddress, exp_addr_c));
    CHECK(decode_bstr_w_eid(out_elems[1].bstrEID, dec_c) && memcmp(dec_c, eid_c, 28u) == 0);
    CHECK(bstr_w_eq(out_elems[2].bstrName, L"TailPreserved"));
    CHECK(pSafeArrayUnaccessData(out_sa) == S_OK);

    /* Feed unpacked SAFEARRAY directly into BMAPISendMail and verify delivery to sess_b & sess_c. */
    GuestVbMessage send_msg;
    memset(&send_msg, 0, sizeof(send_msg));
    send_msg.bstrSubject  = make_bstr_a("Picked Mail");
    send_msg.bstrNoteText = make_bstr_a("From BMAPIAddress");
    send_msg.nRecipCount  = 2u;
    GuestSafeArray *no_files = NULL;
    CHECK(pBMAPISendMail(sess_a, 0u, &send_msg, &out_sa, &no_files, 0u, 0u) == SUCCESS_SUCCESS);
    char found_b[64], found_c[64];
    memset(found_b, 0, sizeof(found_b));
    memset(found_c, 0, sizeof(found_c));
    CHECK(pMAPIFindNext(sess_b, 0u, NULL, NULL, 0u, 0u, found_b) == SUCCESS_SUCCESS && found_b[0] != '\0');
    CHECK(pMAPIFindNext(sess_c, 0u, NULL, NULL, 0u, 0u, found_c) == SUCCESS_SUCCESS && found_c[0] != '\0');
    pSysFreeString(send_msg.bstrSubject);
    pSysFreeString(send_msg.bstrNoteText);
    free_recip_sa(out_sa, 3u);

    /* mapistub.dll #225/#226 round-trip with unaligned (+1) output slots and LBN_DBLCLK. */
    BYTE unaligned_buf[32];
    memset(unaligned_buf, 0, sizeof(unaligned_buf));
    ULONG_PTR *ua_handle = (ULONG_PTR *)(void *)(unaligned_buf + 1);
    ULONG     *ua_count  = (ULONG *)(void *)(unaligned_buf + 17);
    arm_hook(ACT_DBLCLK_SID, NULL, sess_c, NULL);
    CHECK(pAddrStub(ua_handle, sess_a, 0u, &empty, 3u, &empty, ua_count, NULL, MAPI_AB_NOMODIFY, 0u)
          == SUCCESS_SUCCESS);
    ULONG_PTR stub_h = 0u;
    ULONG stub_n = 0u;
    memcpy(&stub_h, ua_handle, sizeof(stub_h));
    memcpy(&stub_n, ua_count, sizeof(stub_n));
    CHECK(stub_n == 1u && stub_h != 0u);
    GuestSafeArray *stub_sa = make_record_sa((ULONG)sizeof(GuestVbRecip), 1u);
    CHECK(pGetStub((ULONG)stub_h, stub_n, &stub_sa) == SUCCESS_SUCCESS);
    CHECK(pSafeArrayAccessData(stub_sa, &raw) == S_OK);
    CHECK(bstr_w_eq(((GuestVbRecip *)raw)->bstrName, exp_name_c));
    CHECK(pSafeArrayUnaccessData(stub_sa) == S_OK);
    free_recip_sa(stub_sa, 1u);

    /* Cancellation (IDCANCEL and WM_CLOSE) -> MAPI_USER_ABORT without mutating outputs. */
    for (int k = 0; k < 2; k++) {
        arm_hook(k == 0 ? ACT_CANCEL : ACT_CLOSE, NULL, 0u, NULL);
        ULONG_PTR keep_h = (ULONG_PTR)0xBEEFCAFEu;
        ULONG keep_n = 0u;
        CHECK(pBMAPIAddress(&keep_h, sess_a, 0u, &empty, 1u, &empty, &keep_n, NULL, 0u, 0u) == MAPI_USER_ABORT);
        CHECK(keep_h == (ULONG_PTR)0xBEEFCAFEu && keep_n == 0u);
    }

    /* Browse-only (nEditFields == 0) -> 0 recipients, handle 0. */
    arm_hook(ACT_OK_BROWSE, NULL, 0u, NULL);
    io_count = 0u;
    out_handle = (ULONG_PTR)0x5555u;
    CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 0u, &empty, &io_count, NULL, 0u, 0u) == SUCCESS_SUCCESS);
    CHECK(io_count == 0u && out_handle == 0u);
    CHECK(pBMAPIGetAddress(0u, 0u, NULL) == SUCCESS_SUCCESS);

    /* One-shot cleanup with cRecipients == 0 frees handle and makes it stale. */
    arm_hook(ACT_SELECT_OK, NULL, 0u, NULL);
    g_hook_select[0] = sess_b;
    g_hook_select_cnt = 1;
    io_count = 0u;
    out_handle = 0u;
    CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 1u, &empty, &io_count, NULL, 0u, 0u) == SUCCESS_SUCCESS);
    CHECK(io_count == 1u && out_handle != 0u);
    CHECK(pBMAPIGetAddress((ULONG)out_handle, 0u, NULL) == SUCCESS_SUCCESS);
    CHECK(pBMAPIGetAddress((ULONG)out_handle, 1u, NULL) == MAPI_E_INVALID_RECIPS);

    /* Count mismatch consumes & frees handle; subsequent right-count call fails as stale. */
    arm_hook(ACT_SELECT_OK, NULL, 0u, NULL);
    g_hook_select[0] = sess_b;
    g_hook_select_cnt = 1;
    io_count = 0u;
    out_handle = 0u;
    CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 1u, &empty, &io_count, NULL, 0u, 0u) == SUCCESS_SUCCESS);
    GuestSafeArray *two_sa = make_record_sa((ULONG)sizeof(GuestVbRecip), 2u);
    CHECK(pBMAPIGetAddress((ULONG)out_handle, 2u, &two_sa) == MAPI_E_INVALID_RECIPS);
    CHECK(pBMAPIGetAddress((ULONG)out_handle, 1u, &two_sa) == MAPI_E_INVALID_RECIPS);
    free_recip_sa(two_sa, 2u);

    /* Undersized SAFEARRAY consumes & frees handle without mutating caller array. */
    arm_hook(ACT_SELECT_OK, NULL, 0u, NULL);
    g_hook_select[0] = sess_b;
    g_hook_select[1] = sess_c;
    g_hook_select_cnt = 2;
    io_count = 0u;
    out_handle = 0u;
    CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 2u, &empty, &io_count, NULL, 0u, 0u) == SUCCESS_SUCCESS);
    CHECK(io_count == 2u);
    GuestSafeArray *one_sa = make_record_sa((ULONG)sizeof(GuestVbRecip), 1u);
    CHECK(pBMAPIGetAddress((ULONG)out_handle, 2u, &one_sa) == MAPI_E_INVALID_RECIPS);
    CHECK(pBMAPIGetAddress((ULONG)out_handle, 2u, &one_sa) == MAPI_E_INVALID_RECIPS);
    free_recip_sa(one_sa, 1u);

    /* Reentrancy inside hook returns MAPI_E_FAILURE cleanly without deadlock. */
    arm_hook(ACT_REENTRANT, NULL, sess_a, NULL);
    io_count = 0u;
    out_handle = 0u;
    CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 0u, &empty, &io_count, NULL, 0u, 0u) == SUCCESS_SUCCESS);
    CHECK(g_cap_reentrant_rc == MAPI_E_FAILURE);

    /* Post-callback revalidation: caller output page made PAGE_READONLY during dialog. */
    ULONG_PTR *ro_h = (ULONG_PTR *)(void *)pages;
    ULONG     *ro_n = (ULONG *)(void *)(pages + 16);
    *ro_h = 0u;
    *ro_n = 0u;
    arm_hook(ACT_PROTECT_OUT_RO, NULL, 0u, pages);
    CHECK(pBMAPIAddress(ro_h, sess_a, 0u, &empty, 1u, &empty, ro_n, NULL, 0u, 0u) == MAPI_E_FAILURE);
    CHECK(VirtualProtect(pages, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

    /* Post-callback revalidation: owner destroyed inside hook -> MAPI_E_FAILURE. */
    arm_hook(ACT_DESTROY_OWNER, owner, 0u, NULL);
    io_count = 0u;
    out_handle = 0u;
    SetLastError(0u);
    CHECK(pBMAPIAddress(&out_handle, sess_a, (ULONG)(uintptr_t)owner, &empty, 1u, &empty, &io_count, NULL, 0u, 0u)
          == MAPI_E_FAILURE);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    /* Post-callback revalidation: selected target session logged off inside hook. */
    LHANDLE_64 sess_drop = 0u;
    CHECK(pMAPILogon(0, NULL, NULL, 0, 0, &sess_drop) == SUCCESS_SUCCESS && sess_drop != 0u);
    BYTE eid_drop[28];
    CHECK(query_session_eid(sess_drop, eid_drop));
    GuestSafeArray *drop_sa = make_record_sa((ULONG)sizeof(GuestVbRecip), 1u);
    CHECK(pSafeArrayAccessData(drop_sa, &raw) == S_OK);
    memset(raw, 0, sizeof(GuestVbRecip));
    ((GuestVbRecip *)raw)->ulRecipClass = MAPI_TO;
    CHECK(encode_eid_bstr_w(eid_drop, 28u, &((GuestVbRecip *)raw)->ulEIDSize, &((GuestVbRecip *)raw)->bstrEID));
    CHECK(pSafeArrayUnaccessData(drop_sa) == S_OK);
    arm_hook(ACT_LOGOFF_SESS, NULL, sess_drop, NULL);
    io_count = 1u;
    out_handle = 0u;
    CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 1u, &empty, &io_count, &drop_sa, 0u, 0u)
          == MAPI_E_UNKNOWN_RECIPIENT);
    free_recip_sa(drop_sa, 1u);

    /* Adversarial monotonic dialog phase: SW_HIDE, collect_selected, LBN_DBLCLK, init cancel. */
    {
        int cancel_acts[4] = {
            ACT_CANCEL_OK_ON_HIDE,
            ACT_CANCEL_IN_COLLECT_OK,
            ACT_CANCEL_IN_COLLECT_DB,
            ACT_CANCEL_IN_INIT
        };
        for (int k = 0; k < 4; k++) {
            arm_hook(cancel_acts[k], NULL, 0u, NULL);
            ULONG_PTR keep_h = (ULONG_PTR)0xCAFEBABEu;
            ULONG keep_n = 0u;
            CHECK(pBMAPIAddress(&keep_h, sess_a, 0u, &empty, 1u, &empty, &keep_n, NULL, 0u, 0u)
                  == MAPI_USER_ABORT);
            CHECK(g_hook_nested_fired);
            CHECK(keep_h == (ULONG_PTR)0xCAFEBABEu && keep_n == 0u);
        }
    }

    /* Live listbox identity checked during population and edit_fields==0 browse confirmation. */
    arm_hook(ACT_REPLACE_LIST_INIT, NULL, 0u, NULL);
    io_count = 0u;
    out_handle = (ULONG_PTR)0x9001u;
    CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 1u, &empty, &io_count, NULL, 0u, 0u)
          == MAPI_E_FAILURE);
    CHECK(g_hook_nested_fired && out_handle == (ULONG_PTR)0x9001u);

    arm_hook(ACT_REPLACE_LIST_BROWSE, NULL, 0u, NULL);
    io_count = 0u;
    out_handle = (ULONG_PTR)0x9002u;
    CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 0u, &empty, &io_count, NULL, 0u, 0u)
          == MAPI_E_FAILURE);
    CHECK(out_handle == (ULONG_PTR)0x9002u);

    /* Output heap identity revalidation: process-heap HeapFree (block + interior +8), private HeapDestroy, VirtualFree reuse. */
    {
        HANDLE ph = GetProcessHeap();
        BYTE *hb = (BYTE *)HeapAlloc(ph, HEAP_ZERO_MEMORY, 32u);
        CHECK(hb != NULL);
        arm_hook(ACT_HEAP_FREE_OUT, NULL, 0u, NULL);
        g_hook_heap = ph;
        g_hook_heap_block = hb;
        CHECK(pBMAPIAddress((ULONG_PTR *)(void *)hb, sess_a, 0u, &empty, 1u, &empty,
                            (ULONG *)(void *)(hb + 8), NULL, 0u, 0u)
              == MAPI_E_FAILURE);

        HANDLE priv_h = HeapCreate(0u, 0u, 0u);
        CHECK(priv_h != NULL);
        BYTE *reused = HeapAlloc(priv_h, HEAP_ZERO_MEMORY, 8192);
        CHECK(reused);
        arm_hook(ACT_HEAP_REUSE_OUT, NULL, 0u, NULL);
        g_hook_heap = priv_h;
        g_hook_heap_block = reused;
        CHECK(pBMAPIAddress((ULONG_PTR *)(void *)(reused + 5001), sess_a, 0u, &empty, 1u,
                            &empty, (ULONG *)(void *)(reused + 6001), NULL, 0u, 0u)
              == MAPI_E_FAILURE);
        CHECK(g_hook_heap_block == reused);
        for (int i = 5001; i < 6005; ++i) CHECK(!reused[i]);
        BYTE *pb = (BYTE *)HeapAlloc(priv_h, HEAP_ZERO_MEMORY, 32u);
        CHECK(pb != NULL);
        arm_hook(ACT_HEAP_DESTROY_OUT, NULL, 0u, NULL);
        g_hook_heap = priv_h;
        CHECK(pBMAPIAddress((ULONG_PTR *)(void *)pb, sess_a, 0u, &empty, 1u, &empty,
                            (ULONG *)(void *)(pb + 8), NULL, 0u, 0u)
              == MAPI_E_FAILURE);

        BYTE *va_reuse = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(va_reuse != NULL);
        arm_hook(ACT_VFREE_REUSE_OUT, NULL, 0u, va_reuse);
        CHECK(pBMAPIAddress((ULONG_PTR *)(void *)va_reuse, sess_a, 0u, &empty, 1u, &empty,
                            (ULONG *)(void *)(va_reuse + 16), NULL, 0u, 0u)
              == MAPI_E_FAILURE);
        if (g_hook_protect_page != NULL) {
            CHECK(VirtualFree(g_hook_protect_page, 0u, MEM_RELEASE));
        }
    }

    /* Retail msoe.dll 0x47997..0x479e0: edit_fields==0 promotes when initial recipients present. */
    {
        GuestSafeArray *p0_sa = make_record_sa((ULONG)sizeof(GuestVbRecip), 1u);
        CHECK(p0_sa != NULL);
        CHECK(pSafeArrayAccessData(p0_sa, &raw) == S_OK);
        memset(raw, 0, sizeof(GuestVbRecip));
        ((GuestVbRecip *)raw)->ulRecipClass = MAPI_TO;
        CHECK(encode_eid_bstr_w(eid_b, 28u, &((GuestVbRecip *)raw)->ulEIDSize, &((GuestVbRecip *)raw)->bstrEID));
        CHECK(pSafeArrayUnaccessData(p0_sa) == S_OK);

        arm_hook(ACT_SELECT_OK, NULL, 0u, NULL);
        g_hook_select[0] = sess_b;
        g_hook_select_cnt = 1;
        io_count = 1u;
        out_handle = 0u;
        CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 0u, &lbl_bstr, &io_count, &p0_sa, 0u, 0u)
              == SUCCESS_SUCCESS);
        CHECK(wcscmp(g_cap_label, L"Pick Live:") == 0);
        CHECK(io_count == 1u && out_handle != 0u);
        GuestSafeArray *p0_out = make_record_sa((ULONG)sizeof(GuestVbRecip), 1u);
        CHECK(pBMAPIGetAddress((ULONG)out_handle, io_count, &p0_out) == SUCCESS_SUCCESS);
        CHECK(pSafeArrayAccessData(p0_out, &raw) == S_OK);
        CHECK(((GuestVbRecip *)raw)->ulRecipClass == MAPI_TO);
        CHECK(bstr_w_eq(((GuestVbRecip *)raw)->bstrName, exp_name_b));
        CHECK(pSafeArrayUnaccessData(p0_out) == S_OK);
        free_recip_sa(p0_out, 1u);
        free_recip_sa(p0_sa, 1u);
    }

    /* Post-callback revalidation: caller session logged off inside hook. */
    arm_hook(ACT_LOGOFF_SESS, NULL, sess_a, NULL);
    io_count = 0u;
    out_handle = 0u;
    CHECK(pBMAPIAddress(&out_handle, sess_a, 0u, &empty, 1u, &empty, &io_count, NULL, 0u, 0u)
          == MAPI_E_INVALID_SESSION);

    CHECK(pUnhookWindowsHookEx(hhk));
    pSysFreeString(cap_bstr);
    pSysFreeString(lbl_bstr);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(pMAPILogoff(sess_c, 0u, 0u, 0u) == SUCCESS_SUCCESS);
    CHECK(pMAPILogoff(sess_b, 0u, 0u, 0u) == SUCCESS_SUCCESS);
    CHECK(FreeLibrary(stub));
    CHECK(FreeLibrary(mapi));
    CHECK(FreeLibrary(ole));

    puts("PASS zero_address351");
    return 0;
}
