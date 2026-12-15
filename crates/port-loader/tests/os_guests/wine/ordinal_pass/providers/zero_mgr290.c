// Dynamic Win64 guest test for cryptui.dll!CryptUIStartCertMgr and
// cryptui.dll!ACUIProviderInvokeUI (mgr290).
//
// Exercises:
//   - Named and Wine 12 ordinal resolution in builtin cryptui.dll:
//       * ACUIProviderInvokeUI  (#1)
//       * CryptUIStartCertMgr   (#29)
//   - Verified Win64 ABI layouts for 64-byte (0x40) ACUI_INVOKE_INFO,
//     SPC_SP_OPUS_INFO, SPC_LINK, and WinTrust CRYPT_PROVIDER_DATA
//   - CryptUIStartCertMgr:
//       * headless refusal with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459)
//       * genuine modal Certificate Manager dialog (controls 0x0457..0x0461,
//         IDCANCEL=2) over local Current User stores ("My", "AddressBook", ...)
//       * real crypt32 producer (CertAddEncodedCertificateToSystemStoreW +
//         CERT_FRIENDLY_NAME_PROP_ID + CertOpenStore/CertAddCertificateContextToStore)
//       * inspecting list entries, View detail text, switching store tabs,
//         removing a cert from "My" via Remove button (0x045D), and verifying
//         persistent deletion in "My" while "AddressBook" retains its cert
//   - ACUIProviderInvokeUI:
//       * negative, 0x4000 PAGE_NOACCESS guard-page, invalid HWND, invalid COM
//         vtable, and headless refusal (0x800705B3 / 1459) cases
//       * real WinVerifyTrust(WTD_CHOICE_BLOB, WTD_STATEACTION_VERIFY) ->
//         WTHelperProvDataFromStateData producer
//       * Verified UI (hrInvokeReason == 0): owner disable/re-enable, Always
//         Trust (0x2908) + IDYES invoking guest COM IPersonalTrustDB, Never
//         Trust (0x2909) + IDNO invoking guest COM IDisallowedTrustDB
//       * Unverified UI: overridable CERT_E_UNTRUSTEDROOT (IDYES visible ->
//         S_OK, IDNO -> TRUST_E_SUBJECT_NOT_TRUSTED) vs non-overridable
//         TRUST_E_BAD_DIGEST (IDYES hidden/disabled/rejected)
//       * odd (+1) unaligned ACUI_INVOKE_INFO + exact-fit alt display path
//         ending at guard page + GetDesktopWindow() + WM_CLOSE
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_S_OK                                   ((HRESULT)0)
#define G_E_NOINTERFACE                          ((HRESULT)0x80004002u)
#define G_E_INVALIDARG                           ((HRESULT)0x80070057u)
#define G_HR_INVALID_WINDOW_HANDLE               ((HRESULT)0x80070578u)
#define G_HR_REQUIRES_INTERACTIVE_WINSTATION     ((HRESULT)0x800705B3u)
#define G_TRUST_E_SUBJECT_NOT_TRUSTED            ((HRESULT)0x800B0004u)
#define G_CERT_E_UNTRUSTEDROOT                   ((HRESULT)0x800B0109u)
#define G_TRUST_E_BAD_DIGEST                     ((HRESULT)0x80096010u)

#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_X509_ASN_ENCODING                      0x00000001u
#define G_PKCS_7_ASN_ENCODING                    0x00010000u
#define G_CERT_STORE_PROV_SYSTEM_W               ((LPCSTR)(uintptr_t)10)
#define G_CERT_SYSTEM_STORE_CURRENT_USER         0x00010000u
#define G_CERT_STORE_ADD_REPLACE_EXISTING        3u
#define G_CERT_FRIENDLY_NAME_PROP_ID             11u
#define G_CERT_NAME_SIMPLE_DISPLAY_TYPE          4u

#define G_WTD_CHOICE_BLOB                        3u
#define G_WTD_STATEACTION_VERIFY                 1u
#define G_WTD_STATEACTION_CLOSE                  2u

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_WINDOWPOSCHANGED                    0x0047u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u

#define G_CB_GETCOUNT                            0x0146u
#define G_CB_SETCURSEL                           0x014Eu
#define G_CBN_SELCHANGE                          1u

#define G_LB_SETCURSEL                           0x0186u
#define G_LB_GETTEXT                             0x0189u
#define G_LB_GETTEXTLEN                          0x018Au
#define G_LB_GETCOUNT                            0x018Bu
#define G_LBN_SELCHANGE                          1u

#define G_IDC_CERTMGR_LIST                       0x0457
#define G_IDC_CERTMGR_PURPOSE                    0x0458
#define G_IDC_CERTMGR_STORE_TAB                  0x0459
#define G_IDC_CERTMGR_VIEW                       0x045C
#define G_IDC_CERTMGR_REMOVE                     0x045D
#define G_IDC_CERTMGR_DETAIL                     0x0461

#define G_IDC_ACUI_MORE_INFO                     0x2907
#define G_IDC_ACUI_ALWAYS_TRUST                  0x2908
#define G_IDC_ACUI_NEVER_TRUST                   0x2909
#define G_IDC_ACUI_PROGRAM                       0x290D
#define G_IDC_ACUI_PUBLISHER                     0x290F
#define G_IDC_ACUI_REASON                        0x2912

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

typedef struct {
    DWORD       cbData;
    DWORD       _pad0;
    const BYTE *pbData;
} G_DATA_BLOB;

typedef struct {
    DWORD   dwLinkChoice;
    DWORD   _pad0;
    LPCWSTR pwszUrl;
} G_SPC_LINK;

typedef struct {
    LPCWSTR          pwszProgramName;
    const G_SPC_LINK *pMoreInfo;
    const G_SPC_LINK *pPublisherInfo;
} G_SPC_SP_OPUS_INFO;

typedef struct {
    DWORD       cbSize;
    DWORD       _pad0;
    HWND        hDisplay;
    const void *pProvData;
    const void *pOpusInfo;
    LPCWSTR     pwcsAltDisplayName;
    HRESULT     hrInvokeReason;
    DWORD       _pad1;
    void       *pPersonalTrustDB;
    void       *pDisallowedDB;
} G_ACUI_INVOKE_INFO;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");
_Static_assert(sizeof(G_DATA_BLOB) == 16, "DATA_BLOB size");
_Static_assert(sizeof(G_SPC_LINK) == 0x10, "SPC_LINK size");
_Static_assert(sizeof(G_SPC_SP_OPUS_INFO) == 0x18, "SPC_SP_OPUS_INFO size");
_Static_assert(sizeof(G_ACUI_INVOKE_INFO) == 0x40, "ACUI_INVOKE_INFO size");
_Static_assert(offsetof(G_ACUI_INVOKE_INFO, hDisplay) == 0x08, "ACUI.hDisplay");
_Static_assert(offsetof(G_ACUI_INVOKE_INFO, pProvData) == 0x10, "ACUI.pProvData");
_Static_assert(offsetof(G_ACUI_INVOKE_INFO, pOpusInfo) == 0x18, "ACUI.pOpusInfo");
_Static_assert(offsetof(G_ACUI_INVOKE_INFO, pwcsAltDisplayName) == 0x20, "ACUI.pwcsAltDisplayName");
_Static_assert(offsetof(G_ACUI_INVOKE_INFO, hrInvokeReason) == 0x28, "ACUI.hrInvokeReason");
_Static_assert(offsetof(G_ACUI_INVOKE_INFO, pPersonalTrustDB) == 0x30, "ACUI.pPersonalTrustDB");
_Static_assert(offsetof(G_ACUI_INVOKE_INFO, pDisallowedDB) == 0x38, "ACUI.pDisallowedDB");

/* Target cryptui.dll API signatures */
typedef BOOL    (WINAPI *fn_CryptUIStartCertMgr)(void);
typedef HRESULT (WINAPI *fn_ACUIProviderInvokeUI)(const void *);

/* Helper API signatures */
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef HWND    (WINAPI *fn_GetDesktopWindow)(void);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);

typedef void *(WINAPI *fn_CertOpenStore)(LPCSTR, DWORD, uintptr_t, DWORD, const void *);
typedef BOOL  (WINAPI *fn_CertCloseStore)(void *, DWORD);
typedef void *(WINAPI *fn_CertCreateCertificateContext)(DWORD, const BYTE *, DWORD);
typedef void *(WINAPI *fn_CertDuplicateCertificateContext)(const void *);
typedef BOOL  (WINAPI *fn_CertFreeCertificateContext)(const void *);
typedef BOOL  (WINAPI *fn_CertAddCertificateContextToStore)(void *, const void *, DWORD, void **);
typedef BOOL  (WINAPI *fn_CertAddEncodedCertificateToSystemStoreW)(LPCWSTR, const BYTE *, DWORD);
typedef void *(WINAPI *fn_CertEnumCertificatesInStore)(void *, void *);
typedef BOOL  (WINAPI *fn_CertDeleteCertificateFromStore)(void *);
typedef BOOL  (WINAPI *fn_CertSetCertificateContextProperty)(const void *, DWORD, DWORD, const void *);
typedef DWORD (WINAPI *fn_CertGetNameStringW)(const void *, DWORD, DWORD, void *, LPWSTR, DWORD);

typedef LONG  (WINAPI *fn_WinVerifyTrust)(HWND, const BYTE *, void *);
typedef void *(WINAPI *fn_WTHelperProvDataFromStateData)(HANDLE);

static fn_CallNextHookEx     g_CallNextHookEx     = NULL;
static fn_GetDlgItem         g_GetDlgItem         = NULL;
static fn_GetWindowTextW     g_GetWindowTextW     = NULL;
static fn_SendMessageW       g_SendMessageW       = NULL;
static fn_PostMessageW       g_PostMessageW       = NULL;
static fn_IsWindowEnabled    g_IsWindowEnabled    = NULL;
static fn_IsWindowVisible    g_IsWindowVisible    = NULL;
static fn_CertGetNameStringW g_CertGetNameStringW = NULL;

/* Retail GUIDs queried by ACUIProviderInvokeUI */
static const BYTE G_IID_IPERSONAL_TRUST_DB[16] = {
    0x31, 0xB2, 0x01, 0x40, 0x76, 0x8D, 0xCF, 0x11, 0xAE, 0xCE, 0x00, 0xAA, 0x00, 0x6C, 0x37, 0x06
};
static const BYTE G_IID_IDISALLOWED_TRUST_DB[16] = {
    0x32, 0xB2, 0x01, 0x40, 0x76, 0x8D, 0xCF, 0x11, 0xAE, 0xCE, 0x00, 0xAA, 0x00, 0x6C, 0x37, 0x06
};
static const BYTE G_WINTRUST_ACTION_GENERIC_VERIFY_V2[16] = {
    0x6B, 0xC5, 0xAA, 0x00, 0x44, 0xCD, 0xD0, 0x11, 0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE
};

/* Real OpenSSL CMS/PKCS#7 SignedData (CN=PortFactory PFX Test, O=PortFactory). */
static const BYTE G_PKCS7_SIGNED_DER[] = {
    0x30, 0x82, 0x04, 0x7F, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02, 0xA0,
    0x82, 0x04, 0x70, 0x30, 0x82, 0x04, 0x6C, 0x02, 0x01, 0x01, 0x31, 0x0D, 0x30, 0x0B, 0x06, 0x09,
    0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x30, 0x28, 0x06, 0x09, 0x2A, 0x86, 0x48,
    0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01, 0xA0, 0x1B, 0x04, 0x19, 0x48, 0x65, 0x6C, 0x6C, 0x6F, 0x20,
    0x50, 0x4B, 0x43, 0x53, 0x37, 0x20, 0x53, 0x69, 0x67, 0x6E, 0x65, 0x64, 0x20, 0x57, 0x6F, 0x72,
    0x6C, 0x64, 0x21, 0xA0, 0x82, 0x02, 0x4C, 0x30, 0x82, 0x02, 0x48, 0x30, 0x82, 0x01, 0xB1, 0xA0,
    0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x24, 0x4B, 0x18, 0xF1, 0x6A, 0x5D, 0x07, 0x3D, 0x02, 0x15,
    0x36, 0xE6, 0xEA, 0x7B, 0x34, 0x94, 0x4C, 0x87, 0xCC, 0x14, 0x30, 0x0D, 0x06, 0x09, 0x2A, 0x86,
    0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B, 0x05, 0x00, 0x30, 0x35, 0x31, 0x1D, 0x30, 0x1B, 0x06,
    0x03, 0x55, 0x04, 0x03, 0x0C, 0x14, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72,
    0x79, 0x20, 0x50, 0x46, 0x58, 0x20, 0x54, 0x65, 0x73, 0x74, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03,
    0x55, 0x04, 0x0A, 0x0C, 0x0B, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79,
    0x30, 0x20, 0x17, 0x0D, 0x32, 0x36, 0x31, 0x31, 0x32, 0x35, 0x30, 0x32, 0x31, 0x31, 0x34, 0x38,
    0x5A, 0x18, 0x0F, 0x32, 0x30, 0x38, 0x31, 0x30, 0x38, 0x32, 0x38, 0x30, 0x32, 0x31, 0x31, 0x34,
    0x38, 0x5A, 0x30, 0x35, 0x31, 0x1D, 0x30, 0x1B, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x14, 0x50,
    0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79, 0x20, 0x50, 0x46, 0x58, 0x20, 0x54,
    0x65, 0x73, 0x74, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55, 0x04, 0x0A, 0x0C, 0x0B, 0x50, 0x6F,
    0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79, 0x30, 0x81, 0x9F, 0x30, 0x0D, 0x06, 0x09,
    0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01, 0x05, 0x00, 0x03, 0x81, 0x8D, 0x00, 0x30,
    0x81, 0x89, 0x02, 0x81, 0x81, 0x00, 0xB5, 0x13, 0x97, 0x8C, 0xBC, 0xDF, 0x41, 0x86, 0xAD, 0x31,
    0x13, 0x76, 0x80, 0x64, 0x58, 0x13, 0xAA, 0x81, 0x4A, 0x61, 0x60, 0x70, 0x44, 0xA3, 0x44, 0x8C,
    0x8E, 0xC0, 0xF6, 0x6C, 0x60, 0x60, 0xBE, 0xB7, 0x67, 0xC0, 0xA7, 0x35, 0xD7, 0x66, 0xF0, 0x2D,
    0xD4, 0x5E, 0xEC, 0x1F, 0xC1, 0x63, 0x69, 0x66, 0xF9, 0x0E, 0x83, 0xB6, 0xED, 0xF9, 0x82, 0x07,
    0xE8, 0xCB, 0xE2, 0x73, 0xC5, 0x54, 0xE8, 0x71, 0xF7, 0xF9, 0x77, 0x23, 0x59, 0x4E, 0xBA, 0x69,
    0x77, 0x2C, 0xEA, 0x45, 0xD8, 0xCD, 0xFD, 0xF7, 0xED, 0x68, 0x0E, 0x30, 0x0C, 0x7B, 0xB4, 0x02,
    0xCF, 0xDD, 0x15, 0xB6, 0x62, 0x8B, 0x6A, 0xF1, 0xD9, 0x97, 0xFA, 0x51, 0xFA, 0x78, 0x62, 0x95,
    0xCF, 0x84, 0x5A, 0xC9, 0xF0, 0x23, 0x1F, 0xBE, 0xA7, 0x40, 0xF8, 0x16, 0x15, 0x5E, 0xB5, 0x7C,
    0x99, 0x74, 0x78, 0xEA, 0x37, 0x03, 0x02, 0x03, 0x01, 0x00, 0x01, 0xA3, 0x53, 0x30, 0x51, 0x30,
    0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14, 0x0B, 0xAE, 0xBF, 0x0D, 0x46, 0x24,
    0xBA, 0x17, 0x2A, 0x55, 0x73, 0x63, 0x4B, 0x53, 0x75, 0xCF, 0xE5, 0x2A, 0x13, 0x1B, 0x30, 0x1F,
    0x06, 0x03, 0x55, 0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14, 0x0B, 0xAE, 0xBF, 0x0D, 0x46,
    0x24, 0xBA, 0x17, 0x2A, 0x55, 0x73, 0x63, 0x4B, 0x53, 0x75, 0xCF, 0xE5, 0x2A, 0x13, 0x1B, 0x30,
    0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x01, 0x01, 0xFF, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xFF,
    0x30, 0x0D, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B, 0x05, 0x00, 0x03,
    0x81, 0x81, 0x00, 0x62, 0x93, 0x69, 0xB4, 0xD8, 0x58, 0x21, 0xD2, 0xD4, 0x43, 0x0F, 0xB9, 0x59,
    0xC7, 0x5D, 0x1B, 0xC3, 0x00, 0xCC, 0xC6, 0x22, 0xD2, 0xD6, 0x67, 0x17, 0x3D, 0xAD, 0x7C, 0x1A,
    0x9D, 0x3F, 0x77, 0x44, 0xDF, 0x6C, 0xCF, 0xAC, 0xD6, 0x25, 0xC1, 0x41, 0xC8, 0x5B, 0x06, 0x9E,
    0xF9, 0xDA, 0x2D, 0x4C, 0x87, 0x73, 0x76, 0x26, 0x3E, 0xCD, 0x50, 0xC5, 0xE4, 0xED, 0x21, 0x74,
    0xE9, 0x93, 0xBF, 0x98, 0xDD, 0xB6, 0x5C, 0x6D, 0x2B, 0x09, 0x0A, 0x09, 0x80, 0x1B, 0x68, 0xD7,
    0xA7, 0xC4, 0x4B, 0x24, 0x7B, 0x59, 0x3D, 0x35, 0x5C, 0xAE, 0x14, 0x8B, 0x30, 0xCE, 0x90, 0x85,
    0x41, 0x90, 0x80, 0x2A, 0x0E, 0x97, 0xC2, 0xC1, 0xA8, 0x3A, 0xB0, 0xE3, 0x61, 0xF0, 0xC7, 0xB0,
    0xC8, 0x0D, 0x28, 0xB7, 0xFF, 0xCE, 0xB0, 0x0E, 0x7D, 0xE6, 0xDE, 0x8D, 0xD0, 0x23, 0x90, 0x75,
    0x8C, 0xD8, 0x92, 0x31, 0x82, 0x01, 0xDC, 0x30, 0x82, 0x01, 0xD8, 0x02, 0x01, 0x01, 0x30, 0x4D,
    0x30, 0x35, 0x31, 0x1D, 0x30, 0x1B, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x14, 0x50, 0x6F, 0x72,
    0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79, 0x20, 0x50, 0x46, 0x58, 0x20, 0x54, 0x65, 0x73,
    0x74, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55, 0x04, 0x0A, 0x0C, 0x0B, 0x50, 0x6F, 0x72, 0x74,
    0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79, 0x02, 0x14, 0x24, 0x4B, 0x18, 0xF1, 0x6A, 0x5D, 0x07,
    0x3D, 0x02, 0x15, 0x36, 0xE6, 0xEA, 0x7B, 0x34, 0x94, 0x4C, 0x87, 0xCC, 0x14, 0x30, 0x0B, 0x06,
    0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0xA0, 0x81, 0xE4, 0x30, 0x18, 0x06,
    0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x03, 0x31, 0x0B, 0x06, 0x09, 0x2A, 0x86,
    0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01, 0x30, 0x1C, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7,
    0x0D, 0x01, 0x09, 0x05, 0x31, 0x0F, 0x17, 0x0D, 0x32, 0x36, 0x31, 0x31, 0x32, 0x35, 0x30, 0x32,
    0x31, 0x31, 0x34, 0x38, 0x5A, 0x30, 0x2F, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01,
    0x09, 0x04, 0x31, 0x22, 0x04, 0x20, 0xFD, 0xAB, 0xF6, 0x4A, 0x52, 0x9D, 0xB0, 0xF7, 0x6A, 0xF2,
    0x77, 0xD0, 0xB6, 0xE7, 0x82, 0x77, 0xFB, 0xB0, 0x04, 0x6F, 0x4B, 0x2B, 0x47, 0x3A, 0x4D, 0x49,
    0xAF, 0xB8, 0xCB, 0x90, 0xB9, 0x9A, 0x30, 0x79, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D,
    0x01, 0x09, 0x0F, 0x31, 0x6C, 0x30, 0x6A, 0x30, 0x0B, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65,
    0x03, 0x04, 0x01, 0x2A, 0x30, 0x0B, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01,
    0x16, 0x30, 0x0B, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x02, 0x30, 0x0A,
    0x06, 0x08, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x03, 0x07, 0x30, 0x0E, 0x06, 0x08, 0x2A, 0x86,
    0x48, 0x86, 0xF7, 0x0D, 0x03, 0x02, 0x02, 0x02, 0x00, 0x80, 0x30, 0x0D, 0x06, 0x08, 0x2A, 0x86,
    0x48, 0x86, 0xF7, 0x0D, 0x03, 0x02, 0x02, 0x01, 0x40, 0x30, 0x07, 0x06, 0x05, 0x2B, 0x0E, 0x03,
    0x02, 0x07, 0x30, 0x0D, 0x06, 0x08, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x03, 0x02, 0x02, 0x01,
    0x28, 0x30, 0x0D, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01, 0x05, 0x00,
    0x04, 0x81, 0x80, 0x2E, 0x72, 0xC6, 0x8D, 0xB8, 0x8C, 0xFF, 0x74, 0x69, 0x75, 0x45, 0xD1, 0x06,
    0x2F, 0x1E, 0x02, 0x5C, 0x17, 0x9B, 0x56, 0x0C, 0x63, 0x05, 0x69, 0x7E, 0x5A, 0x7D, 0x20, 0xD9,
    0x2C, 0x79, 0x79, 0x71, 0x2D, 0x41, 0x79, 0xE9, 0x69, 0x95, 0x64, 0xBA, 0x4C, 0xFA, 0x14, 0x44,
    0x2C, 0x39, 0x41, 0x64, 0x9C, 0x96, 0x0B, 0x6E, 0x38, 0x48, 0xA0, 0x84, 0xB7, 0x8C, 0x8D, 0x3B,
    0xB9, 0xB8, 0xD4, 0x6C, 0x07, 0x53, 0xDE, 0xC8, 0x13, 0xF1, 0x2C, 0x92, 0x5A, 0xB2, 0x4E, 0x1B,
    0x93, 0xC0, 0x40, 0x5E, 0x78, 0xFF, 0x2D, 0x0E, 0x41, 0x1C, 0x5C, 0x1B, 0xC4, 0x95, 0x30, 0x00,
    0xC4, 0x60, 0xD3, 0x3F, 0x78, 0xF6, 0xB2, 0x79, 0x1F, 0x31, 0x73, 0x46, 0x9E, 0xE5, 0xD5, 0xED,
    0xF9, 0xC4, 0x64, 0xCD, 0x45, 0x1A, 0xDB, 0x9A, 0x84, 0xF4, 0x8A, 0xAE, 0xF9, 0x88, 0x95, 0xBC,
    0x2F, 0xED, 0x0A
};

/* Minimal DER builder for valid self-signed X.509 certificates. */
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

static DWORD build_der_cert(const char *cn, BYTE *out, DWORD cap) {
    static const BYTE oid_cn_body[] = { 0x55, 0x04, 0x03 };
    static const BYTE alg_body[] = {
        0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B, 0x05, 0x00
    };
    static const BYTE spki_body[] = {
        0x30, 0x0D, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01,
        0x05, 0x00, 0x03, 0x04, 0x00, 0x30, 0x01, 0x00
    };
    static const BYTE ver_val[] = { 0x02 };
    static const BYTE sig_val[] = { 0x00, 0xAA, 0xBB, 0xCC };
    BYTE oid_cn[16], val_cn[96], atv_raw[128], atv[140], rdn[152], name[164];
    BYTE alg[32], t1[32], t2[32], val_raw[64], validity[80], spki[48];
    BYTE ver_int[8], ver[16], ser_raw[16], ser[24];
    BYTE tbs_raw[512], tbs[540], sig[16], cert_raw[600];
    DWORD cn_len = (DWORD)strlen(cn);
    DWORD l_oid = der_wrap(0x06, oid_cn_body, (DWORD)sizeof(oid_cn_body), oid_cn, sizeof(oid_cn));
    DWORD l_val = der_wrap(0x0C, (const BYTE *)cn, cn_len, val_cn, sizeof(val_cn));
    memcpy(atv_raw, oid_cn, l_oid);
    memcpy(atv_raw + l_oid, val_cn, l_val);
    DWORD l_atv = der_wrap(0x30, atv_raw, l_oid + l_val, atv, sizeof(atv));
    DWORD l_rdn = der_wrap(0x31, atv, l_atv, rdn, sizeof(rdn));
    DWORD l_name = der_wrap(0x30, rdn, l_rdn, name, sizeof(name));
    DWORD l_alg = der_wrap(0x30, alg_body, (DWORD)sizeof(alg_body), alg, sizeof(alg));
    DWORD l_t1 = der_wrap(0x17, (const BYTE *)"240101000000Z", 13u, t1, sizeof(t1));
    DWORD l_t2 = der_wrap(0x17, (const BYTE *)"491231235959Z", 13u, t2, sizeof(t2));
    memcpy(val_raw, t1, l_t1);
    memcpy(val_raw + l_t1, t2, l_t2);
    DWORD l_validity = der_wrap(0x30, val_raw, l_t1 + l_t2, validity, sizeof(validity));
    DWORD l_spki = der_wrap(0x30, spki_body, (DWORD)sizeof(spki_body), spki, sizeof(spki));
    DWORD l_vi = der_wrap(0x02, ver_val, 1u, ver_int, sizeof(ver_int));
    DWORD l_ver = der_wrap(0xA0, ver_int, l_vi, ver, sizeof(ver));
    ser_raw[0] = 0x01;
    DWORD ser_copy = cn_len < 8u ? cn_len : 8u;
    memcpy(ser_raw + 1, cn, ser_copy);
    DWORD l_ser = der_wrap(0x02, ser_raw, 1u + ser_copy, ser, sizeof(ser));

    DWORD pos = 0u;
    memcpy(tbs_raw + pos, ver, l_ver); pos += l_ver;
    memcpy(tbs_raw + pos, ser, l_ser); pos += l_ser;
    memcpy(tbs_raw + pos, alg, l_alg); pos += l_alg;
    memcpy(tbs_raw + pos, name, l_name); pos += l_name;
    memcpy(tbs_raw + pos, validity, l_validity); pos += l_validity;
    memcpy(tbs_raw + pos, name, l_name); pos += l_name;
    memcpy(tbs_raw + pos, spki, l_spki); pos += l_spki;
    DWORD l_tbs = der_wrap(0x30, tbs_raw, pos, tbs, sizeof(tbs));
    DWORD l_sig = der_wrap(0x03, sig_val, (DWORD)sizeof(sig_val), sig, sizeof(sig));

    DWORD cpos = 0u;
    memcpy(cert_raw + cpos, tbs, l_tbs); cpos += l_tbs;
    memcpy(cert_raw + cpos, alg, l_alg); cpos += l_alg;
    memcpy(cert_raw + cpos, sig, l_sig); cpos += l_sig;
    return der_wrap(0x30, cert_raw, cpos, out, cap);
}

/* ---- Guest COM IPersonalTrustDB / IDisallowedTrustDB ---- */
typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const BYTE *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Slot3)(void *);
    HRESULT (WINAPI *AddCert)(void *, const void *);
} G_TRUST_DB_VTBL;

typedef struct {
    const G_TRUST_DB_VTBL *vtbl;
    const BYTE            *expected_iid;
    DWORD                  qi_calls;
    DWORD                  add_calls;
    DWORD                  rel_calls;
    WCHAR                  added_cn[128];
} G_TRUST_DB_OBJ;

static HRESULT WINAPI guest_db_qi(void *self, const BYTE *riid, void **ppv) {
    G_TRUST_DB_OBJ *obj = (G_TRUST_DB_OBJ *)self;
    obj->qi_calls++;
    if (riid && memcmp(riid, obj->expected_iid, 16) == 0) {
        *ppv = self;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}

static ULONG WINAPI guest_db_addref(void *self) {
    (void)self;
    return 2u;
}

static ULONG WINAPI guest_db_release(void *self) {
    G_TRUST_DB_OBJ *obj = (G_TRUST_DB_OBJ *)self;
    obj->rel_calls++;
    return 1u;
}

static HRESULT WINAPI guest_db_slot3(void *self) {
    (void)self;
    return G_S_OK;
}

static HRESULT WINAPI guest_db_add_cert(void *self, const void *pCert) {
    G_TRUST_DB_OBJ *obj = (G_TRUST_DB_OBJ *)self;
    obj->add_calls++;
    obj->added_cn[0] = 0;
    if (pCert && g_CertGetNameStringW) {
        g_CertGetNameStringW(pCert, G_CERT_NAME_SIMPLE_DISPLAY_TYPE, 0u, NULL, obj->added_cn, 127u);
    }
    return G_S_OK;
}

static const G_TRUST_DB_VTBL G_TRUST_DB_METHODS = {
    guest_db_qi,
    guest_db_addref,
    guest_db_release,
    guest_db_slot3,
    guest_db_add_cert
};

/* ---- Shared guest WH_CALLWNDPROC hook ---- */
enum {
    MODE_IDLE = 0,
    MODE_CERTMGR = 1,
    MODE_ACUI_ALWAYS_YES = 2,
    MODE_ACUI_NEVER_NO = 3,
    MODE_ACUI_YES = 4,
    MODE_ACUI_NO = 5,
    MODE_ACUI_TRY_YES_THEN_NO = 6,
    MODE_ACUI_CLOSE = 7
};

static volatile int  g_mode = MODE_IDLE;
static volatile BOOL g_fired = FALSE;
static HWND          g_owner_check = NULL;
static BOOL          g_owner_disabled = FALSE;

/* CertMgr captures */
static WCHAR g_cm_caption[128];
static int   g_cm_tabs = 0;
static int   g_cm_purposes = 0;
static BOOL  g_cm_found_my_before = FALSE;
static BOOL  g_cm_found_addr = FALSE;
static BOOL  g_cm_found_my_after = FALSE;
static WCHAR g_cm_detail[256];

/* ACUI captures */
static WCHAR g_acui_prog[256];
static WCHAR g_acui_pub[256];
static WCHAR g_acui_reason[256];
static WCHAR g_acui_more[256];
static BOOL  g_acui_yes_vis = FALSE;
static BOOL  g_acui_yes_en = FALSE;
static BOOL  g_acui_no_en_after = FALSE;
static BOOL  g_acui_yes_en_after = FALSE;

static void arm_mode(int mode, HWND owner_check) {
    g_fired = FALSE;
    g_owner_check = owner_check;
    g_owner_disabled = FALSE;
    g_cm_caption[0] = 0;
    g_cm_tabs = 0;
    g_cm_purposes = 0;
    g_cm_found_my_before = FALSE;
    g_cm_found_addr = FALSE;
    g_cm_found_my_after = FALSE;
    g_cm_detail[0] = 0;
    g_acui_prog[0] = 0;
    g_acui_pub[0] = 0;
    g_acui_reason[0] = 0;
    g_acui_more[0] = 0;
    g_acui_yes_vis = FALSE;
    g_acui_yes_en = FALSE;
    g_acui_no_en_after = FALSE;
    g_acui_yes_en_after = FALSE;
    g_mode = mode;
}

static LRESULT CALLBACK guest_ui_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_mode != MODE_IDLE && !g_fired) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        /* WM_SHOWWINDOW precedes the owner's WS_VISIBLE transition. */
        if (cwp->message == G_WM_WINDOWPOSCHANGED && g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            if (g_mode == MODE_CERTMGR) {
                HWND hlist = g_GetDlgItem(hdlg, G_IDC_CERTMGR_LIST);
                HWND htab = g_GetDlgItem(hdlg, G_IDC_CERTMGR_STORE_TAB);
                HWND hpurp = g_GetDlgItem(hdlg, G_IDC_CERTMGR_PURPOSE);
                if (hlist && htab && hpurp) {
                    g_fired = TRUE;
                    g_GetWindowTextW(hdlg, g_cm_caption, 127);
                    g_cm_tabs = (int)g_SendMessageW(htab, G_CB_GETCOUNT, 0, 0);
                    g_cm_purposes = (int)g_SendMessageW(hpurp, G_CB_GETCOUNT, 0, 0);

                    int n_my = (int)g_SendMessageW(hlist, G_LB_GETCOUNT, 0, 0);
                    int my_idx = -1;
                    for (int i = 0; i < n_my; i++) {
                        WCHAR row[256] = { 0 };
                        LRESULT len = g_SendMessageW(hlist, G_LB_GETTEXTLEN, (WPARAM)i, 0);
                        if (len > 0 && len < 255) {
                            g_SendMessageW(hlist, G_LB_GETTEXT, (WPARAM)i, (LPARAM)row);
                            if (wcsstr(row, L"Mgr290 Guest My") != NULL) {
                                g_cm_found_my_before = TRUE;
                                my_idx = i;
                            }
                        }
                    }
                    if (my_idx >= 0) {
                        g_SendMessageW(hlist, G_LB_SETCURSEL, (WPARAM)my_idx, 0);
                        HWND hview = g_GetDlgItem(hdlg, G_IDC_CERTMGR_VIEW);
                        if (hview) g_SendMessageW(hview, G_BM_CLICK, 0, 0);
                    }
                    HWND hdet = g_GetDlgItem(hdlg, G_IDC_CERTMGR_DETAIL);
                    if (hdet) g_GetWindowTextW(hdet, g_cm_detail, 255);

                    /* Switch to tab 1 ("Other People" -> "AddressBook"). */
                    WPARAM wp_tab = ((WPARAM)G_CBN_SELCHANGE << 16) | (WPARAM)G_IDC_CERTMGR_STORE_TAB;
                    g_SendMessageW(htab, G_CB_SETCURSEL, 1, 0);
                    g_SendMessageW(hdlg, G_WM_COMMAND, wp_tab, (LPARAM)htab);
                    int n_addr = (int)g_SendMessageW(hlist, G_LB_GETCOUNT, 0, 0);
                    for (int i = 0; i < n_addr; i++) {
                        WCHAR row[256] = { 0 };
                        LRESULT len = g_SendMessageW(hlist, G_LB_GETTEXTLEN, (WPARAM)i, 0);
                        if (len > 0 && len < 255) {
                            g_SendMessageW(hlist, G_LB_GETTEXT, (WPARAM)i, (LPARAM)row);
                            if (wcsstr(row, L"Mgr290 Guest Addr") != NULL) {
                                g_cm_found_addr = TRUE;
                            }
                        }
                    }

                    /* Switch back to tab 0 ("My") and remove "Mgr290 Guest My". */
                    g_SendMessageW(htab, G_CB_SETCURSEL, 0, 0);
                    g_SendMessageW(hdlg, G_WM_COMMAND, wp_tab, (LPARAM)htab);
                    int n_back = (int)g_SendMessageW(hlist, G_LB_GETCOUNT, 0, 0);
                    for (int i = 0; i < n_back; i++) {
                        WCHAR row[256] = { 0 };
                        LRESULT len = g_SendMessageW(hlist, G_LB_GETTEXTLEN, (WPARAM)i, 0);
                        if (len > 0 && len < 255) {
                            g_SendMessageW(hlist, G_LB_GETTEXT, (WPARAM)i, (LPARAM)row);
                            if (wcsstr(row, L"Mgr290 Guest My") != NULL) {
                                g_SendMessageW(hlist, G_LB_SETCURSEL, (WPARAM)i, 0);
                                WPARAM wp_sel = ((WPARAM)G_LBN_SELCHANGE << 16) | (WPARAM)G_IDC_CERTMGR_LIST;
                                g_SendMessageW(hdlg, G_WM_COMMAND, wp_sel, (LPARAM)hlist);
                                HWND hrem = g_GetDlgItem(hdlg, G_IDC_CERTMGR_REMOVE);
                                if (hrem) g_SendMessageW(hrem, G_BM_CLICK, 0, 0);
                                break;
                            }
                        }
                    }

                    int n_after = (int)g_SendMessageW(hlist, G_LB_GETCOUNT, 0, 0);
                    for (int i = 0; i < n_after; i++) {
                        WCHAR row[256] = { 0 };
                        LRESULT len = g_SendMessageW(hlist, G_LB_GETTEXTLEN, (WPARAM)i, 0);
                        if (len > 0 && len < 255) {
                            g_SendMessageW(hlist, G_LB_GETTEXT, (WPARAM)i, (LPARAM)row);
                            if (wcsstr(row, L"Mgr290 Guest My") != NULL) {
                                g_cm_found_my_after = TRUE;
                            }
                        }
                    }

                    HWND hclose = g_GetDlgItem(hdlg, IDCANCEL);
                    if (hclose) g_PostMessageW(hclose, G_BM_CLICK, 0, 0);
                }
            } else {
                HWND hprog = g_GetDlgItem(hdlg, G_IDC_ACUI_PROGRAM);
                if (hprog) {
                    g_fired = TRUE;
                    g_GetWindowTextW(hprog, g_acui_prog, 255);
                    HWND hpub = g_GetDlgItem(hdlg, G_IDC_ACUI_PUBLISHER);
                    HWND hrea = g_GetDlgItem(hdlg, G_IDC_ACUI_REASON);
                    HWND hmor = g_GetDlgItem(hdlg, G_IDC_ACUI_MORE_INFO);
                    if (hpub) g_GetWindowTextW(hpub, g_acui_pub, 255);
                    if (hrea) g_GetWindowTextW(hrea, g_acui_reason, 255);
                    if (hmor) g_GetWindowTextW(hmor, g_acui_more, 255);
                    HWND hyes = g_GetDlgItem(hdlg, IDYES);
                    HWND hno = g_GetDlgItem(hdlg, IDNO);
                    g_acui_yes_vis = (hyes != NULL && g_IsWindowVisible(hyes));
                    g_acui_yes_en = (hyes != NULL && g_IsWindowEnabled(hyes));
                    if (g_owner_check) {
                        g_owner_disabled = !g_IsWindowEnabled(g_owner_check);
                    }

                    if (g_mode == MODE_ACUI_ALWAYS_YES) {
                        HWND halw = g_GetDlgItem(hdlg, G_IDC_ACUI_ALWAYS_TRUST);
                        g_SendMessageW(halw, G_BM_CLICK, 0, 0);
                        g_acui_no_en_after = (hno != NULL && g_IsWindowEnabled(hno));
                        g_acui_yes_en_after = (hyes != NULL && g_IsWindowEnabled(hyes));
                        if (hyes) g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                    } else if (g_mode == MODE_ACUI_NEVER_NO) {
                        HWND hnev = g_GetDlgItem(hdlg, G_IDC_ACUI_NEVER_TRUST);
                        g_SendMessageW(hnev, G_BM_CLICK, 0, 0);
                        g_acui_no_en_after = (hno != NULL && g_IsWindowEnabled(hno));
                        g_acui_yes_en_after = (hyes != NULL && g_IsWindowEnabled(hyes));
                        if (hno) g_PostMessageW(hno, G_BM_CLICK, 0, 0);
                    } else if (g_mode == MODE_ACUI_YES) {
                        if (hyes) g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                    } else if (g_mode == MODE_ACUI_NO) {
                        if (hno) g_PostMessageW(hno, G_BM_CLICK, 0, 0);
                    } else if (g_mode == MODE_ACUI_TRY_YES_THEN_NO) {
                        g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDYES, 0);
                        if (hno) g_PostMessageW(hno, G_BM_CLICK, 0, 0);
                    } else if (g_mode == MODE_ACUI_CLOSE) {
                        g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                    }
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

static int count_store_cn(
    fn_CertOpenStore pOpen,
    fn_CertEnumCertificatesInStore pEnum,
    fn_CertCloseStore pClose,
    LPCWSTR store_name,
    LPCWSTR target_cn
) {
    void *st = pOpen(
        G_CERT_STORE_PROV_SYSTEM_W,
        G_X509_ASN_ENCODING | G_PKCS_7_ASN_ENCODING,
        0,
        G_CERT_SYSTEM_STORE_CURRENT_USER,
        store_name
    );
    if (!st) return -1;
    int count = 0;
    void *prev = NULL;
    while ((prev = pEnum(st, prev)) != NULL) {
        WCHAR cn[128] = { 0 };
        g_CertGetNameStringW(prev, G_CERT_NAME_SIMPLE_DISPLAY_TYPE, 0u, NULL, cn, 127u);
        if (wcscmp(cn, target_cn) == 0) count++;
    }
    pClose(st, 0u);
    return count;
}

static void purge_store_cn(
    fn_CertOpenStore pOpen,
    fn_CertEnumCertificatesInStore pEnum,
    fn_CertDuplicateCertificateContext pDup,
    fn_CertDeleteCertificateFromStore pDel,
    fn_CertCloseStore pClose,
    LPCWSTR store_name,
    LPCWSTR target_cn
) {
    void *st = pOpen(
        G_CERT_STORE_PROV_SYSTEM_W,
        G_X509_ASN_ENCODING | G_PKCS_7_ASN_ENCODING,
        0,
        G_CERT_SYSTEM_STORE_CURRENT_USER,
        store_name
    );
    if (!st) return;
    void *matches[16];
    int n = 0;
    void *prev = NULL;
    while ((prev = pEnum(st, prev)) != NULL) {
        WCHAR cn[128] = { 0 };
        g_CertGetNameStringW(prev, G_CERT_NAME_SIMPLE_DISPLAY_TYPE, 0u, NULL, cn, 127u);
        if (wcscmp(cn, target_cn) == 0 && n < 16) {
            matches[n++] = pDup(prev);
        }
    }
    for (int i = 0; i < n; i++) {
        pDel(matches[i]);
    }
    pClose(st, 0u);
}

int main(void) {
    HMODULE k32     = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32     = LoadLibraryW(L"user32.dll");
    HMODULE crypt32 = LoadLibraryW(L"crypt32.dll");
    HMODULE wtrust  = LoadLibraryW(L"wintrust.dll");
    HMODULE cryptui = LoadLibraryW(L"cryptui.dll");
    CHECK(k32 && u32 && crypt32 && wtrust && cryptui);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(crypt32)
          && is_port_builtin(wtrust) && is_port_builtin(cryptui));

    /* Resolve by name AND Wine 12 ordinals (#1 ACUIProviderInvokeUI, #29 CryptUIStartCertMgr). */
    GET(cryptui, fn_ACUIProviderInvokeUI, ACUIProviderInvokeUI);
    GET(cryptui, fn_CryptUIStartCertMgr, CryptUIStartCertMgr);
    CHECK((void *)pACUIProviderInvokeUI == (void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(1)));
    CHECK((void *)pCryptUIStartCertMgr == (void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(29)));

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_IsWindowVisible, IsWindowVisible);
    GET(u32, fn_GetDesktopWindow, GetDesktopWindow);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);

    GET(crypt32, fn_CertOpenStore, CertOpenStore);
    GET(crypt32, fn_CertCloseStore, CertCloseStore);
    GET(crypt32, fn_CertCreateCertificateContext, CertCreateCertificateContext);
    GET(crypt32, fn_CertDuplicateCertificateContext, CertDuplicateCertificateContext);
    GET(crypt32, fn_CertFreeCertificateContext, CertFreeCertificateContext);
    GET(crypt32, fn_CertAddCertificateContextToStore, CertAddCertificateContextToStore);
    GET(crypt32, fn_CertAddEncodedCertificateToSystemStoreW, CertAddEncodedCertificateToSystemStoreW);
    GET(crypt32, fn_CertEnumCertificatesInStore, CertEnumCertificatesInStore);
    GET(crypt32, fn_CertDeleteCertificateFromStore, CertDeleteCertificateFromStore);
    GET(crypt32, fn_CertSetCertificateContextProperty, CertSetCertificateContextProperty);
    GET(crypt32, fn_CertGetNameStringW, CertGetNameStringW);

    GET(wtrust, fn_WinVerifyTrust, WinVerifyTrust);
    GET(wtrust, fn_WTHelperProvDataFromStateData, WTHelperProvDataFromStateData);

    g_CallNextHookEx     = pCallNextHookEx;
    g_GetDlgItem         = pGetDlgItem;
    g_GetWindowTextW     = pGetWindowTextW;
    g_SendMessageW       = pSendMessageW;
    g_PostMessageW       = pPostMessageW;
    g_IsWindowEnabled    = pIsWindowEnabled;
    g_IsWindowVisible    = pIsWindowVisible;
    g_CertGetNameStringW = pCertGetNameStringW;

    /* --------------------------------------------------------------------- */
    /* 1. Guard-page, negative, and headless-refusal checks                  */
    /* --------------------------------------------------------------------- */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    /* CryptUIStartCertMgr headless without hook must fail honestly with 1459. */
    SetLastError(0u);
    CHECK(pCryptUIStartCertMgr() == FALSE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* ACUIProviderInvokeUI negative and guard-page checks. */
    CHECK(pACUIProviderInvokeUI(NULL) == G_E_INVALIDARG);
    CHECK(pACUIProviderInvokeUI(guard) == G_E_INVALIDARG);

    DWORD *short_sz = (DWORD *)(void *)(guard - 4);
    *short_sz = 0x38u;
    CHECK(pACUIProviderInvokeUI(short_sz) == G_E_INVALIDARG);

    DWORD *trunc_sz = (DWORD *)(void *)(guard - 0x20);
    *trunc_sz = 0x40u;
    CHECK(pACUIProviderInvokeUI(trunc_sz) == G_E_INVALIDARG);

    G_ACUI_INVOKE_INFO info;
    memset(&info, 0, sizeof(info));
    info.cbSize = (DWORD)sizeof(info);
    info.hDisplay = (HWND)(uintptr_t)0xDEADBEEFu;
    CHECK(pACUIProviderInvokeUI(&info) == G_HR_INVALID_WINDOW_HANDLE);

    info.hDisplay = NULL;
    info.pwcsAltDisplayName = (LPCWSTR)(void *)guard;
    CHECK(pACUIProviderInvokeUI(&info) == G_E_INVALIDARG);

    WCHAR *unterm = (WCHAR *)(void *)(guard - 6);
    unterm[0] = L'A'; unterm[1] = L'B'; unterm[2] = L'C';
    info.pwcsAltDisplayName = unterm;
    CHECK(pACUIProviderInvokeUI(&info) == G_E_INVALIDARG);

    info.pwcsAltDisplayName = NULL;
    info.pOpusInfo = guard;
    CHECK(pACUIProviderInvokeUI(&info) == G_E_INVALIDARG);

    info.pOpusInfo = NULL;
    info.pProvData = guard;
    CHECK(pACUIProviderInvokeUI(&info) == G_E_INVALIDARG);

    info.pProvData = NULL;
    uintptr_t bad_vtbl[5] = { 0x1234u, 0x1234u, 0x1234u, 0x1234u, 0x1234u };
    void *bad_obj = (void *)bad_vtbl;
    info.pPersonalTrustDB = &bad_obj;
    CHECK(pACUIProviderInvokeUI(&info) == G_E_INVALIDARG);

    /* ACUIProviderInvokeUI headless without hook refuses honestly with 0x800705B3. */
    info.pPersonalTrustDB = NULL;
    SetLastError(0u);
    CHECK(pACUIProviderInvokeUI(&info) == G_HR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* --------------------------------------------------------------------- */
    /* 2. CryptUIStartCertMgr modal local-store management positive path     */
    /* --------------------------------------------------------------------- */
    purge_store_cn(
        pCertOpenStore, pCertEnumCertificatesInStore, pCertDuplicateCertificateContext,
        pCertDeleteCertificateFromStore, pCertCloseStore, L"My", L"Mgr290 Guest My"
    );
    purge_store_cn(
        pCertOpenStore, pCertEnumCertificatesInStore, pCertDuplicateCertificateContext,
        pCertDeleteCertificateFromStore, pCertCloseStore, L"AddressBook", L"Mgr290 Guest Addr"
    );

    BYTE der_my[640], der_addr[640];
    DWORD der_my_len = build_der_cert("Mgr290 Guest My", der_my, sizeof(der_my));
    DWORD der_addr_len = build_der_cert("Mgr290 Guest Addr", der_addr, sizeof(der_addr));
    CHECK(der_my_len > 0u && der_addr_len > 0u);

    CHECK(pCertAddEncodedCertificateToSystemStoreW(L"My", der_my, der_my_len));
    void *st_my = pCertOpenStore(
        G_CERT_STORE_PROV_SYSTEM_W, G_X509_ASN_ENCODING | G_PKCS_7_ASN_ENCODING,
        0, G_CERT_SYSTEM_STORE_CURRENT_USER, L"My"
    );
    CHECK(st_my != NULL);
    void *prev = NULL;
    while ((prev = pCertEnumCertificatesInStore(st_my, prev)) != NULL) {
        WCHAR cn[128] = { 0 };
        pCertGetNameStringW(prev, G_CERT_NAME_SIMPLE_DISPLAY_TYPE, 0u, NULL, cn, 127u);
        if (wcscmp(cn, L"Mgr290 Guest My") == 0) {
            const WCHAR friendly[] = L"GuestFriendly290";
            G_DATA_BLOB fblob = { (DWORD)sizeof(friendly), 0u, (const BYTE *)friendly };
            CHECK(pCertSetCertificateContextProperty(prev, G_CERT_FRIENDLY_NAME_PROP_ID, 0u, &fblob));
        }
    }
    CHECK(pCertCloseStore(st_my, 0u));

    void *st_addr = pCertOpenStore(
        G_CERT_STORE_PROV_SYSTEM_W, G_X509_ASN_ENCODING | G_PKCS_7_ASN_ENCODING,
        0, G_CERT_SYSTEM_STORE_CURRENT_USER, L"AddressBook"
    );
    CHECK(st_addr != NULL);
    void *ctx_addr = pCertCreateCertificateContext(G_X509_ASN_ENCODING, der_addr, der_addr_len);
    CHECK(ctx_addr != NULL);
    CHECK(pCertAddCertificateContextToStore(st_addr, ctx_addr, G_CERT_STORE_ADD_REPLACE_EXISTING, NULL));
    CHECK(pCertFreeCertificateContext(ctx_addr));
    CHECK(pCertCloseStore(st_addr, 0u));

    CHECK(count_store_cn(pCertOpenStore, pCertEnumCertificatesInStore, pCertCloseStore, L"My", L"Mgr290 Guest My") == 1);
    CHECK(count_store_cn(pCertOpenStore, pCertEnumCertificatesInStore, pCertCloseStore, L"AddressBook", L"Mgr290 Guest Addr") == 1);

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_ui_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    arm_mode(MODE_CERTMGR, NULL);
    SetLastError(999u);
    CHECK(pCryptUIStartCertMgr() == FALSE);
    g_mode = MODE_IDLE;
    CHECK(GetLastError() == 0u);
    CHECK(g_fired);
    CHECK(wcscmp(g_cm_caption, L"Certificates") == 0);
    CHECK(g_cm_tabs == 6 && g_cm_purposes == 5);
    CHECK(g_cm_found_my_before && g_cm_found_addr && !g_cm_found_my_after);
    CHECK(wcsstr(g_cm_detail, L"Mgr290 Guest My") != NULL);
    CHECK(wcsstr(g_cm_detail, L"GuestFriendly290") != NULL);

    CHECK(count_store_cn(pCertOpenStore, pCertEnumCertificatesInStore, pCertCloseStore, L"My", L"Mgr290 Guest My") == 0);
    CHECK(count_store_cn(pCertOpenStore, pCertEnumCertificatesInStore, pCertCloseStore, L"AddressBook", L"Mgr290 Guest Addr") == 1);
    purge_store_cn(
        pCertOpenStore, pCertEnumCertificatesInStore, pCertDuplicateCertificateContext,
        pCertDeleteCertificateFromStore, pCertCloseStore, L"AddressBook", L"Mgr290 Guest Addr"
    );

    /* --------------------------------------------------------------------- */
    /* 3. ACUIProviderInvokeUI modal tests via real WinVerifyTrust producer  */
    /* --------------------------------------------------------------------- */
    BYTE wtd[88];
    BYTE wblob[64];
    memset(wtd, 0, sizeof(wtd));
    memset(wblob, 0, sizeof(wblob));
    *(DWORD *)(void *)(wtd + 0)  = 88u;
    *(DWORD *)(void *)(wtd + 32) = G_WTD_CHOICE_BLOB;
    *(void **)(void *)(wtd + 40) = wblob;
    *(DWORD *)(void *)(wtd + 48) = G_WTD_STATEACTION_VERIFY;
    *(DWORD *)(void *)(wblob + 0)  = 64u;
    *(DWORD *)(void *)(wblob + 32) = (DWORD)sizeof(G_PKCS7_SIGNED_DER);
    *(const BYTE **)(void *)(wblob + 40) = G_PKCS7_SIGNED_DER;

    LONG wvt_hr = pWinVerifyTrust(NULL, G_WINTRUST_ACTION_GENERIC_VERIFY_V2, wtd);
    CHECK(wvt_hr == (LONG)G_CERT_E_UNTRUSTEDROOT);
    HANDLE state_h = *(HANDLE *)(void *)(wtd + 56);
    CHECK(state_h != NULL);
    void *prov_data = pWTHelperProvDataFromStateData(state_h);
    CHECK(prov_data != NULL);

    HWND owner = pCreateWindowExW(
        0, L"Static", L"AcuiGuestOwner", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);

    G_SPC_LINK link = { 1u, 0u, L"https://guest.invalid/app" };
    G_SPC_SP_OPUS_INFO opus = { L"Guest Signed App", &link, NULL };

    G_TRUST_DB_OBJ trust_db = { &G_TRUST_DB_METHODS, G_IID_IPERSONAL_TRUST_DB, 0u, 0u, 0u, { 0 } };
    G_TRUST_DB_OBJ dis_db   = { &G_TRUST_DB_METHODS, G_IID_IDISALLOWED_TRUST_DB, 0u, 0u, 0u, { 0 } };

    memset(&info, 0, sizeof(info));
    info.cbSize = (DWORD)sizeof(info);
    info.hDisplay = owner;
    info.pProvData = prov_data;
    info.pOpusInfo = &opus;
    info.hrInvokeReason = G_S_OK;
    info.pPersonalTrustDB = &trust_db;
    info.pDisallowedDB = &dis_db;

    /* 3a. Verified UI: Always Trust + IDYES -> IPersonalTrustDB::AddCert + S_OK. */
    arm_mode(MODE_ACUI_ALWAYS_YES, owner);
    CHECK(pACUIProviderInvokeUI(&info) == G_S_OK);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_owner_disabled && pIsWindowEnabled(owner));
    CHECK(wcscmp(g_acui_prog, L"Guest Signed App") == 0);
    CHECK(wcscmp(g_acui_pub, L"PortFactory PFX Test") == 0);
    CHECK(wcscmp(g_acui_more, L"https://guest.invalid/app") == 0);
    CHECK(!g_acui_no_en_after && g_acui_yes_en_after);
    CHECK(trust_db.qi_calls == 1u && trust_db.add_calls == 1u && trust_db.rel_calls == 1u);
    CHECK(wcscmp(trust_db.added_cn, L"PortFactory PFX Test") == 0);

    /* 3b. Verified UI: Never Trust + IDNO -> IDisallowedTrustDB::AddCert + TRUST_E_SUBJECT_NOT_TRUSTED. */
    arm_mode(MODE_ACUI_NEVER_NO, NULL);
    CHECK(pACUIProviderInvokeUI(&info) == G_TRUST_E_SUBJECT_NOT_TRUSTED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_acui_no_en_after && !g_acui_yes_en_after);
    CHECK(dis_db.qi_calls == 1u && dis_db.add_calls == 1u && dis_db.rel_calls == 1u);
    CHECK(wcscmp(dis_db.added_cn, L"PortFactory PFX Test") == 0);

    /* 3c. Unverified UI with overridable CERT_E_UNTRUSTEDROOT -> IDYES allowed (S_OK), IDNO denied. */
    info.hrInvokeReason = G_CERT_E_UNTRUSTEDROOT;
    arm_mode(MODE_ACUI_YES, NULL);
    CHECK(pACUIProviderInvokeUI(&info) == G_S_OK);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_acui_yes_vis && g_acui_yes_en);
    CHECK(wcsstr(g_acui_reason, L"root certificate") != NULL);

    arm_mode(MODE_ACUI_NO, NULL);
    CHECK(pACUIProviderInvokeUI(&info) == G_TRUST_E_SUBJECT_NOT_TRUSTED);
    g_mode = MODE_IDLE;
    CHECK(g_fired);

    /* 3d. Unverified UI with non-overridable TRUST_E_BAD_DIGEST -> IDYES hidden/disabled/rejected. */
    info.hrInvokeReason = G_TRUST_E_BAD_DIGEST;
    arm_mode(MODE_ACUI_TRY_YES_THEN_NO, NULL);
    CHECK(pACUIProviderInvokeUI(&info) == G_TRUST_E_SUBJECT_NOT_TRUSTED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && !g_acui_yes_vis && !g_acui_yes_en);

    /* 3e. Odd (+1) unaligned ACUI_INVOKE_INFO + exact-fit alt path ending at guard + GetDesktopWindow + WM_CLOSE. */
    const WCHAR alt_src[] = L"C:\\Bin\\tool.exe";
    size_t alt_bytes = sizeof(alt_src);
    WCHAR *exact_alt = (WCHAR *)(void *)(guard - alt_bytes);
    memcpy(exact_alt, alt_src, alt_bytes);

    BYTE odd_buf[sizeof(G_ACUI_INVOKE_INFO) + 4];
    memset(odd_buf, 0xCC, sizeof(odd_buf));
    G_ACUI_INVOKE_INFO odd_info;
    memset(&odd_info, 0, sizeof(odd_info));
    odd_info.cbSize = (DWORD)sizeof(odd_info);
    odd_info.hDisplay = pGetDesktopWindow();
    odd_info.pwcsAltDisplayName = exact_alt;
    odd_info.hrInvokeReason = G_S_OK;
    memcpy(odd_buf + 1, &odd_info, sizeof(odd_info));

    arm_mode(MODE_ACUI_CLOSE, NULL);
    CHECK(pACUIProviderInvokeUI(odd_buf + 1) == G_TRUST_E_SUBJECT_NOT_TRUSTED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && odd_buf[0] == 0xCC);
    CHECK(wcscmp(g_acui_prog, L"tool.exe") == 0);

    /* Close WinVerifyTrust state and clean up. */
    *(DWORD *)(void *)(wtd + 48) = G_WTD_STATEACTION_CLOSE;
    CHECK(pWinVerifyTrust(NULL, G_WINTRUST_ACTION_GENERIC_VERIFY_V2, wtd) == G_S_OK);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(cryptui));
    CHECK(FreeLibrary(wtrust));
    CHECK(FreeLibrary(crypt32));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_mgr290");
    return 0;
}
