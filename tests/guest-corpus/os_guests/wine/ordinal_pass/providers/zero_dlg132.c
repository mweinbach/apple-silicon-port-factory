// Dynamic Win64 guest checks for verified local modal UI cryptui.dll exports
// replacing Wine 12 stub exceptions (crates/win32-rt/src/misc/cryptui/dlg132.rs):
//   #10 CryptUIDlgViewCRLA
//   #11 CryptUIDlgViewCRLW
//   #12 CryptUIDlgViewCTLA
//   #13 CryptUIDlgViewCTLW
//   #15 CryptUIDlgViewCertificatePropertiesA
//   #16 CryptUIDlgViewCertificatePropertiesW
// Exercises real local Win32 modal property sheets (WH_CALLWNDPROC inspection,
// tab switching, custom PSP_DLGINDIRECT / PSP_USECALLBACK pages with PSN_APPLY
// veto, pfnPropSheetCallback, OID extension pages, cert property editing &
// persistence, verified crypt32 context/store ownership, duplicated lifetime
// protection, odd-aligned buffers, 0x4000-stride guard pages, and honest
// non-interactive headless failure without auto-dismiss).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GUARD_STRIDE                             0x4000u
#define G_E_INVALIDARG                           0x80070057u
#define G_ERROR_INVALID_HANDLE                   6u
#define G_ERROR_CANCELLED                        1223u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_X509_ASN_ENCODING                      0x00000001u
#define G_PKCS_7_ASN_ENCODING                    0x00010000u
#define G_CERT_STORE_PROV_MEMORY                 ((LPCSTR)(uintptr_t)2)
#define G_CERT_FRIENDLY_NAME_PROP_ID             11u
#define G_CERT_DESCRIPTION_PROP_ID               13u

#define G_CRYPTUI_HIDE_REVOCATIONLISTPAGE        0x00000001u
#define G_CRYPTUI_HIDE_TRUSTLISTPAGE             0x00000001u

#define G_PSP_DLGINDIRECT                        0x00000001u
#define G_PSP_USETITLE                           0x00000008u
#define G_PSP_USECALLBACK                        0x00000080u
#define G_PSPCB_RELEASE                          1u
#define G_PSPCB_CREATE                           2u

#define G_WM_SHOWWINDOW                          0x0018u
#define G_WM_CLOSE                               0x0010u
#define G_WM_NOTIFY                              0x004Eu
#define G_WM_INITDIALOG                          0x0110u
#define G_WM_COMMAND                             0x0111u
#define G_LB_GETTEXT                             0x0189u
#define G_LB_GETTEXTLEN                          0x018Au
#define G_LB_GETCOUNT                            0x018Bu

#define G_PSM_SETCURSEL                          (0x0400u + 101u)
#define G_PSM_PRESSBUTTON                        (0x0400u + 113u)
#define G_PSBTN_OK                               3u
#define G_PSBTN_CANCEL                           5u

#define G_PSN_SETACTIVE                          ((UINT)(0u - 200u))
#define G_PSN_APPLY                              ((UINT)(0u - 202u))
#define G_PSN_RESET                              ((UINT)(0u - 203u))
#define G_PSN_QUERYCANCEL                        ((UINT)(0u - 209u))

#define G_DWLP_MSGRESULT                         0
#define G_WH_CALLWNDPROC                         4
#define G_IDC_PAGE_LIST                          0x0064
#define G_IDC_DESCRIPTION                        0x0065
#define G_IDC_FRIENDLY_NAME                      0x0066
#define G_IDC_TAB_BASE                           0x0600

typedef struct {
    DWORD cbData;
    DWORD _pad0;
    BYTE *pbData;
} G_DATA_BLOB;

typedef struct {
    DWORD       dwSize;
    DWORD       _pad0;
    HWND        hwndParent;
    DWORD       dwFlags;
    DWORD       _pad1;
    uintptr_t   szTitle;
    const void *pCRLContext;
    DWORD       cStores;
    DWORD       _pad2;
    void       *rghStores;
    DWORD       cPropSheetPages;
    DWORD       _pad3;
    const void *rgPropSheetPages;
} G_VIEW_CRL_STRUCT;

typedef struct {
    DWORD       dwSize;
    DWORD       _pad0;
    HWND        hwndParent;
    DWORD       dwFlags;
    DWORD       _pad1;
    uintptr_t   szTitle;
    const void *pCTLContext;
    DWORD       cPurposes;
    DWORD       _pad2;
    const void *rgszPurposes;
    DWORD       cStores;
    DWORD       _pad3;
    void       *rghStores;
    DWORD       cPropSheetPages;
    DWORD       _pad4;
    const void *rgPropSheetPages;
} G_VIEW_CTL_STRUCT;

typedef struct {
    DWORD       dwSize;
    DWORD       _pad0;
    HWND        hwndParent;
    DWORD       dwFlags;
    DWORD       _pad1;
    uintptr_t   szTitle;
    const void *pCertContext;
    uintptr_t   pfnPropSheetCallback;
    uintptr_t   pvCallbackData;
    DWORD       cStores;
    DWORD       _pad2;
    void       *rghStores;
    DWORD       cPropSheetPages;
    DWORD       _pad3;
    const void *rgPropSheetPages;
} G_CERT_PROPS_STRUCT;

typedef struct {
    DWORD     dwSize;
    DWORD     dwFlags;
    HINSTANCE hInstance;
    uintptr_t pszTemplate;
    uintptr_t pszIcon;
    uintptr_t pszTitle;
    uintptr_t pfnDlgProc;
    intptr_t  lParam;
    uintptr_t pfnCallback;
    UINT     *pcRefParent;
    uintptr_t pszHeaderTitle;
    uintptr_t pszHeaderSubTitle;
    HANDLE    hActCtx;
    uintptr_t hbmHeader;
} G_PROPSHEETPAGE;

typedef struct {
    HWND      hwndFrom;
    uintptr_t idFrom;
    UINT      code;
    DWORD     _pad0;
} G_NMHDR;

typedef struct {
    G_NMHDR hdr;
    LPARAM  lParam;
} G_PSHNOTIFY;

typedef struct {
    LPCSTR pszOID;
    void  *pvFuncAddr;
} G_OID_FUNC_ENTRY;

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_DATA_BLOB) == 16, "DATA_BLOB size");
_Static_assert(sizeof(G_VIEW_CRL_STRUCT) == 0x48, "CRYPTUI_VIEWCRL_STRUCT size");
_Static_assert(offsetof(G_VIEW_CRL_STRUCT, pCRLContext) == 0x20, "VIEWCRL pCRLContext");
_Static_assert(offsetof(G_VIEW_CRL_STRUCT, cPropSheetPages) == 0x38, "VIEWCRL cPropSheetPages");
_Static_assert(sizeof(G_VIEW_CTL_STRUCT) == 0x58, "CRYPTUI_VIEWCTL_STRUCT size");
_Static_assert(offsetof(G_VIEW_CTL_STRUCT, pCTLContext) == 0x20, "VIEWCTL pCTLContext");
_Static_assert(offsetof(G_VIEW_CTL_STRUCT, cStores) == 0x38, "VIEWCTL cStores");
_Static_assert(offsetof(G_VIEW_CTL_STRUCT, cPropSheetPages) == 0x48, "VIEWCTL cPropSheetPages");
_Static_assert(sizeof(G_CERT_PROPS_STRUCT) == 0x58, "VIEWCERTIFICATEPROPERTIES size");
_Static_assert(offsetof(G_CERT_PROPS_STRUCT, pfnPropSheetCallback) == 0x28, "CERTPROPS cb");
_Static_assert(sizeof(G_PROPSHEETPAGE) == 0x68, "PROPSHEETPAGE size");
_Static_assert(sizeof(G_PSHNOTIFY) == 32, "PSHNOTIFY size");
_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");

/* Target cryptui.dll API signatures */
typedef BOOL (WINAPI *fn_view_crl)(const void *);
typedef BOOL (WINAPI *fn_view_ctl)(const void *);
typedef BOOL (WINAPI *fn_view_cert_props)(const void *, BOOL *);

/* Helper API signatures (crypt32.dll & user32.dll) */
typedef void *(WINAPI *fn_cert_create)(DWORD, const BYTE *, DWORD);
typedef void *(WINAPI *fn_cert_dup)(const void *);
typedef BOOL  (WINAPI *fn_cert_free)(const void *);
typedef BOOL  (WINAPI *fn_cert_get_prop)(const void *, DWORD, void *, DWORD *);
typedef BOOL  (WINAPI *fn_cert_set_prop)(const void *, DWORD, DWORD, const void *);
typedef void *(WINAPI *fn_crl_create)(DWORD, const BYTE *, DWORD);
typedef BOOL  (WINAPI *fn_crl_free)(const void *);
typedef void *(WINAPI *fn_ctl_create)(DWORD, const BYTE *, DWORD);
typedef BOOL  (WINAPI *fn_ctl_free)(const void *);
typedef void *(WINAPI *fn_open_store)(LPCSTR, DWORD, uintptr_t, DWORD, const void *);
typedef BOOL  (WINAPI *fn_close_store)(void *, DWORD);
typedef BOOL  (WINAPI *fn_install_oid)(HMODULE, DWORD, LPCSTR, DWORD, const void *, DWORD);

typedef HHOOK    (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL     (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT  (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND     (WINAPI *fn_GetDlgItem)(HWND, int);
typedef HWND     (WINAPI *fn_GetParent)(HWND);
typedef int      (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef UINT     (WINAPI *fn_GetDlgItemTextW)(HWND, int, LPWSTR, int);
typedef BOOL     (WINAPI *fn_SetDlgItemTextW)(HWND, int, LPCWSTR);
typedef LRESULT  (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LONG_PTR (WINAPI *fn_SetWindowLongPtrW)(HWND, int, LONG_PTR);

static fn_CallNextHookEx    g_CallNextHookEx = NULL;
static fn_GetDlgItem        g_GetDlgItem = NULL;
static fn_GetParent         g_GetParent = NULL;
static fn_GetWindowTextW    g_GetWindowTextW = NULL;
static fn_GetDlgItemTextW   g_GetDlgItemTextW = NULL;
static fn_SetDlgItemTextW   g_SetDlgItemTextW = NULL;
static fn_SendMessageW      g_SendMessageW = NULL;
static fn_PostMessageW      g_PostMessageW = NULL;
static fn_SetWindowLongPtrW g_SetWindowLongPtrW = NULL;
static fn_cert_free         g_CertFree = NULL;

/* Minimal DER builder for valid X.509 cert, CRL, and PKCS#7-wrapped CTL fixtures. */
typedef struct {
    BYTE  buf[2048];
    DWORD len;
} DER_BUF;

static DWORD der_wrap(BYTE tag, const BYTE *val, DWORD vlen, BYTE *out, DWORD cap) {
    DWORD hdr = (vlen < 128u) ? 2u : ((vlen < 256u) ? 3u : 4u);
    if (hdr + vlen > cap) return 0u;
    out[0] = tag;
    if (vlen < 128u) {
        out[1] = (BYTE)vlen;
    } else if (vlen < 256u) {
        out[1] = 0x81;
        out[2] = (BYTE)vlen;
    } else {
        out[1] = 0x82;
        out[2] = (BYTE)(vlen >> 8);
        out[3] = (BYTE)(vlen & 0xFFu);
    }
    if (vlen > 0u) memcpy(out + hdr, val, vlen);
    return hdr + vlen;
}

static DWORD der_append(DER_BUF *d, const BYTE *src, DWORD len) {
    if (d->len + len > sizeof(d->buf)) return 0u;
    if (len > 0u) memcpy(d->buf + d->len, src, len);
    d->len += len;
    return len;
}

static const BYTE G_TEST_TBS_CERT[] = {
    0x30, 0x81, 0xcf, 0x02, 0x01, 0x01, 0x30, 0x02, 0x06, 0x00, 0x30, 0x15, 0x31, 0x13, 0x30,
    0x11, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x0a, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61,
    0x6e, 0x67, 0x00, 0x30, 0x22, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x31,
    0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31,
    0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x15, 0x31, 0x13, 0x30, 0x11,
    0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x0a, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61, 0x6e,
    0x67, 0x00, 0x30, 0x5c, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01,
    0x01, 0x01, 0x05, 0x00, 0x03, 0x4b, 0x00, 0x30, 0x48, 0x02, 0x41, 0x00, 0xe2, 0x54, 0x3a,
    0xa7, 0x83, 0xb1, 0x27, 0x14, 0x3e, 0x59, 0xbb, 0xb4, 0x53, 0xe6, 0x1f, 0xe7, 0x5d, 0xf1,
    0x21, 0x68, 0xad, 0x85, 0x53, 0xdb, 0x6b, 0x1e, 0xeb, 0x65, 0x97, 0x03, 0x86, 0x60, 0xde,
    0xf3, 0x6c, 0x38, 0x75, 0xe0, 0x4c, 0x61, 0xbb, 0xbc, 0x62, 0x17, 0xa9, 0xcd, 0x79, 0x3f,
    0x21, 0x4e, 0x96, 0xcb, 0x0e, 0xdc, 0x61, 0x94, 0x30, 0x18, 0x10, 0x6b, 0xd0, 0x1c, 0x10,
    0x79, 0x02, 0x03, 0x01, 0x00, 0x01, 0xa3, 0x16, 0x30, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55,
    0x1d, 0x13, 0x01, 0x01, 0xff, 0x04, 0x08, 0x30, 0x06, 0x01, 0x01, 0xff, 0x02, 0x01, 0x01
};

static DWORD build_test_x509(BYTE *out, DWORD cap) {
    static const BYTE sig_alg[] = {
        0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x05, 0x00
    };
    static const BYTE sig_val[] = { 0x03, 0x05, 0x00, 0x01, 0x02, 0x03, 0x04 };
    DER_BUF body;
    body.len = 0;
    der_append(&body, G_TEST_TBS_CERT, (DWORD)sizeof(G_TEST_TBS_CERT));
    der_append(&body, sig_alg, (DWORD)sizeof(sig_alg));
    der_append(&body, sig_val, (DWORD)sizeof(sig_val));
    return der_wrap(0x30, body.buf, body.len, out, cap);
}

static DWORD build_test_crl(BYTE *out, DWORD cap) {
    static const BYTE oid_cn[] = { 0x06, 0x03, 0x55, 0x04, 0x03 };
    static const BYTE cn_val[] = "Test CRL Issuer";
    static const BYTE alg_seq[] = {
        0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b, 0x05, 0x00
    };
    static const BYTE ver_v2[] = { 0x02, 0x01, 0x01 };
    static const BYTE t1[] = { 0x17, 0x0d, '2','6','0','1','0','1','0','0','0','0','0','0','Z' };
    static const BYTE t2[] = { 0x17, 0x0d, '2','7','0','1','0','1','0','0','0','0','0','0','Z' };
    static const BYTE rev1_inner[] = {
        0x02, 0x02, 0x11, 0x22,
        0x17, 0x0d, '2','6','0','1','0','2','0','3','0','4','0','5','Z'
    };
    static const BYTE rev2_inner[] = {
        0x02, 0x02, 0x33, 0x44,
        0x17, 0x0d, '2','6','0','2','0','3','0','4','0','5','0','6','Z'
    };
    static const BYTE sig_bits[] = { 0x03, 0x03, 0x00, 0xAA, 0xBB };

    BYTE cn_str[64], atv[96], rdn[128], issuer[160];
    DWORD cn_str_len = der_wrap(0x13, cn_val, (DWORD)(sizeof(cn_val) - 1u), cn_str, sizeof(cn_str));
    DER_BUF atv_b;
    atv_b.len = 0;
    der_append(&atv_b, oid_cn, (DWORD)sizeof(oid_cn));
    der_append(&atv_b, cn_str, cn_str_len);
    DWORD atv_len = der_wrap(0x30, atv_b.buf, atv_b.len, atv, sizeof(atv));
    DWORD rdn_len = der_wrap(0x31, atv, atv_len, rdn, sizeof(rdn));
    DWORD issuer_len = der_wrap(0x30, rdn, rdn_len, issuer, sizeof(issuer));

    BYTE r1[64], r2[64], rev_seq[160];
    DWORD r1_len = der_wrap(0x30, rev1_inner, (DWORD)sizeof(rev1_inner), r1, sizeof(r1));
    DWORD r2_len = der_wrap(0x30, rev2_inner, (DWORD)sizeof(rev2_inner), r2, sizeof(r2));
    DER_BUF rev_b;
    rev_b.len = 0;
    der_append(&rev_b, r1, r1_len);
    der_append(&rev_b, r2, r2_len);
    DWORD rev_len = der_wrap(0x30, rev_b.buf, rev_b.len, rev_seq, sizeof(rev_seq));

    DER_BUF tbs_b;
    tbs_b.len = 0;
    der_append(&tbs_b, ver_v2, (DWORD)sizeof(ver_v2));
    der_append(&tbs_b, alg_seq, (DWORD)sizeof(alg_seq));
    der_append(&tbs_b, issuer, issuer_len);
    der_append(&tbs_b, t1, (DWORD)sizeof(t1));
    der_append(&tbs_b, t2, (DWORD)sizeof(t2));
    der_append(&tbs_b, rev_seq, rev_len);
    BYTE tbs[512];
    DWORD tbs_len = der_wrap(0x30, tbs_b.buf, tbs_b.len, tbs, sizeof(tbs));

    DER_BUF full;
    full.len = 0;
    der_append(&full, tbs, tbs_len);
    der_append(&full, alg_seq, (DWORD)sizeof(alg_seq));
    der_append(&full, sig_bits, (DWORD)sizeof(sig_bits));
    return der_wrap(0x30, full.buf, full.len, out, cap);
}

static DWORD build_test_ctl(BOOL catalog, BYTE *out, DWORD cap) {
    static const BYTE oid_cat[] = {
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0c, 0x01, 0x01
    };
    static const BYTE oid_code[] = {
        0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03
    };
    static const BYTE list_id[] = { 0x04, 0x04, 'C', 'T', 'L', '1' };
    static const BYTE seq_num[] = { 0x02, 0x01, 0x07 };
    static const BYTE t1[] = { 0x17, 0x0d, '2','6','0','1','0','1','0','0','0','0','0','0','Z' };
    static const BYTE t2[] = { 0x17, 0x0d, '2','7','0','1','0','1','0','0','0','0','0','0','Z' };
    static const BYTE subj_alg[] = { 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00 };
    static const BYTE entry_inner[] = { 0x04, 0x04, 0xde, 0xad, 0xbe, 0xef, 0x31, 0x00 };
    static const BYTE oid_ctl[] = {
        0x06, 0x09, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0a, 0x01
    };
    static const BYTE oid_signed_data[] = {
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02
    };
    static const BYTE ver1[] = { 0x02, 0x01, 0x01 };
    static const BYTE empty_set[] = { 0x31, 0x00 };

    BYTE usage[32], entry[32], entries[64], ctl_seq[256], eci_a0[300], eci[340], sd[400], sd_a0[440];
    DWORD usage_len = catalog
        ? der_wrap(0x30, oid_cat, (DWORD)sizeof(oid_cat), usage, sizeof(usage))
        : der_wrap(0x30, oid_code, (DWORD)sizeof(oid_code), usage, sizeof(usage));
    DWORD entry_len = der_wrap(0x30, entry_inner, (DWORD)sizeof(entry_inner), entry, sizeof(entry));
    DWORD entries_len = der_wrap(0x30, entry, entry_len, entries, sizeof(entries));

    DER_BUF ctl_b;
    ctl_b.len = 0;
    der_append(&ctl_b, usage, usage_len);
    der_append(&ctl_b, list_id, (DWORD)sizeof(list_id));
    der_append(&ctl_b, seq_num, (DWORD)sizeof(seq_num));
    der_append(&ctl_b, t1, (DWORD)sizeof(t1));
    der_append(&ctl_b, t2, (DWORD)sizeof(t2));
    der_append(&ctl_b, subj_alg, (DWORD)sizeof(subj_alg));
    der_append(&ctl_b, entries, entries_len);
    DWORD ctl_len = der_wrap(0x30, ctl_b.buf, ctl_b.len, ctl_seq, sizeof(ctl_seq));
    DWORD eci_a0_len = der_wrap(0xA0, ctl_seq, ctl_len, eci_a0, sizeof(eci_a0));

    DER_BUF eci_b;
    eci_b.len = 0;
    der_append(&eci_b, oid_ctl, (DWORD)sizeof(oid_ctl));
    der_append(&eci_b, eci_a0, eci_a0_len);
    DWORD eci_len = der_wrap(0x30, eci_b.buf, eci_b.len, eci, sizeof(eci));

    DER_BUF sd_b;
    sd_b.len = 0;
    der_append(&sd_b, ver1, (DWORD)sizeof(ver1));
    der_append(&sd_b, empty_set, (DWORD)sizeof(empty_set));
    der_append(&sd_b, eci, eci_len);
    der_append(&sd_b, empty_set, (DWORD)sizeof(empty_set));
    DWORD sd_len = der_wrap(0x30, sd_b.buf, sd_b.len, sd, sizeof(sd));
    DWORD sd_a0_len = der_wrap(0xA0, sd, sd_len, sd_a0, sizeof(sd_a0));

    DER_BUF ci;
    ci.len = 0;
    der_append(&ci, oid_signed_data, (DWORD)sizeof(oid_signed_data));
    der_append(&ci, sd_a0, sd_a0_len);
    return der_wrap(0x30, ci.buf, ci.len, out, cap);
}

/* WH_CALLWNDPROC driver state for exercising real modal dialogs without auto-dismiss. */
static volatile BOOL g_hook_armed = FALSE;
static volatile BOOL g_hook_fired = FALSE;
static int           g_hook_dismiss_mode = 0; /* 0=IDOK, 1=IDCANCEL, 2=WM_CLOSE, 3=PSM_OK */
static int           g_hook_switch_tab = -1;
static LPCWSTR       g_hook_new_friendly = NULL;
static LPCWSTR       g_hook_new_desc = NULL;
static WCHAR         g_cap_title[128];
static WCHAR         g_cap_friendly[128];
static WCHAR         g_cap_tab0_concat[512];
static WCHAR         g_cap_tab1_concat[512];
static BOOL          g_cap_has_tab1 = FALSE;

static void collect_listbox_text(HWND hdlg, WCHAR *dst, size_t dst_cap) {
    dst[0] = 0;
    HWND lb = g_GetDlgItem(hdlg, G_IDC_PAGE_LIST);
    if (!lb) return;
    LRESULT count = g_SendMessageW(lb, G_LB_GETCOUNT, 0, 0);
    size_t pos = 0;
    for (LRESULT i = 0; i < count && i < 32; ++i) {
        LRESULT len = g_SendMessageW(lb, G_LB_GETTEXTLEN, (WPARAM)i, 0);
        if (len <= 0 || len >= 200) continue;
        WCHAR item[208];
        memset(item, 0, sizeof(item));
        LRESULT n = g_SendMessageW(lb, G_LB_GETTEXT, (WPARAM)i, (LPARAM)item);
        if (n <= 0) continue;
        if (pos + (size_t)n + 2u >= dst_cap) break;
        memcpy(dst + pos, item, (size_t)n * sizeof(WCHAR));
        pos += (size_t)n;
        dst[pos++] = L'\n';
        dst[pos] = 0;
    }
}

static LRESULT CALLBACK guest_callwndproc_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_hook_armed && !g_hook_fired) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            if (g_GetDlgItem(hdlg, G_IDC_PAGE_LIST) != NULL) {
                g_hook_fired = TRUE;
                memset(g_cap_title, 0, sizeof(g_cap_title));
                memset(g_cap_friendly, 0, sizeof(g_cap_friendly));
                g_GetWindowTextW(hdlg, g_cap_title, 127);
                g_GetDlgItemTextW(hdlg, G_IDC_FRIENDLY_NAME, g_cap_friendly, 127);
                g_cap_has_tab1 = (g_GetDlgItem(hdlg, G_IDC_TAB_BASE + 1) != NULL);
                collect_listbox_text(hdlg, g_cap_tab0_concat, 512);

                if (g_hook_new_friendly != NULL) {
                    g_SetDlgItemTextW(hdlg, G_IDC_FRIENDLY_NAME, g_hook_new_friendly);
                }
                if (g_hook_new_desc != NULL) {
                    g_SetDlgItemTextW(hdlg, G_IDC_DESCRIPTION, g_hook_new_desc);
                }

                g_cap_tab1_concat[0] = 0;
                if (g_hook_switch_tab >= 0) {
                    g_SendMessageW(hdlg, G_PSM_SETCURSEL, (WPARAM)g_hook_switch_tab, 0);
                    collect_listbox_text(hdlg, g_cap_tab1_concat, 512);
                }

                if (g_hook_dismiss_mode == 0) {
                    g_PostMessageW(hdlg, G_WM_COMMAND, IDOK, 0);
                } else if (g_hook_dismiss_mode == 1) {
                    g_PostMessageW(hdlg, G_WM_COMMAND, IDCANCEL, 0);
                } else if (g_hook_dismiss_mode == 2) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else {
                    g_PostMessageW(hdlg, G_PSM_PRESSBUTTON, G_PSBTN_OK, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

/* Real in-memory DLGTEMPLATE for PSP_DLGINDIRECT custom property-sheet pages. */
static const WORD G_CHILD_DLGTEMPLATE[] = {
    /* WS_CHILD | DS_CONTROL (0x40000400) */
    0x0400u, 0x4000u,
    0x0000u, 0x0000u, /* exStyle */
    0x0000u,          /* cdit = 0 */
    0u, 0u, 220u, 120u,
    0u, 0u,           /* menu, class */
    'C','u','s','t','o','m', 0u
};

static volatile DWORD g_psp_events = 0u;
static volatile BOOL  g_psp_veto_apply_once = FALSE;
static volatile BOOL  g_psp_cancel_mode = FALSE;
static volatile BOOL  g_psp_veto_cancel_once = FALSE;
static intptr_t       g_psp_seen_lparam = 0;
static int            g_psp_select_idx = -1;

static UINT WINAPI guest_psp_callback(HWND hwnd, UINT uMsg, G_PROPSHEETPAGE *ppsp) {
    (void)hwnd;
    if (ppsp != NULL) g_psp_seen_lparam = ppsp->lParam;
    if (uMsg == G_PSPCB_CREATE) g_psp_events |= 1u;
    if (uMsg == G_PSPCB_RELEASE) g_psp_events |= 2u;
    return 1u;
}

static INT_PTR WINAPI guest_psp_dlgproc(HWND hwnd, UINT uMsg, WPARAM wParam, LPARAM lParam) {
    (void)wParam;
    if (uMsg == G_WM_INITDIALOG) {
        g_psp_events |= 4u;
        HWND parent = g_GetParent(hwnd);
        if (parent != NULL) {
            if (g_psp_select_idx >= 0) {
                g_PostMessageW(parent, G_PSM_SETCURSEL, (WPARAM)g_psp_select_idx, 0);
            }
            if (g_psp_cancel_mode) {
                g_PostMessageW(parent, G_PSM_PRESSBUTTON, G_PSBTN_CANCEL, 0);
            } else {
                g_PostMessageW(parent, G_WM_COMMAND, IDOK, 0);
            }
        }
        return 1;
    }
    if (uMsg == G_WM_NOTIFY && lParam != 0) {
        const G_PSHNOTIFY *n = (const G_PSHNOTIFY *)(uintptr_t)lParam;
        if (n->hdr.code == G_PSN_SETACTIVE) {
            g_psp_events |= 8u;
            return 1;
        }
        if (n->hdr.code == G_PSN_APPLY) {
            g_psp_events |= 16u;
            if (g_psp_veto_apply_once) {
                g_psp_veto_apply_once = FALSE;
                g_SetWindowLongPtrW(hwnd, G_DWLP_MSGRESULT, 1); /* PSNRET_INVALID */
                HWND parent = g_GetParent(hwnd);
                if (parent != NULL) {
                    g_PostMessageW(parent, G_WM_COMMAND, IDOK, 0);
                }
                return 1;
            }
            g_SetWindowLongPtrW(hwnd, G_DWLP_MSGRESULT, 0);
            return 1;
        }
        if (n->hdr.code == G_PSN_QUERYCANCEL) {
            g_psp_events |= 32u;
            if (g_psp_veto_cancel_once) {
                g_psp_veto_cancel_once = FALSE;
                g_SetWindowLongPtrW(hwnd, G_DWLP_MSGRESULT, 1); /* veto cancel once */
                HWND parent = g_GetParent(hwnd);
                if (parent != NULL) {
                    g_PostMessageW(parent, G_PSM_PRESSBUTTON, G_PSBTN_CANCEL, 0);
                }
                return 1;
            }
            g_SetWindowLongPtrW(hwnd, G_DWLP_MSGRESULT, 0);
            return 1;
        }
        if (n->hdr.code == G_PSN_RESET) {
            g_psp_events |= 64u;
            return 1;
        }
    }
    return 0;
}

static volatile DWORD g_sheet_cb_events = 0u;
static uintptr_t      g_sheet_cb_data = 0u;
static void          *g_free_inside_cb_cert = NULL;

static UINT WINAPI guest_sheet_callback(HWND hwnd, UINT uMsg, uintptr_t pvData) {
    g_sheet_cb_data = pvData;
    if (uMsg == G_PSPCB_CREATE) {
        g_sheet_cb_events |= 1u;
        /* Drop the caller's own cert ref while the dialog is open; runtime duplicate must keep it alive. */
        if (g_free_inside_cb_cert != NULL) {
            void *c = g_free_inside_cb_cert;
            g_free_inside_cb_cert = NULL;
            g_CertFree(c);
        }
        if (hwnd != NULL) {
            g_SetDlgItemTextW(hwnd, G_IDC_FRIENDLY_NAME, L"Post-Free Safe");
            g_PostMessageW(hwnd, G_WM_COMMAND, IDOK, 0);
        }
    } else if (uMsg == G_PSPCB_RELEASE) {
        g_sheet_cb_events |= 2u;
    }
    return 1u;
}

static volatile BOOL g_oid_active = FALSE;
static volatile DWORD g_oid_ext_calls = 0u;

static INT_PTR WINAPI guest_oid_page_dlgproc(HWND hwnd, UINT uMsg, WPARAM wParam, LPARAM lParam) {
    (void)hwnd;
    (void)wParam;
    (void)lParam;
    if (uMsg == G_WM_INITDIALOG) {
        g_oid_ext_calls++;
        return 1;
    }
    return 0;
}

static BOOL WINAPI guest_oid_provider(const void *pCert, G_PROPSHEETPAGE *rgPages, DWORD *pcPages) {
    if (!g_oid_active || !pCert || !rgPages || !pcPages || *pcPages < 1u) return FALSE;
    memset(rgPages, 0, sizeof(*rgPages));
    rgPages->dwSize = (DWORD)sizeof(*rgPages);
    rgPages->dwFlags = G_PSP_DLGINDIRECT | G_PSP_USETITLE;
    rgPages->pszTemplate = (uintptr_t)G_CHILD_DLGTEMPLATE;
    rgPages->pszTitle = (uintptr_t)L"OID Ext";
    rgPages->pfnDlgProc = (uintptr_t)(void *)guest_oid_page_dlgproc;
    *pcPages = 1u;
    return TRUE;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE crypt32 = LoadLibraryW(L"crypt32.dll");
    HMODULE cryptui = LoadLibraryW(L"cryptui.dll");
    CHECK(k32 != NULL && user32 != NULL && crypt32 != NULL && cryptui != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(user32) && is_port_builtin(crypt32) && is_port_builtin(cryptui));

    /* FIRST PROBE: scoped Wine 12 exception (#11 CryptUIDlgViewCRLW) before any other new API. */
    fn_view_crl p_view_crl_w =
        (fn_view_crl)(void *)GetProcAddress(cryptui, "CryptUIDlgViewCRLW");
    CHECK(p_view_crl_w != NULL);
    CHECK(p_view_crl_w == (fn_view_crl)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(11)));
    SetLastError(0u);
    CHECK(!p_view_crl_w(NULL));
    CHECK(GetLastError() == G_E_INVALIDARG);

    /* Resolve remaining 5 target cryptui exports by name AND Wine 12 ordinal. */
    fn_view_crl p_view_crl_a =
        (fn_view_crl)(void *)GetProcAddress(cryptui, "CryptUIDlgViewCRLA");
    fn_view_ctl p_view_ctl_a =
        (fn_view_ctl)(void *)GetProcAddress(cryptui, "CryptUIDlgViewCTLA");
    fn_view_ctl p_view_ctl_w =
        (fn_view_ctl)(void *)GetProcAddress(cryptui, "CryptUIDlgViewCTLW");
    fn_view_cert_props p_view_cert_a =
        (fn_view_cert_props)(void *)GetProcAddress(cryptui, "CryptUIDlgViewCertificatePropertiesA");
    fn_view_cert_props p_view_cert_w =
        (fn_view_cert_props)(void *)GetProcAddress(cryptui, "CryptUIDlgViewCertificatePropertiesW");

    CHECK(p_view_crl_a != NULL && p_view_crl_a == (fn_view_crl)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(10)));
    CHECK(p_view_ctl_a != NULL && p_view_ctl_a == (fn_view_ctl)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(12)));
    CHECK(p_view_ctl_w != NULL && p_view_ctl_w == (fn_view_ctl)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(13)));
    CHECK(p_view_cert_a != NULL && p_view_cert_a == (fn_view_cert_props)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(15)));
    CHECK(p_view_cert_w != NULL && p_view_cert_w == (fn_view_cert_props)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(16)));

    /* Remaining withheld cryptui Wine 12 stubs stay unresolved thunks (never invoked). */
    FARPROC p_start_mgr = GetProcAddress(cryptui, "CryptUIStartCertMgr");
    FARPROC p_select_ca = GetProcAddress(cryptui, "CryptUIDlgSelectCA");
    FARPROC p_acui = GetProcAddress(cryptui, "ACUIProviderInvokeUI");
    CHECK(p_start_mgr != NULL && p_select_ca != NULL && p_acui != NULL);
    CHECK((void *)p_start_mgr != (void *)p_view_crl_w && (void *)p_select_ca != (void *)p_view_ctl_w);

    /* Resolve crypt32 and user32 helpers. */
    fn_cert_create p_cert_create = (fn_cert_create)(void *)GetProcAddress(crypt32, "CertCreateCertificateContext");
    fn_cert_dup p_cert_dup = (fn_cert_dup)(void *)GetProcAddress(crypt32, "CertDuplicateCertificateContext");
    fn_cert_free p_cert_free = (fn_cert_free)(void *)GetProcAddress(crypt32, "CertFreeCertificateContext");
    fn_cert_get_prop p_cert_get_prop = (fn_cert_get_prop)(void *)GetProcAddress(crypt32, "CertGetCertificateContextProperty");
    fn_cert_set_prop p_cert_set_prop = (fn_cert_set_prop)(void *)GetProcAddress(crypt32, "CertSetCertificateContextProperty");
    fn_crl_create p_crl_create = (fn_crl_create)(void *)GetProcAddress(crypt32, "CertCreateCRLContext");
    fn_crl_free p_crl_free = (fn_crl_free)(void *)GetProcAddress(crypt32, "CertFreeCRLContext");
    fn_ctl_create p_ctl_create = (fn_ctl_create)(void *)GetProcAddress(crypt32, "CertCreateCTLContext");
    fn_ctl_free p_ctl_free = (fn_ctl_free)(void *)GetProcAddress(crypt32, "CertFreeCTLContext");
    fn_open_store p_open_store = (fn_open_store)(void *)GetProcAddress(crypt32, "CertOpenStore");
    fn_close_store p_close_store = (fn_close_store)(void *)GetProcAddress(crypt32, "CertCloseStore");
    fn_install_oid p_install_oid = (fn_install_oid)(void *)GetProcAddress(crypt32, "CryptInstallOIDFunctionAddress");
    CHECK(p_cert_create && p_cert_dup && p_cert_free && p_cert_get_prop && p_cert_set_prop);
    CHECK(p_crl_create && p_crl_free && p_ctl_create && p_ctl_free);
    CHECK(p_open_store && p_close_store && p_install_oid);
    g_CertFree = p_cert_free;

    fn_SetWindowsHookExW p_set_hook = (fn_SetWindowsHookExW)(void *)GetProcAddress(user32, "SetWindowsHookExW");
    fn_UnhookWindowsHookEx p_unhook = (fn_UnhookWindowsHookEx)(void *)GetProcAddress(user32, "UnhookWindowsHookEx");
    g_CallNextHookEx = (fn_CallNextHookEx)(void *)GetProcAddress(user32, "CallNextHookEx");
    g_GetDlgItem = (fn_GetDlgItem)(void *)GetProcAddress(user32, "GetDlgItem");
    g_GetParent = (fn_GetParent)(void *)GetProcAddress(user32, "GetParent");
    g_GetWindowTextW = (fn_GetWindowTextW)(void *)GetProcAddress(user32, "GetWindowTextW");
    g_GetDlgItemTextW = (fn_GetDlgItemTextW)(void *)GetProcAddress(user32, "GetDlgItemTextW");
    g_SetDlgItemTextW = (fn_SetDlgItemTextW)(void *)GetProcAddress(user32, "SetDlgItemTextW");
    g_SendMessageW = (fn_SendMessageW)(void *)GetProcAddress(user32, "SendMessageW");
    g_PostMessageW = (fn_PostMessageW)(void *)GetProcAddress(user32, "PostMessageW");
    g_SetWindowLongPtrW = (fn_SetWindowLongPtrW)(void *)GetProcAddress(user32, "SetWindowLongPtrW");
    CHECK(p_set_hook && p_unhook && g_CallNextHookEx && g_GetDlgItem && g_GetParent);
    CHECK(g_GetWindowTextW && g_GetDlgItemTextW && g_SetDlgItemTextW && g_SendMessageW && g_PostMessageW && g_SetWindowLongPtrW);

    /* Construct live crypt32 certificate, CRL, standard CTL, Security Catalog CTL, and memory store. */
    BYTE cert_der[384], crl_der[512], ctl_der[512], cat_der[512];
    DWORD cert_len = build_test_x509(cert_der, sizeof(cert_der));
    DWORD crl_len = build_test_crl(crl_der, sizeof(crl_der));
    DWORD ctl_len = build_test_ctl(FALSE, ctl_der, sizeof(ctl_der));
    DWORD cat_len = build_test_ctl(TRUE, cat_der, sizeof(cat_der));
    CHECK(cert_len > 0u && crl_len > 0u && ctl_len > 0u && cat_len > 0u);

    void *cert = p_cert_create(G_X509_ASN_ENCODING, cert_der, cert_len);
    void *crl = p_crl_create(G_X509_ASN_ENCODING, crl_der, crl_len);
    void *ctl = p_ctl_create(G_X509_ASN_ENCODING | G_PKCS_7_ASN_ENCODING, ctl_der, ctl_len);
    void *cat = p_ctl_create(G_X509_ASN_ENCODING | G_PKCS_7_ASN_ENCODING, cat_der, cat_len);
    void *store = p_open_store(G_CERT_STORE_PROV_MEMORY, 0u, 0u, 0u, NULL);
    CHECK(cert && crl && ctl && cat && store);

    /* Guard-page fixtures (0x4000 stride on Apple Silicon). */
    BYTE *guard_pair = (BYTE *)VirtualAlloc(
        NULL, GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL && ro_page != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard_pair + GUARD_STRIDE, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, GUARD_STRIDE, PAGE_READONLY, &old_prot));
    BYTE *noaccess = guard_pair + GUARD_STRIDE;

    /* =========================================================================
     * 1. Negative validation, guard pages, ownership, and no-auto-dismiss checks
     * ========================================================================= */
    /* Wrong 4-byte dwSize placed right before PAGE_NOACCESS must not over-read. */
    DWORD *short_edge = (DWORD *)(noaccess - 4u);
    *short_edge = 4u;
    CHECK(!p_view_crl_w(short_edge) && GetLastError() == G_E_INVALIDARG);
    CHECK(!p_view_crl_a(short_edge) && GetLastError() == G_E_INVALIDARG);
    CHECK(!p_view_ctl_w(short_edge) && GetLastError() == G_E_INVALIDARG);
    CHECK(!p_view_ctl_a(short_edge) && GetLastError() == G_E_INVALIDARG);
    CHECK(!p_view_cert_w(short_edge, NULL) && GetLastError() == G_E_INVALIDARG);
    CHECK(!p_view_cert_a(short_edge, NULL) && GetLastError() == G_E_INVALIDARG);

    /* Full struct straddling PAGE_NOACCESS with valid dwSize fails cleanly. */
    DWORD *straddle = (DWORD *)(noaccess - 16u);
    *straddle = (DWORD)sizeof(G_VIEW_CRL_STRUCT);
    CHECK(!p_view_crl_w(straddle) && GetLastError() == G_E_INVALIDARG);
    *straddle = (DWORD)sizeof(G_VIEW_CTL_STRUCT);
    CHECK(!p_view_ctl_w(straddle) && GetLastError() == G_E_INVALIDARG);
    CHECK(!p_view_cert_w(straddle, NULL) && GetLastError() == G_E_INVALIDARG);

    /* Read-only pfPropertiesChanged rejected before writing. */
    G_CERT_PROPS_STRUCT cp_bad;
    memset(&cp_bad, 0, sizeof(cp_bad));
    cp_bad.dwSize = (DWORD)sizeof(cp_bad);
    cp_bad.pCertContext = cert;
    CHECK(!p_view_cert_w(&cp_bad, (BOOL *)ro_page) && GetLastError() == G_E_INVALIDARG);
    CHECK(!p_view_cert_a(&cp_bad, (BOOL *)noaccess) && GetLastError() == G_E_INVALIDARG);

    /* Forged stack contexts, freed contexts, and cross-type contexts rejected with ERROR_INVALID_HANDLE. */
    BYTE forged_ctx[128];
    memset(forged_ctx, 0, sizeof(forged_ctx));

    G_VIEW_CRL_STRUCT crl_bad;
    memset(&crl_bad, 0, sizeof(crl_bad));
    crl_bad.dwSize = (DWORD)sizeof(crl_bad);
    crl_bad.pCRLContext = forged_ctx;
    CHECK(!p_view_crl_w(&crl_bad) && GetLastError() == G_ERROR_INVALID_HANDLE);
    crl_bad.pCRLContext = cert;
    CHECK(!p_view_crl_w(&crl_bad) && GetLastError() == G_ERROR_INVALID_HANDLE);
    crl_bad.pCRLContext = ctl;
    CHECK(!p_view_crl_w(&crl_bad) && GetLastError() == G_ERROR_INVALID_HANDLE);

    G_VIEW_CTL_STRUCT ctl_bad;
    memset(&ctl_bad, 0, sizeof(ctl_bad));
    ctl_bad.dwSize = (DWORD)sizeof(ctl_bad);
    ctl_bad.pCTLContext = forged_ctx;
    CHECK(!p_view_ctl_w(&ctl_bad) && GetLastError() == G_ERROR_INVALID_HANDLE);
    crl_bad.pCRLContext = crl;
    ctl_bad.pCTLContext = crl;
    CHECK(!p_view_ctl_w(&ctl_bad) && GetLastError() == G_ERROR_INVALID_HANDLE);
    ctl_bad.pCTLContext = cert;
    CHECK(!p_view_ctl_w(&ctl_bad) && GetLastError() == G_ERROR_INVALID_HANDLE);

    BOOL changed_flag = TRUE;
    cp_bad.pCertContext = forged_ctx;
    CHECK(!p_view_cert_w(&cp_bad, &changed_flag) && GetLastError() == G_ERROR_INVALID_HANDLE);
    CHECK(changed_flag == FALSE);
    cp_bad.pCertContext = crl;
    CHECK(!p_view_cert_w(&cp_bad, NULL) && GetLastError() == G_ERROR_INVALID_HANDLE);
    cp_bad.pCertContext = ctl;
    CHECK(!p_view_cert_w(&cp_bad, NULL) && GetLastError() == G_ERROR_INVALID_HANDLE);

    /* Freed cert context rejected. */
    void *freed_cert = p_cert_create(G_X509_ASN_ENCODING, cert_der, cert_len);
    CHECK(freed_cert != NULL && p_cert_free(freed_cert));
    cp_bad.pCertContext = freed_cert;
    CHECK(!p_view_cert_w(&cp_bad, NULL) && GetLastError() == G_ERROR_INVALID_HANDLE);

    /* Protected szTitle, non-executable callbacks, invalid hwndParent, forged store, and >255 pages. */
    BYTE nonexec_byte = 0x90;
    void *bad_store_arr[1] = { (void *)(uintptr_t)0x55550000u };

    crl_bad.pCRLContext = crl;
    crl_bad.szTitle = (uintptr_t)noaccess;
    CHECK(!p_view_crl_w(&crl_bad) && GetLastError() == G_E_INVALIDARG);
    CHECK(!p_view_crl_a(&crl_bad) && GetLastError() == G_E_INVALIDARG);
    crl_bad.szTitle = 0u;
    crl_bad.hwndParent = (HWND)(uintptr_t)0xDEADBEEFu;
    CHECK(!p_view_crl_w(&crl_bad) && GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);
    crl_bad.hwndParent = NULL;
    crl_bad.cStores = 1u;
    crl_bad.rghStores = bad_store_arr;
    CHECK(!p_view_crl_w(&crl_bad) && GetLastError() == G_ERROR_INVALID_HANDLE);
    crl_bad.cStores = 0u;
    crl_bad.rghStores = NULL;
    crl_bad.cPropSheetPages = 256u;
    crl_bad.rgPropSheetPages = &nonexec_byte;
    CHECK(!p_view_crl_w(&crl_bad) && GetLastError() == G_E_INVALIDARG);

    cp_bad.pCertContext = cert;
    cp_bad.pfnPropSheetCallback = (uintptr_t)&nonexec_byte;
    CHECK(!p_view_cert_w(&cp_bad, NULL) && GetLastError() == G_E_INVALIDARG);
    cp_bad.pfnPropSheetCallback = 0u;

    /* Headless without any guest driver MUST fail honestly with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION. */
    crl_bad.cPropSheetPages = 0u;
    crl_bad.rgPropSheetPages = NULL;
    CHECK(!p_view_crl_w(&crl_bad) && GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    ctl_bad.pCTLContext = ctl;
    CHECK(!p_view_ctl_w(&ctl_bad) && GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(!p_view_cert_w(&cp_bad, NULL) && GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* =========================================================================
     * 2. Genuine local modal UI via WH_CALLWNDPROC (CRL, CTL, Catalog, CertProps)
     * ========================================================================= */
    HHOOK hhk = p_set_hook(G_WH_CALLWNDPROC, (void *)guest_callwndproc_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. CryptUIDlgViewCRLW (odd-aligned +1): default title, General + Revocation List tabs, IDOK. */
    BYTE odd_crl[sizeof(G_VIEW_CRL_STRUCT) + 2];
    memset(odd_crl, 0x5A, sizeof(odd_crl));
    G_VIEW_CRL_STRUCT crl_in;
    memset(&crl_in, 0, sizeof(crl_in));
    crl_in.dwSize = (DWORD)sizeof(crl_in);
    crl_in.pCRLContext = crl;
    crl_in.cStores = 1u;
    crl_in.rghStores = &store;
    memcpy(odd_crl + 1, &crl_in, sizeof(crl_in));

    g_hook_fired = FALSE;
    g_hook_dismiss_mode = 0; /* IDOK */
    g_hook_switch_tab = 1;
    g_hook_new_friendly = NULL;
    g_hook_new_desc = NULL;
    g_hook_armed = TRUE;
    CHECK(p_view_crl_w(odd_crl + 1));
    g_hook_armed = FALSE;
    CHECK(odd_crl[0] == 0x5A && odd_crl[sizeof(G_VIEW_CRL_STRUCT) + 1] == 0x5A);
    CHECK(g_hook_fired && g_cap_has_tab1);
    CHECK(wcscmp(g_cap_title, L"Certificate Revocation List") == 0);
    CHECK(wcsstr(g_cap_tab0_concat, L"Test CRL Issuer") != NULL);
    CHECK(wcsstr(g_cap_tab1_concat, L"11 22") != NULL);

    /* 2b. CryptUIDlgViewCRLA: ANSI custom title, CRYPTUI_HIDE_REVOCATIONLISTPAGE, IDCANCEL -> ERROR_CANCELLED. */
    crl_in.dwFlags = G_CRYPTUI_HIDE_REVOCATIONLISTPAGE;
    crl_in.szTitle = (uintptr_t)"Guest CRL A";
    g_hook_fired = FALSE;
    g_hook_dismiss_mode = 1; /* IDCANCEL */
    g_hook_switch_tab = -1;
    g_hook_armed = TRUE;
    CHECK(!p_view_crl_a(&crl_in));
    g_hook_armed = FALSE;
    CHECK(GetLastError() == G_ERROR_CANCELLED);
    CHECK(g_hook_fired && !g_cap_has_tab1);
    CHECK(wcscmp(g_cap_title, L"Guest CRL A") == 0);

    /* 2c. CryptUIDlgViewCTLW (odd-aligned +1): standard CTL default caption + Trust List entries + PSM_PRESSBUTTON(OK). */
    BYTE odd_ctl[sizeof(G_VIEW_CTL_STRUCT) + 2];
    memset(odd_ctl, 0x3C, sizeof(odd_ctl));
    G_VIEW_CTL_STRUCT ctl_in;
    memset(&ctl_in, 0, sizeof(ctl_in));
    ctl_in.dwSize = (DWORD)sizeof(ctl_in);
    ctl_in.pCTLContext = ctl;
    ctl_in.cStores = 1u;
    ctl_in.rghStores = &store;
    memcpy(odd_ctl + 1, &ctl_in, sizeof(ctl_in));

    g_hook_fired = FALSE;
    g_hook_dismiss_mode = 3; /* PSM_PRESSBUTTON(PSBTN_OK) */
    g_hook_switch_tab = 1;
    g_hook_armed = TRUE;
    CHECK(p_view_ctl_w(odd_ctl + 1));
    g_hook_armed = FALSE;
    CHECK(g_hook_fired && g_cap_has_tab1);
    CHECK(wcscmp(g_cap_title, L"Certificate Trust List") == 0);
    CHECK(wcsstr(g_cap_tab1_concat, L"de ad be ef") != NULL);

    /* 2d. Standard CTL with CRYPTUI_HIDE_TRUSTLISTPAGE + WM_CLOSE -> Tab 1 hidden, ERROR_CANCELLED. */
    ctl_in.dwFlags = G_CRYPTUI_HIDE_TRUSTLISTPAGE;
    g_hook_fired = FALSE;
    g_hook_dismiss_mode = 2; /* WM_CLOSE */
    g_hook_switch_tab = -1;
    g_hook_armed = TRUE;
    CHECK(!p_view_ctl_w(&ctl_in));
    g_hook_armed = FALSE;
    CHECK(GetLastError() == G_ERROR_CANCELLED);
    CHECK(g_hook_fired && !g_cap_has_tab1);

    /* 2e. Security Catalog CTL via CryptUIDlgViewCTLA: default caption "Security Catalog" & Tab 1 kept even with bit 0. */
    ctl_in.pCTLContext = cat;
    ctl_in.dwFlags = G_CRYPTUI_HIDE_TRUSTLISTPAGE;
    g_hook_fired = FALSE;
    g_hook_dismiss_mode = 0; /* IDOK */
    g_hook_switch_tab = -1;
    g_hook_armed = TRUE;
    CHECK(p_view_ctl_a(&ctl_in));
    g_hook_armed = FALSE;
    CHECK(g_hook_fired && g_cap_has_tab1);
    CHECK(wcscmp(g_cap_title, L"Security Catalog") == 0);

    /* 2f. CryptUIDlgViewCertificatePropertiesW (odd-aligned +1 input & output): edit Friendly Name & Description. */
    WCHAR init_friendly[] = L"Before Edit";
    G_DATA_BLOB init_blob;
    init_blob.cbData = (DWORD)sizeof(init_friendly);
    init_blob.pbData = (BYTE *)init_friendly;
    CHECK(p_cert_set_prop(cert, G_CERT_FRIENDLY_NAME_PROP_ID, 0u, &init_blob));

    BYTE odd_cp[sizeof(G_CERT_PROPS_STRUCT) + 2];
    BYTE odd_changed_buf[8];
    memset(odd_cp, 0x7E, sizeof(odd_cp));
    memset(odd_changed_buf, 0xCC, sizeof(odd_changed_buf));
    G_CERT_PROPS_STRUCT cp_in;
    memset(&cp_in, 0, sizeof(cp_in));
    cp_in.dwSize = (DWORD)sizeof(cp_in);
    cp_in.pCertContext = cert;
    cp_in.cStores = 1u;
    cp_in.rghStores = &store;
    memcpy(odd_cp + 1, &cp_in, sizeof(cp_in));

    g_hook_fired = FALSE;
    g_hook_dismiss_mode = 0; /* IDOK */
    g_hook_switch_tab = 1;   /* Details tab while edits live in General edit controls */
    g_hook_new_friendly = L"After Edit";
    g_hook_new_desc = L"Guest Desc";
    g_hook_armed = TRUE;
    CHECK(p_view_cert_w(odd_cp + 1, (BOOL *)(odd_changed_buf + 1)));
    g_hook_armed = FALSE;
    CHECK(odd_changed_buf[0] == 0xCC && odd_changed_buf[5] == 0xCC);
    BOOL cp_changed = FALSE;
    memcpy(&cp_changed, odd_changed_buf + 1, sizeof(BOOL));
    CHECK(cp_changed == TRUE);
    CHECK(wcscmp(g_cap_title, L"Certificate Properties") == 0);
    CHECK(wcscmp(g_cap_friendly, L"Before Edit") == 0);

    WCHAR prop_out[64];
    DWORD prop_cb = sizeof(prop_out);
    memset(prop_out, 0, sizeof(prop_out));
    CHECK(p_cert_get_prop(cert, G_CERT_FRIENDLY_NAME_PROP_ID, prop_out, &prop_cb));
    CHECK(wcscmp(prop_out, L"After Edit") == 0);
    prop_cb = sizeof(prop_out);
    memset(prop_out, 0, sizeof(prop_out));
    CHECK(p_cert_get_prop(cert, G_CERT_DESCRIPTION_PROP_ID, prop_out, &prop_cb));
    CHECK(wcscmp(prop_out, L"Guest Desc") == 0);

    /* 2g. CryptUIDlgViewCertificatePropertiesA: ANSI title + Cancel discards edit & leaves *pfPropertiesChanged=FALSE. */
    cp_in.szTitle = (uintptr_t)"Cert Props A";
    BOOL cancel_changed = TRUE;
    g_hook_fired = FALSE;
    g_hook_dismiss_mode = 1; /* IDCANCEL */
    g_hook_switch_tab = -1;
    g_hook_new_friendly = L"Should Discard";
    g_hook_new_desc = NULL;
    g_hook_armed = TRUE;
    CHECK(!p_view_cert_a(&cp_in, &cancel_changed));
    g_hook_armed = FALSE;
    CHECK(GetLastError() == G_ERROR_CANCELLED && cancel_changed == FALSE);
    CHECK(wcscmp(g_cap_title, L"Cert Props A") == 0);
    prop_cb = sizeof(prop_out);
    CHECK(p_cert_get_prop(cert, G_CERT_FRIENDLY_NAME_PROP_ID, prop_out, &prop_cb));
    CHECK(wcscmp(prop_out, L"After Edit") == 0);

    CHECK(p_unhook(hhk));

    /* =========================================================================
     * 3. Custom PROPSHEETPAGE (PSP_DLGINDIRECT + PSP_USECALLBACK + PSN_APPLY veto)
     *    driving dialogs directly with NO window hook installed
     * ========================================================================= */
    G_PROPSHEETPAGE psp_w;
    memset(&psp_w, 0, sizeof(psp_w));
    psp_w.dwSize = (DWORD)sizeof(psp_w);
    psp_w.dwFlags = G_PSP_DLGINDIRECT | G_PSP_USECALLBACK | G_PSP_USETITLE;
    psp_w.pszTemplate = (uintptr_t)G_CHILD_DLGTEMPLATE;
    psp_w.pszTitle = (uintptr_t)L"Custom CRL Tab";
    psp_w.pfnDlgProc = (uintptr_t)(void *)guest_psp_dlgproc;
    psp_w.pfnCallback = (uintptr_t)(void *)guest_psp_callback;
    psp_w.lParam = (intptr_t)0x1320CAFE;

    g_psp_events = 0u;
    g_psp_veto_apply_once = TRUE;
    g_psp_cancel_mode = FALSE;
    g_psp_veto_cancel_once = FALSE;
    g_psp_seen_lparam = 0;
    g_psp_select_idx = 2; /* switch to custom page index 2 -> PSN_SETACTIVE */
    crl_in.dwFlags = 0u;
    crl_in.szTitle = 0u;
    crl_in.cPropSheetPages = 1u;
    crl_in.rgPropSheetPages = &psp_w;
    CHECK(p_view_crl_w(&crl_in));
    CHECK(g_psp_events == (1u | 2u | 4u | 8u | 16u));
    CHECK(g_psp_seen_lparam == (intptr_t)0x1320CAFE);

    /* ANSI custom PROPSHEETPAGEA on CryptUIDlgViewCTLA with PSN_QUERYCANCEL veto + PSN_RESET. */
    G_PROPSHEETPAGE psp_a = psp_w;
    psp_a.pszTitle = (uintptr_t)"Custom CTL Tab";
    psp_a.lParam = (intptr_t)0x1320BEEF;
    g_psp_events = 0u;
    g_psp_veto_apply_once = FALSE;
    g_psp_cancel_mode = TRUE;
    g_psp_veto_cancel_once = TRUE;
    g_psp_seen_lparam = 0;
    g_psp_select_idx = 2;
    ctl_in.pCTLContext = ctl;
    ctl_in.dwFlags = 0u;
    ctl_in.szTitle = 0u;
    ctl_in.cPropSheetPages = 1u;
    ctl_in.rgPropSheetPages = &psp_a;
    CHECK(!p_view_ctl_a(&ctl_in));
    CHECK(GetLastError() == G_ERROR_CANCELLED);
    CHECK(g_psp_events == (1u | 2u | 4u | 8u | 32u | 64u));
    CHECK(g_psp_seen_lparam == (intptr_t)0x1320BEEF);

    /* =========================================================================
     * 4. pfnPropSheetCallback + OID extension page + caller freeing its ONLY
     *    cert ref inside callback (verifies duplicated OwnedCert lifetime &
     *    zero reference leak on dialog return)
     * ========================================================================= */
    G_OID_FUNC_ENTRY oid_entry;
    oid_entry.pszOID = "DEFAULT";
    oid_entry.pvFuncAddr = (void *)guest_oid_provider;
    CHECK(p_install_oid(NULL, 0u, "CryptUIDlgClientCertPropPagesCallback", 1u, &oid_entry, 0u));

    void *cert_solo = p_cert_create(G_X509_ASN_ENCODING, cert_der, cert_len);
    CHECK(cert_solo != NULL);
    g_free_inside_cb_cert = cert_solo;
    g_sheet_cb_events = 0u;
    g_sheet_cb_data = 0u;
    g_oid_ext_calls = 0u;
    g_oid_active = TRUE;

    cp_in.szTitle = 0u;
    cp_in.pCertContext = cert_solo;
    cp_in.pfnPropSheetCallback = (uintptr_t)(void *)guest_sheet_callback;
    cp_in.pvCallbackData = (uintptr_t)0x24681357u;
    BOOL cb_changed = FALSE;
    CHECK(p_view_cert_w(&cp_in, &cb_changed));
    g_oid_active = FALSE;
    CHECK(cb_changed == TRUE);
    CHECK(g_free_inside_cb_cert == NULL);
    CHECK(g_sheet_cb_events == (1u | 2u));
    CHECK(g_sheet_cb_data == (uintptr_t)0x24681357u);
    CHECK(g_oid_ext_calls == 1u);

    /* After return, OwnedCert dropped its duplicate so cert_solo is cleanly released. */
    cp_in.pfnPropSheetCallback = 0u;
    CHECK(!p_view_cert_w(&cp_in, NULL) && GetLastError() == G_ERROR_INVALID_HANDLE);

    CHECK(p_close_store(store, 0u));
    CHECK(p_ctl_free(cat));
    CHECK(p_ctl_free(ctl));
    CHECK(p_crl_free(crl));
    CHECK(p_cert_free(cert));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(cryptui));
    CHECK(FreeLibrary(crypt32));
    CHECK(FreeLibrary(user32));
    puts("PASS zero_dlg132");
    return 0;
}
