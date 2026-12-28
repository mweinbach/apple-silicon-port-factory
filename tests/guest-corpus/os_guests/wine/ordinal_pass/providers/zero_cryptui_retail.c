// Dynamic Win64 guest test for verified guest-local cryptui.dll retail exports:
//   #3  CryptUIDlgFreeCAContext
//   #21 CryptUIFreeCertificatePropertiesPagesA
//   #22 CryptUIFreeCertificatePropertiesPagesW
//   #23 CryptUIFreeViewSignaturesPagesA
//   #24 CryptUIFreeViewSignaturesPagesW
//   #25 CryptUIGetCertificatePropertiesPagesA
//   #26 CryptUIGetCertificatePropertiesPagesW
//   #27 CryptUIGetViewSignaturesPagesA
//   #28 CryptUIGetViewSignaturesPagesW
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define G_E_INVALIDARG             0x80070057u
#define G_ERROR_INVALID_HANDLE     6u
#define G_ERROR_INVALID_PARAMETER  87u

#define G_X509_ASN_ENCODING        0x00000001u
#define G_PKCS_7_ASN_ENCODING      0x00010000u
#define G_CERT_STORE_PROV_MEMORY   ((LPCSTR)(uintptr_t)2)
#define G_CERT_STORE_ADD_ALWAYS    4u
#define G_CERT_STORE_SAVE_AS_PKCS7 2u
#define G_CERT_STORE_SAVE_TO_MEM   2u

#define G_PSP_USECALLBACK          0x00000080u
#define G_PSPCB_RELEASE            1u
#define G_PSPCB_CREATE             2u
#define G_WM_INITDIALOG            0x0110u

#define G_TPL_GENERAL              ((uintptr_t)0x89u)
#define G_TPL_DETAILS              ((uintptr_t)0x9cu)
#define G_TPL_HIERARCHY            ((uintptr_t)0x9fu)
#define G_TPL_CTL                  ((uintptr_t)0xa1u)
#define G_TPL_VIEWSIG              ((uintptr_t)0x91u)

#define G_OID_EXT_TPL              ((uintptr_t)0x4321u)
#define G_OID_EXT_LPARAM           ((intptr_t)0x13572468)

typedef struct {
    DWORD cbData;
    DWORD _pad0;
    BYTE *pbData;
} G_DATA_BLOB;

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
    DWORD       dwSize;
    DWORD       _pad0;
    HWND        hwndParent;
    DWORD       dwFlags;
    DWORD       _pad1;
    uintptr_t   szTitle;
    WORD        choice;
    BYTE        _pad2[6];
    uintptr_t   choiceWord0;
    uintptr_t   choiceWord1;
    uintptr_t   szFileName;
    HANDLE      hFile;
    uintptr_t   pfnPropSheetCallback;
    uintptr_t   pvCallbackData;
    DWORD       cStores;
    DWORD       _pad3;
    void       *rghStores;
    DWORD       cPropSheetPages;
    DWORD       _pad4;
    const void *rgPropSheetPages;
} G_VIEW_SIG_STRUCT;

typedef struct {
    G_VIEW_SIG_STRUCT *pViewInfo;
    void              *pExtra;
    DWORD              fFreeStruct;
    DWORD              _pad0;
    void              *hStore;
} G_VIEW_SIG_STATE;

typedef struct {
    DWORD   dwSize;
    DWORD   _pad0;
    LPWSTR  pwszCAName;
    LPWSTR  pwszCAMachineName;
} G_CA_CONTEXT;

typedef struct {
    LPCSTR pszOID;
    void  *pvFuncAddr;
} G_OID_FUNC_ENTRY;

_Static_assert(sizeof(G_DATA_BLOB) == 16, "DATA_BLOB size");
_Static_assert(sizeof(G_PROPSHEETPAGE) == 0x68, "PROPSHEETPAGE size");
_Static_assert(sizeof(G_CERT_PROPS_STRUCT) == 0x58, "VIEWCERTIFICATEPROPERTIES size");
_Static_assert(sizeof(G_VIEW_SIG_STRUCT) == 0x78, "VIEWSIGNATURES size");
_Static_assert(sizeof(G_VIEW_SIG_STATE) == 0x20, "VIEWSIGNATURES state size");
_Static_assert(sizeof(G_CA_CONTEXT) == 0x18, "CA_CONTEXT size");
_Static_assert(sizeof(G_OID_FUNC_ENTRY) == 16, "OID_FUNC_ENTRY size");

/* cryptui.dll function pointers */
typedef BOOL (WINAPI *fn_get_cert_prop_pages)(const void *, BOOL *, G_PROPSHEETPAGE **, DWORD *);
typedef BOOL (WINAPI *fn_free_pages)(G_PROPSHEETPAGE *, DWORD);
typedef BOOL (WINAPI *fn_get_view_sig_pages)(const void *, G_PROPSHEETPAGE **, DWORD *);
typedef BOOL (WINAPI *fn_free_ca_ctx)(const void *);

/* Page callback & dlgproc signatures */
typedef UINT    (WINAPI *fn_psp_callback)(HWND, UINT, G_PROPSHEETPAGE *);
typedef INT_PTR (WINAPI *fn_dlg_proc)(HWND, UINT, WPARAM, LPARAM);

/* crypt32.dll & comctl32.dll helpers */
typedef void *(WINAPI *fn_cert_create)(DWORD, const BYTE *, DWORD);
typedef BOOL  (WINAPI *fn_cert_free)(const void *);
typedef void *(WINAPI *fn_cert_open_store)(LPCSTR, DWORD, uintptr_t, DWORD, const void *);
typedef BOOL  (WINAPI *fn_cert_close_store)(void *, DWORD);
typedef BOOL  (WINAPI *fn_cert_add_to_store)(void *, const void *, DWORD, void **);
typedef void *(WINAPI *fn_cert_enum)(void *, void *);
typedef BOOL  (WINAPI *fn_cert_save_store)(void *, DWORD, DWORD, DWORD, void *, DWORD);
typedef void *(WINAPI *fn_msg_open_decode)(DWORD, DWORD, DWORD, uintptr_t, void *, void *);
typedef BOOL  (WINAPI *fn_msg_update)(void *, const BYTE *, DWORD, BOOL);
typedef BOOL  (WINAPI *fn_msg_close)(void *);
typedef BOOL  (WINAPI *fn_install_oid_addr)(HMODULE, DWORD, LPCSTR, DWORD, const void *, DWORD);
typedef uintptr_t (WINAPI *fn_create_psp_w)(const void *);
typedef BOOL      (WINAPI *fn_destroy_psp)(uintptr_t);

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
    DWORD body = (DWORD)(sizeof(G_TEST_TBS_CERT) + sizeof(sig_alg) + sizeof(sig_val));
    if (body + 3u > cap) return 0u;
    out[0] = 0x30;
    out[1] = 0x81;
    out[2] = (BYTE)body;
    DWORD pos = 3u;
    memcpy(out + pos, G_TEST_TBS_CERT, sizeof(G_TEST_TBS_CERT));
    pos += (DWORD)sizeof(G_TEST_TBS_CERT);
    memcpy(out + pos, sig_alg, sizeof(sig_alg));
    pos += (DWORD)sizeof(sig_alg);
    memcpy(out + pos, sig_val, sizeof(sig_val));
    pos += (DWORD)sizeof(sig_val);
    return pos;
}

static volatile LONG g_cb_calls = 0;
static HWND g_cb_last_hwnd = NULL;
static UINT g_cb_last_msg = 0u;
static uintptr_t g_cb_last_data = 0u;

static UINT WINAPI guest_prop_callback(HWND hwnd, UINT uMsg, uintptr_t pvData) {
    InterlockedIncrement(&g_cb_calls);
    g_cb_last_hwnd = hwnd;
    g_cb_last_msg = uMsg;
    g_cb_last_data = pvData;
    return 1u;
}

static volatile BOOL g_oid_active = FALSE;
static const void *g_oid_last_cert = NULL;

static BOOL WINAPI guest_oid_ext_provider(
    const void *pCertContext,
    G_PROPSHEETPAGE *rgPages,
    DWORD *pcPages
) {
    if (!g_oid_active) return FALSE;
    g_oid_last_cert = pCertContext;
    if (!rgPages || !pcPages || *pcPages < 1u) return FALSE;
    memset(rgPages, 0, sizeof(*rgPages));
    rgPages->dwSize = (DWORD)sizeof(*rgPages);
    rgPages->pszTemplate = G_OID_EXT_TPL;
    rgPages->lParam = G_OID_EXT_LPARAM;
    *pcPages = 1u;
    return TRUE;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE crypt32 = LoadLibraryW(L"crypt32.dll");
    HMODULE comctl32 = LoadLibraryW(L"comctl32.dll");
    HMODULE cryptui = LoadLibraryW(L"cryptui.dll");
    CHECK(k32 != NULL && crypt32 != NULL && comctl32 != NULL && cryptui != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(crypt32) && is_port_builtin(cryptui));

    /* Resolve all 9 implemented cryptui retail exports by name AND Wine 12 ordinal. */
    fn_free_ca_ctx p_free_ca =
        (fn_free_ca_ctx)(void *)GetProcAddress(cryptui, "CryptUIDlgFreeCAContext");
    fn_free_pages p_free_cert_a =
        (fn_free_pages)(void *)GetProcAddress(cryptui, "CryptUIFreeCertificatePropertiesPagesA");
    fn_free_pages p_free_cert_w =
        (fn_free_pages)(void *)GetProcAddress(cryptui, "CryptUIFreeCertificatePropertiesPagesW");
    fn_free_pages p_free_sig_a =
        (fn_free_pages)(void *)GetProcAddress(cryptui, "CryptUIFreeViewSignaturesPagesA");
    fn_free_pages p_free_sig_w =
        (fn_free_pages)(void *)GetProcAddress(cryptui, "CryptUIFreeViewSignaturesPagesW");
    fn_get_cert_prop_pages p_get_cert_a =
        (fn_get_cert_prop_pages)(void *)GetProcAddress(cryptui, "CryptUIGetCertificatePropertiesPagesA");
    fn_get_cert_prop_pages p_get_cert_w =
        (fn_get_cert_prop_pages)(void *)GetProcAddress(cryptui, "CryptUIGetCertificatePropertiesPagesW");
    fn_get_view_sig_pages p_get_sig_a =
        (fn_get_view_sig_pages)(void *)GetProcAddress(cryptui, "CryptUIGetViewSignaturesPagesA");
    fn_get_view_sig_pages p_get_sig_w =
        (fn_get_view_sig_pages)(void *)GetProcAddress(cryptui, "CryptUIGetViewSignaturesPagesW");

    CHECK(p_free_ca != NULL && p_free_ca == (fn_free_ca_ctx)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(3)));
    CHECK(p_free_cert_a != NULL && p_free_cert_a == (fn_free_pages)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(21)));
    CHECK(p_free_cert_w != NULL && p_free_cert_w == (fn_free_pages)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(22)));
    CHECK(p_free_sig_a != NULL && p_free_sig_a == (fn_free_pages)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(23)));
    CHECK(p_free_sig_w != NULL && p_free_sig_w == (fn_free_pages)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(24)));
    CHECK(p_get_cert_a != NULL && p_get_cert_a == (fn_get_cert_prop_pages)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(25)));
    CHECK(p_get_cert_w != NULL && p_get_cert_w == (fn_get_cert_prop_pages)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(26)));
    CHECK(p_get_sig_a != NULL && p_get_sig_a == (fn_get_view_sig_pages)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(27)));
    CHECK(p_get_sig_w != NULL && p_get_sig_w == (fn_get_view_sig_pages)(void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(28)));

    /* The other Wine declarations still resolve to explicit exception thunks. */
    CHECK(GetProcAddress(cryptui, "CryptUIStartCertMgr") != NULL);
    CHECK(GetProcAddress(cryptui, "CryptUIDlgSelectCA") != NULL);
    CHECK(GetProcAddress(cryptui, "ACUIProviderInvokeUI") != NULL);
    CHECK(GetProcAddress(cryptui, "CryptUIWizBuildCTL") != NULL);
    CHECK(GetProcAddress(cryptui, "LocalEnroll") != NULL);
    CHECK(GetProcAddress(cryptui, "WizardFree") != NULL);

    /* Resolve crypt32 & comctl32 helpers. */
    fn_cert_create p_cert_create =
        (fn_cert_create)(void *)GetProcAddress(crypt32, "CertCreateCertificateContext");
    fn_cert_free p_cert_free =
        (fn_cert_free)(void *)GetProcAddress(crypt32, "CertFreeCertificateContext");
    fn_cert_open_store p_open_store =
        (fn_cert_open_store)(void *)GetProcAddress(crypt32, "CertOpenStore");
    fn_cert_close_store p_close_store =
        (fn_cert_close_store)(void *)GetProcAddress(crypt32, "CertCloseStore");
    fn_cert_add_to_store p_add_cert =
        (fn_cert_add_to_store)(void *)GetProcAddress(crypt32, "CertAddCertificateContextToStore");
    fn_cert_enum p_enum_certs =
        (fn_cert_enum)(void *)GetProcAddress(crypt32, "CertEnumCertificatesInStore");
    fn_cert_save_store p_save_store =
        (fn_cert_save_store)(void *)GetProcAddress(crypt32, "CertSaveStore");
    fn_msg_open_decode p_msg_open =
        (fn_msg_open_decode)(void *)GetProcAddress(crypt32, "CryptMsgOpenToDecode");
    fn_msg_update p_msg_update =
        (fn_msg_update)(void *)GetProcAddress(crypt32, "CryptMsgUpdate");
    fn_msg_close p_msg_close =
        (fn_msg_close)(void *)GetProcAddress(crypt32, "CryptMsgClose");
    fn_install_oid_addr p_install_oid =
        (fn_install_oid_addr)(void *)GetProcAddress(crypt32, "CryptInstallOIDFunctionAddress");
    fn_create_psp_w p_create_psp =
        (fn_create_psp_w)(void *)GetProcAddress(comctl32, "CreatePropertySheetPageW");
    fn_destroy_psp p_destroy_psp =
        (fn_destroy_psp)(void *)GetProcAddress(comctl32, "DestroyPropertySheetPage");
    CHECK(p_cert_create && p_cert_free && p_open_store && p_close_store && p_add_cert);
    CHECK(p_enum_certs && p_save_store && p_msg_open && p_msg_update && p_msg_close);
    CHECK(p_install_oid && p_create_psp && p_destroy_psp);

    /* Create real X.509 certificate and memory store. */
    BYTE cert_der[320];
    DWORD cert_der_len = build_test_x509(cert_der, sizeof(cert_der));
    CHECK(cert_der_len > 0u);
    void *cert = p_cert_create(G_X509_ASN_ENCODING, cert_der, cert_der_len);
    CHECK(cert != NULL);
    void *store = p_open_store(G_CERT_STORE_PROV_MEMORY, 0u, 0u, 0u, NULL);
    CHECK(store != NULL);
    CHECK(p_add_cert(store, cert, G_CERT_STORE_ADD_ALWAYS, NULL));

    /* =========================================================================
     * 1. CryptUIGetCertificatePropertiesPagesW/A & CryptUIFreeCertificatePropertiesPagesW/A
     * ========================================================================= */
    BYTE raw_cert_in[sizeof(G_CERT_PROPS_STRUCT) + 3];
    BYTE raw_cert_out[32];
    memset(raw_cert_in, 0x5A, sizeof(raw_cert_in));
    memset(raw_cert_out, 0xA5, sizeof(raw_cert_out));

    void *stores_arr[1] = { store };
    G_CERT_PROPS_STRUCT cinfo;
    memset(&cinfo, 0, sizeof(cinfo));
    cinfo.dwSize = (DWORD)sizeof(cinfo);
    cinfo.pCertContext = cert;
    cinfo.pfnPropSheetCallback = (uintptr_t)(void *)guest_prop_callback;
    cinfo.pvCallbackData = (uintptr_t)0x11223344u;
    cinfo.cStores = 1u;
    cinfo.rghStores = stores_arr;
    cinfo.cPropSheetPages = 7u;
    memcpy(raw_cert_in + 1, &cinfo, sizeof(cinfo));

    BOOL init_changed = TRUE;
    memcpy(raw_cert_out + 1, &init_changed, sizeof(BOOL));

    CHECK(p_get_cert_w(
        raw_cert_in + 1,
        (BOOL *)(raw_cert_out + 1),
        (G_PROPSHEETPAGE **)(raw_cert_out + 7),
        (DWORD *)(raw_cert_out + 17)
    ));
    CHECK(raw_cert_in[0] == 0x5A && raw_cert_in[sizeof(G_CERT_PROPS_STRUCT) + 1] == 0x5A);

    BOOL changed_after = TRUE;
    G_PROPSHEETPAGE *pages = NULL;
    DWORD count = 0u;
    memcpy(&changed_after, raw_cert_out + 1, sizeof(BOOL));
    memcpy(&pages, raw_cert_out + 7, sizeof(pages));
    memcpy(&count, raw_cert_out + 17, sizeof(DWORD));
    CHECK(changed_after == FALSE);
    CHECK(pages != NULL && count == 4u);
    CHECK(LocalSize(pages) >= 4u * sizeof(G_PROPSHEETPAGE));

    static const uintptr_t expected_tpls[4] = {
        G_TPL_GENERAL, G_TPL_DETAILS, G_TPL_HIERARCHY, G_TPL_CTL
    };
    for (DWORD i = 0u; i < 4u; ++i) {
        CHECK(pages[i].dwSize == sizeof(G_PROPSHEETPAGE));
        CHECK(pages[i].dwFlags == G_PSP_USECALLBACK);
        CHECK(pages[i].hInstance == cryptui);
        CHECK(pages[i].pszTemplate == expected_tpls[i]);
        CHECK(pages[i].pfnDlgProc != 0u);
        CHECK(pages[i].lParam != 0);
        if (i == 0u) {
            CHECK(pages[i].pfnCallback != 0u);
        } else {
            CHECK(pages[i].pfnCallback == 0u);
        }
        uintptr_t hpage = p_create_psp(&pages[i]);
        CHECK(hpage != 0u);
        CHECK(p_destroy_psp(hpage));
    }
    CHECK(pages[0].pfnDlgProc != pages[1].pfnDlgProc);
    CHECK(pages[1].pfnDlgProc != pages[2].pfnDlgProc);
    CHECK(pages[2].pfnDlgProc != pages[3].pfnDlgProc);

    /* Direct guest call into host-registered page dlgproc & page 0 callback. */
    fn_dlg_proc dlg0 = (fn_dlg_proc)(void *)pages[0].pfnDlgProc;
    CHECK(dlg0(NULL, G_WM_INITDIALOG, 0u, 0) == 1);
    CHECK(dlg0(NULL, 0u, 0u, 0) == 0);

    g_cb_calls = 0;
    g_cb_last_hwnd = NULL;
    g_cb_last_msg = 0u;
    g_cb_last_data = 0u;
    HWND fake_hwnd = (HWND)(uintptr_t)0x24680u;
    fn_psp_callback cb0 = (fn_psp_callback)(void *)pages[0].pfnCallback;
    CHECK(cb0(fake_hwnd, G_PSPCB_CREATE, &pages[0]) == 1u);
    CHECK(g_cb_calls == 1 && g_cb_last_hwnd == fake_hwnd && g_cb_last_msg == G_PSPCB_CREATE);
    CHECK(g_cb_last_data == (uintptr_t)0x11223344u);

    CHECK(cb0(fake_hwnd, G_PSPCB_RELEASE, &pages[0]) == 1u);
    CHECK(g_cb_calls == 2 && g_cb_last_msg == G_PSPCB_RELEASE);
    /* Second PSPCB_RELEASE must be safely ignored. */
    CHECK(cb0(fake_hwnd, G_PSPCB_RELEASE, &pages[0]) == 1u);
    CHECK(g_cb_calls == 2);

    CHECK(p_free_cert_w(pages, count));
    CHECK(LocalSize(pages) == 0u);

    /* Install guest OID extension callback and exercise CryptUIGetCertificatePropertiesPagesA. */
    G_OID_FUNC_ENTRY oid_entry;
    oid_entry.pszOID = "DEFAULT";
    oid_entry.pvFuncAddr = (void *)guest_oid_ext_provider;
    CHECK(p_install_oid(
        NULL, 0u, "CryptUIDlgClientCertPropPagesCallback", 1u, &oid_entry, 0u));

    g_oid_active = TRUE;
    g_oid_last_cert = NULL;
    G_PROPSHEETPAGE *pages_a = NULL;
    DWORD count_a = 0u;
    CHECK(p_get_cert_a(raw_cert_in + 1, NULL, &pages_a, &count_a));
    g_oid_active = FALSE;
    CHECK(g_oid_last_cert == cert);
    CHECK(pages_a != NULL && count_a == 5u);
    CHECK(pages_a[4].pszTemplate == G_OID_EXT_TPL);
    CHECK(pages_a[4].lParam == G_OID_EXT_LPARAM);

    fn_psp_callback cb0_a = (fn_psp_callback)(void *)pages_a[0].pfnCallback;
    CHECK(cb0_a(NULL, G_PSPCB_RELEASE, &pages_a[0]) == 1u);
    CHECK(p_free_cert_a(pages_a, count_a));
    CHECK(p_free_cert_a(NULL, 0u));

    /* Negative tests for CryptUIGetCertificatePropertiesPagesW/A & Free. */
    G_PROPSHEETPAGE *bad_pages = (G_PROPSHEETPAGE *)(uintptr_t)1u;
    DWORD bad_count = 9u;
    CHECK(!p_get_cert_w(NULL, NULL, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG && bad_pages == NULL && bad_count == 0u);

    DWORD short_sz = 4u;
    CHECK(!p_get_cert_w(&short_sz, NULL, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    G_CERT_PROPS_STRUCT bad_cinfo;
    memset(&bad_cinfo, 0, sizeof(bad_cinfo));
    bad_cinfo.dwSize = (DWORD)sizeof(bad_cinfo);
    CHECK(!p_get_cert_w(&bad_cinfo, NULL, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    bad_cinfo.pCertContext = (const void *)(uintptr_t)0x1000u;
    CHECK(!p_get_cert_w(&bad_cinfo, NULL, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    BYTE stack_nonexec = 0xCC;
    bad_cinfo.pCertContext = cert;
    bad_cinfo.pfnPropSheetCallback = (uintptr_t)&stack_nonexec;
    CHECK(!p_get_cert_w(&bad_cinfo, NULL, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    bad_cinfo.pfnPropSheetCallback = 0u;
    bad_cinfo.cStores = 1u;
    bad_cinfo.rghStores = NULL;
    CHECK(!p_get_cert_w(&bad_cinfo, NULL, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    bad_cinfo.cStores = 0u;
    CHECK(!p_get_cert_w(&bad_cinfo, NULL, NULL, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    SetLastError(0u);
    CHECK(p_free_cert_w((G_PROPSHEETPAGE *)&stack_nonexec, 1u));
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);

    /* =========================================================================
     * 2. CryptUIGetViewSignaturesPagesW/A & CryptUIFreeViewSignaturesPagesW/A
     * ========================================================================= */
    G_DATA_BLOB p7_blob;
    memset(&p7_blob, 0, sizeof(p7_blob));
    CHECK(p_save_store(
        store,
        G_X509_ASN_ENCODING | G_PKCS_7_ASN_ENCODING,
        G_CERT_STORE_SAVE_AS_PKCS7,
        G_CERT_STORE_SAVE_TO_MEM,
        &p7_blob,
        0u
    ));
    CHECK(p7_blob.cbData > 0u && p7_blob.cbData <= 4096u);
    BYTE p7_buf[4096];
    p7_blob.pbData = p7_buf;
    CHECK(p_save_store(
        store,
        G_X509_ASN_ENCODING | G_PKCS_7_ASN_ENCODING,
        G_CERT_STORE_SAVE_AS_PKCS7,
        G_CERT_STORE_SAVE_TO_MEM,
        &p7_blob,
        0u
    ));

    /* Choice == 1 (PKCS#7 blob) via unaligned input struct. */
    BYTE raw_sig_in[sizeof(G_VIEW_SIG_STRUCT) + 3];
    memset(raw_sig_in, 0x3C, sizeof(raw_sig_in));
    G_VIEW_SIG_STRUCT sinfo;
    memset(&sinfo, 0, sizeof(sinfo));
    sinfo.dwSize = (DWORD)sizeof(sinfo);
    sinfo.choice = 1u;
    sinfo.choiceWord0 = (uintptr_t)p7_blob.cbData;
    sinfo.choiceWord1 = (uintptr_t)p7_buf;
    sinfo.pfnPropSheetCallback = (uintptr_t)(void *)guest_prop_callback;
    sinfo.pvCallbackData = (uintptr_t)0x55667788u;
    memcpy(raw_sig_in + 1, &sinfo, sizeof(sinfo));

    G_PROPSHEETPAGE *sig_pages = NULL;
    DWORD sig_count = 0u;
    CHECK(p_get_sig_w(raw_sig_in + 1, &sig_pages, &sig_count));
    CHECK(sig_pages != NULL && sig_count == 1u);
    CHECK(sig_pages[0].dwSize == sizeof(G_PROPSHEETPAGE));
    CHECK(sig_pages[0].dwFlags == G_PSP_USECALLBACK);
    CHECK(sig_pages[0].hInstance == cryptui);
    CHECK(sig_pages[0].pszTemplate == G_TPL_VIEWSIG);
    CHECK(sig_pages[0].pfnDlgProc != 0u && sig_pages[0].pfnCallback != 0u);

    G_VIEW_SIG_STATE *sig_state = (G_VIEW_SIG_STATE *)(void *)sig_pages[0].lParam;
    CHECK(sig_state != NULL && sig_state->hStore != NULL);
    void *found_cert = p_enum_certs(sig_state->hStore, NULL);
    CHECK(found_cert != NULL);
    CHECK(p_cert_free(found_cert));

    g_cb_calls = 0;
    fn_psp_callback sig_cb = (fn_psp_callback)(void *)sig_pages[0].pfnCallback;
    CHECK(sig_cb(fake_hwnd, G_PSPCB_RELEASE, &sig_pages[0]) == 1u);
    CHECK(g_cb_calls == 1 && g_cb_last_data == (uintptr_t)0x55667788u);
    CHECK(p_free_sig_w(sig_pages, sig_count));
    CHECK(LocalSize(sig_pages) == 0u);

    /* Choice == 2 (HCRYPTMSG) + ANSI szFileName via CryptUIGetViewSignaturesPagesA. */
    void *h_msg = p_msg_open(
        G_X509_ASN_ENCODING | G_PKCS_7_ASN_ENCODING, 0u, 0u, 0u, NULL, NULL);
    CHECK(h_msg != NULL);
    CHECK(p_msg_update(h_msg, p7_buf, p7_blob.cbData, TRUE));

    G_VIEW_SIG_STRUCT sinfo_a;
    memset(&sinfo_a, 0, sizeof(sinfo_a));
    sinfo_a.dwSize = (DWORD)sizeof(sinfo_a);
    sinfo_a.choice = 2u;
    sinfo_a.choiceWord0 = (uintptr_t)h_msg;
    sinfo_a.szFileName = (uintptr_t)"guest_signed.exe";
    G_PROPSHEETPAGE *sig_pages_a = NULL;
    DWORD sig_count_a = 0u;
    CHECK(p_get_sig_a(&sinfo_a, &sig_pages_a, &sig_count_a));
    CHECK(sig_pages_a != NULL && sig_count_a == 1u);
    /* Caller closes original HCRYPTMSG immediately; duplicated handle survives until PSPCB_RELEASE. */
    CHECK(p_msg_close(h_msg));

    G_VIEW_SIG_STATE *sig_state_a = (G_VIEW_SIG_STATE *)(void *)sig_pages_a[0].lParam;
    CHECK(sig_state_a != NULL && sig_state_a->hStore != NULL && sig_state_a->pViewInfo != NULL);
    CHECK(sig_state_a->pViewInfo->szFileName != 0u);
    CHECK(wcscmp((LPCWSTR)(void *)sig_state_a->pViewInfo->szFileName, L"guest_signed.exe") == 0);
    void *found_msg_cert = p_enum_certs(sig_state_a->hStore, NULL);
    CHECK(found_msg_cert != NULL);
    CHECK(p_cert_free(found_msg_cert));

    fn_psp_callback sig_cb_a = (fn_psp_callback)(void *)sig_pages_a[0].pfnCallback;
    CHECK(sig_cb_a(NULL, G_PSPCB_RELEASE, &sig_pages_a[0]) == 1u);
    CHECK(p_free_sig_a(sig_pages_a, sig_count_a));
    CHECK(p_free_sig_a(NULL, 0u));

    /* Choice == 0 (file name wide). */
    G_VIEW_SIG_STRUCT sinfo_f;
    memset(&sinfo_f, 0, sizeof(sinfo_f));
    sinfo_f.dwSize = (DWORD)sizeof(sinfo_f);
    sinfo_f.choice = 0u;
    sinfo_f.szFileName = (uintptr_t)L"file_only.bin";
    G_PROPSHEETPAGE *sig_pages_f = NULL;
    DWORD sig_count_f = 0u;
    CHECK(p_get_sig_w(&sinfo_f, &sig_pages_f, &sig_count_f));
    CHECK(sig_pages_f != NULL && sig_count_f == 1u);
    G_VIEW_SIG_STATE *sig_state_f = (G_VIEW_SIG_STATE *)(void *)sig_pages_f[0].lParam;
    CHECK(sig_state_f != NULL && sig_state_f->hStore == NULL);
    ((fn_psp_callback)(void *)sig_pages_f[0].pfnCallback)(NULL, G_PSPCB_RELEASE, &sig_pages_f[0]);
    CHECK(p_free_sig_w(sig_pages_f, sig_count_f));

    /* Negative tests for CryptUIGetViewSignaturesPagesW/A. */
    CHECK(!p_get_sig_w(&short_sz, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    G_VIEW_SIG_STRUCT bad_sinfo;
    memset(&bad_sinfo, 0, sizeof(bad_sinfo));
    bad_sinfo.dwSize = (DWORD)sizeof(bad_sinfo);
    bad_sinfo.choice = 9u;
    CHECK(!p_get_sig_w(&bad_sinfo, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    bad_sinfo.choice = 0u;
    bad_sinfo.szFileName = (uintptr_t)0x1000u;
    CHECK(!p_get_sig_w(&bad_sinfo, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    bad_sinfo.szFileName = 0u;
    bad_sinfo.choice = 1u;
    bad_sinfo.choiceWord0 = 16u;
    bad_sinfo.choiceWord1 = 0u;
    CHECK(!p_get_sig_w(&bad_sinfo, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    bad_sinfo.choice = 2u;
    bad_sinfo.choiceWord0 = (uintptr_t)0x99999999u;
    CHECK(!p_get_sig_w(&bad_sinfo, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);

    bad_sinfo.choice = 0u;
    bad_sinfo.choiceWord0 = 0u;
    bad_sinfo.pfnPropSheetCallback = (uintptr_t)&stack_nonexec;
    CHECK(!p_get_sig_w(&bad_sinfo, &bad_pages, &bad_count));
    CHECK(GetLastError() == G_E_INVALIDARG);

    /* =========================================================================
     * 3. CryptUIDlgFreeCAContext
     * ========================================================================= */
    CHECK(p_free_ca(NULL));

    G_CA_CONTEXT *ca = (G_CA_CONTEXT *)LocalAlloc(LPTR, sizeof(G_CA_CONTEXT));
    LPWSTR ca_name = (LPWSTR)LocalAlloc(LPTR, 32u);
    LPWSTR ca_mach = (LPWSTR)LocalAlloc(LPTR, 32u);
    CHECK(ca != NULL && ca_name != NULL && ca_mach != NULL);
    wcscpy(ca_name, L"TestCA");
    wcscpy(ca_mach, L"ca.local");
    ca->dwSize = 0u; /* matches retail CryptUIDlgSelectCA output */
    ca->pwszCAName = ca_name;
    ca->pwszCAMachineName = ca_mach;

    SetLastError(0u);
    CHECK(p_free_ca(ca));
    CHECK(GetLastError() == 0u);
    CHECK(LocalSize(ca) == 0u && LocalSize(ca_name) == 0u && LocalSize(ca_mach) == 0u);

    G_CA_CONTEXT *ca_empty = (G_CA_CONTEXT *)LocalAlloc(LPTR, sizeof(G_CA_CONTEXT));
    CHECK(ca_empty != NULL);
    CHECK(p_free_ca(ca_empty));
    CHECK(LocalSize(ca_empty) == 0u);

    CHECK(!p_free_ca((const void *)(uintptr_t)0x1000u));
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    CHECK(p_close_store(store, 0u));
    CHECK(p_cert_free(cert));
    CHECK(FreeLibrary(cryptui));
    CHECK(FreeLibrary(comctl32));
    CHECK(FreeLibrary(crypt32));
    puts("PASS zero_cryptui_retail");
    return 0;
}
