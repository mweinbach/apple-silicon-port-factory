// Dynamic Win64 guest test for verified guest-local wintrust.dll retail exports:
//   CryptSIPGetInfo
//   CryptSIPGetRegWorkingFlags
//   MsCatConstructHashTag
//   MsCatFreeHashTag
//   TrustDecode
//   TrustFindIssuerCertificate
//   TrustFreeDecode
//   TrustOpenStores
//   WTHelperCheckCertUsage
//   WTHelperGetAgencyInfo
//   WTHelperIsInRootStore
//   WTHelperOpenKnownStores
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_X509_ASN_ENCODING         0x00000001u
#define G_CERT_STORE_PROV_MEMORY    ((LPCSTR)(uintptr_t)2)
#define G_CERT_STORE_ADD_ALWAYS     4u
#define G_CERT_ENHKEY_USAGE_PROP_ID 9u
#define G_SPC_SP_AGENCY_INFO_STRUCT ((LPCSTR)(uintptr_t)2000)

#define G_ERROR_INVALID_PARAMETER   87u
#define G_ERROR_INSUFFICIENT_BUFFER 122u
#define G_ERROR_MORE_DATA           234u
#define G_E_ACCESSDENIED            0x80070005u
#define G_E_OUTOFMEMORY             0x8007000Eu
#define G_TRUST_E_CERT_SIGNATURE    0x80096004u
#define G_CERT_E_WRONG_USAGE        0x800B0110u

#define G_CERT_CONFIDENCE_SIG       0x10000000u
#define G_CERT_CONFIDENCE_TIME      0x01000000u
#define G_CERT_CONFIDENCE_TIMENEST  0x00100000u
#define G_CERT_CONFIDENCE_AUTHIDEXT 0x00010000u
#define G_CERT_CONFIDENCE_HYGIENE   0x00001000u
#define G_CERT_CONFIDENCE_HIGHEST   0x11111000u

#define G_WTD_CHOICE_CERT           5u
#define G_WTCI_DONT_OPEN_STORES     1u
#define G_WTCI_OPEN_ONLY_ROOT       2u

typedef struct {
    DWORD cbSize;
    DWORD cGuids;
    const BYTE (*rgGuids)[16];
} G_SIP_INFO;

typedef struct {
    DWORD cbData;
    DWORD _pad0;
    const BYTE *pbData;
} G_DATA_BLOB;

typedef struct {
    void *pPolicyInformation;
    LPCWSTR pwszPolicyDisplayText;
    void *pLogoImage;
    void *pLogoLink;
} G_SPC_SP_AGENCY_INFO;

typedef struct {
    DWORD cbStruct;
    DWORD _pad0;
    LPCWSTR pcwszDisplayName;
    void *psCertContext;
    DWORD chStores;
    DWORD _pad1;
    void *pahStores;
    DWORD dwFlags;
    DWORD _pad2;
} G_WINTRUST_CERT_INFO;

typedef struct {
    DWORD cbStruct;
    DWORD _pad0;
    void *pPolicyCallbackData;
    void *pSIPClientData;
    DWORD dwUIChoice;
    DWORD fdwRevocationChecks;
    DWORD dwUnionChoice;
    DWORD _pad1;
    void *pChoice;
    DWORD dwStateAction;
    DWORD _pad2;
    HANDLE hWVTStateData;
    LPCWSTR pwszURLReference;
    DWORD dwProvFlags;
    DWORD dwUIContext;
    void *pSignatureSettings;
} G_WINTRUST_DATA;

typedef struct {
    DWORD cbStruct;
    DWORD _pad0;
    void *pWintrustData;
    BOOL fOpenedFile;
    DWORD _pad1;
    HWND hWndParent;
    const BYTE *pgActionID;
    uintptr_t hProv;
    DWORD dwError;
    DWORD dwRegSecuritySettings;
    DWORD dwRegPolicySettings;
    void *psPfns;
    DWORD cdwTrustStepErrors;
    DWORD _pad2;
    DWORD *padwTrustStepErrors;
    DWORD chStores;
    DWORD _pad3;
    void **pahStores;
    DWORD dwEncoding;
    DWORD _pad4;
    void *hMsg;
    DWORD csSigners;
    DWORD _pad5;
    void *pasSigners;
    DWORD csProvPrivData;
    DWORD _pad6;
    void *pasProvPrivData;
    DWORD dwSubjectChoice;
    DWORD _pad7;
    void *pPDSip;
    LPCSTR pszUsageOID;
    BOOL fRecallWithState;
    DWORD _pad8;
    FILETIME sftSystemTime;
    LPCSTR pszCTLSignerUsageOID;
    DWORD dwProvFlags;
    DWORD dwFinalError;
    void *pRequestUsage;
    DWORD dwTrustPubSettings;
    DWORD dwUIStateFlags;
} G_CRYPT_PROVIDER_DATA;

_Static_assert(sizeof(G_SIP_INFO) == 16, "SIP_INFO size");
_Static_assert(sizeof(G_DATA_BLOB) == 16, "DATA_BLOB size");
_Static_assert(sizeof(G_SPC_SP_AGENCY_INFO) == 32, "SPC_SP_AGENCY_INFO size");
_Static_assert(sizeof(G_WINTRUST_CERT_INFO) == 48, "WINTRUST_CERT_INFO size");
_Static_assert(offsetof(G_WINTRUST_CERT_INFO, dwFlags) == 0x28, "WINTRUST_CERT_INFO.dwFlags");
_Static_assert(offsetof(G_WINTRUST_DATA, dwUnionChoice) == 0x20, "WINTRUST_DATA.dwUnionChoice");
_Static_assert(offsetof(G_WINTRUST_DATA, pChoice) == 0x28, "WINTRUST_DATA.pChoice");
_Static_assert(sizeof(G_CRYPT_PROVIDER_DATA) == 224, "CRYPT_PROVIDER_DATA size");
_Static_assert(offsetof(G_CRYPT_PROVIDER_DATA, chStores) == 0x58, "CRYPT_PROVIDER_DATA.chStores");
_Static_assert(offsetof(G_CRYPT_PROVIDER_DATA, pahStores) == 0x60, "CRYPT_PROVIDER_DATA.pahStores");

/* wintrust.dll function pointers */
typedef VOID  (WINAPI *fn_CryptSIPGetInfo)(void *);
typedef VOID  (WINAPI *fn_CryptSIPGetRegWorkingFlags)(DWORD *);
typedef VOID  (WINAPI *fn_WintrustGetRegPolicyFlags)(DWORD *);
typedef BOOL  (WINAPI *fn_WintrustSetRegPolicyFlags)(DWORD);
typedef BOOL  (WINAPI *fn_MsCatConstructHashTag)(DWORD, const BYTE *, LPWSTR *);
typedef VOID  (WINAPI *fn_MsCatFreeHashTag)(LPWSTR);
typedef BOOL  (WINAPI *fn_TrustDecode)(DWORD, void **, DWORD *, DWORD, DWORD, LPCSTR, const BYTE *, DWORD, DWORD);
typedef BOOL  (WINAPI *fn_TrustFreeDecode)(DWORD, void **);
typedef void *(WINAPI *fn_TrustFindIssuerCertificate)(const void *, DWORD, DWORD, void *const *, const FILETIME *, DWORD *, DWORD *, DWORD);
typedef BOOL  (WINAPI *fn_TrustOpenStores)(uintptr_t, DWORD *, void **, DWORD);
typedef BOOL  (WINAPI *fn_WTHelperCheckCertUsage)(const void *, LPCSTR);
typedef BOOL  (WINAPI *fn_WTHelperGetAgencyInfo)(const void *, DWORD *, void *);
typedef BOOL  (WINAPI *fn_WTHelperIsInRootStore)(const void *, const void *);
typedef BOOL  (WINAPI *fn_WTHelperOpenKnownStores)(void *);
typedef LONG  (WINAPI *fn_SoftpubCleanup)(void *);

/* crypt32.dll helpers */
typedef void *(WINAPI *fn_CertCreateCertificateContext)(DWORD, const BYTE *, DWORD);
typedef BOOL  (WINAPI *fn_CertFreeCertificateContext)(void *);
typedef void *(WINAPI *fn_CertOpenStore)(LPCSTR, DWORD, uintptr_t, DWORD, const void *);
typedef BOOL  (WINAPI *fn_CertCloseStore)(void *, DWORD);
typedef BOOL  (WINAPI *fn_CertAddEncodedCertificateToStore)(void *, DWORD, const BYTE *, DWORD, DWORD, void **);
typedef BOOL  (WINAPI *fn_CertSetCertificateContextProperty)(const void *, DWORD, DWORD, const void *);
typedef void *(WINAPI *fn_CertEnumCertificatesInStore)(void *, void *);
typedef BOOL  (WINAPI *fn_CertDeleteCertificateFromStore)(void *);

/* Synthetic Ed25519 Test CA (valid 2020-01-01 to 2095-01-01) */
static const BYTE G_TEST_CA_DER[] = {
    0x30, 0x82, 0x01, 0x2F, 0x30, 0x81, 0xE2, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02, 0x10, 0x00,
    0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55,
    0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79, 0x20,
    0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D, 0x32, 0x30, 0x30, 0x31, 0x30,
    0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F, 0x32, 0x30, 0x39, 0x35, 0x30, 0x31,
    0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06,
    0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72,
    0x79, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x2A, 0x30, 0x05, 0x06, 0x03, 0x2B,
    0x65, 0x70, 0x03, 0x21, 0x00, 0xC9, 0xDF, 0xC5, 0xF9, 0x98, 0x74, 0x8D, 0xAC, 0x1F, 0xD1, 0x1A,
    0x1E, 0xEB, 0x8B, 0x3D, 0x7C, 0xB7, 0x3E, 0x2D, 0x94, 0xCC, 0x7B, 0x36, 0xD6, 0xC5, 0x3F, 0x5E,
    0xD3, 0x6D, 0x62, 0x5B, 0x03, 0xA3, 0x42, 0x30, 0x40, 0x30, 0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13,
    0x01, 0x01, 0xFF, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xFF, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D,
    0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x01, 0x06, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D,
    0x0E, 0x04, 0x16, 0x04, 0x14, 0xDE, 0x3C, 0xDD, 0x00, 0xB6, 0xC3, 0xE0, 0x57, 0x91, 0xA7, 0xBA,
    0x51, 0x58, 0xFA, 0xD7, 0xEC, 0x4B, 0x22, 0x85, 0x9C, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70,
    0x03, 0x41, 0x00, 0x30, 0x82, 0x52, 0xB8, 0x65, 0x95, 0x78, 0x8F, 0x16, 0xCC, 0x90, 0x9B, 0x53,
    0xAD, 0x3F, 0x06, 0xA0, 0xB8, 0xD3, 0xC3, 0xF1, 0x88, 0xBC, 0xAB, 0xC1, 0xE1, 0x7B, 0xC3, 0x49,
    0x45, 0xBD, 0x18, 0x87, 0x68, 0x69, 0x53, 0x74, 0x9A, 0xB1, 0xA1, 0xF3, 0x3E, 0xBC, 0x1E, 0x29,
    0xFA, 0x49, 0x6D, 0x5E, 0xCD, 0x19, 0x92, 0xB6, 0x4E, 0xE5, 0xEE, 0x68, 0x9C, 0xB4, 0x5F, 0x9E,
    0x0F, 0x5B, 0x04,
};

/* Synthetic Ed25519 Test Leaf signed by G_TEST_CA_DER, with ServerAuth EKU 1.3.6.1.5.5.7.3.1 */
static const BYTE G_TEST_LEAF_DER[] = {
    0x30, 0x82, 0x01, 0x82, 0x30, 0x82, 0x01, 0x34, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02, 0x10,
    0x01, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03,
    0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79,
    0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D, 0x32, 0x30, 0x30, 0x31,
    0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F, 0x32, 0x30, 0x39, 0x35, 0x30,
    0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x1B, 0x31, 0x19, 0x30, 0x17,
    0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x10, 0x74, 0x65, 0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D,
    0x70, 0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30, 0x2A, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70,
    0x03, 0x21, 0x00, 0x64, 0x12, 0x69, 0x0A, 0x76, 0x96, 0x67, 0x9F, 0x8D, 0x7E, 0x53, 0xCE, 0x59,
    0xA0, 0x95, 0x62, 0x95, 0xED, 0xFE, 0xBF, 0xBA, 0xD1, 0xB8, 0xCE, 0x98, 0x10, 0x3C, 0xE7, 0xFE,
    0x3D, 0x15, 0x04, 0xA3, 0x81, 0x96, 0x30, 0x81, 0x93, 0x30, 0x09, 0x06, 0x03, 0x55, 0x1D, 0x13,
    0x04, 0x02, 0x30, 0x00, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04,
    0x03, 0x02, 0x07, 0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04, 0x0C, 0x30, 0x0A, 0x06,
    0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x21, 0x06, 0x03, 0x55, 0x1D, 0x11,
    0x04, 0x1A, 0x30, 0x18, 0x82, 0x10, 0x74, 0x65, 0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D, 0x70,
    0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x87, 0x04, 0x7F, 0x00, 0x00, 0x01, 0x30, 0x1D, 0x06, 0x03,
    0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14, 0x13, 0xAF, 0xD3, 0x84, 0xCA, 0xC2, 0x1E, 0xC9, 0x60,
    0x11, 0xE3, 0x10, 0x7F, 0x67, 0x39, 0x27, 0xB5, 0xCF, 0x48, 0x10, 0x30, 0x1F, 0x06, 0x03, 0x55,
    0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14, 0xDE, 0x3C, 0xDD, 0x00, 0xB6, 0xC3, 0xE0, 0x57,
    0x91, 0xA7, 0xBA, 0x51, 0x58, 0xFA, 0xD7, 0xEC, 0x4B, 0x22, 0x85, 0x9C, 0x30, 0x05, 0x06, 0x03,
    0x2B, 0x65, 0x70, 0x03, 0x41, 0x00, 0x6E, 0x85, 0x65, 0xC4, 0x03, 0x91, 0xBC, 0x68, 0x8A, 0x98,
    0xFD, 0xC1, 0xC0, 0x3F, 0x33, 0xA2, 0xEF, 0x34, 0x3F, 0x39, 0xB7, 0x15, 0x6B, 0xFF, 0xD3, 0xEB,
    0xC9, 0xB4, 0xE1, 0x7F, 0xD7, 0x3D, 0x21, 0xC1, 0x27, 0x5C, 0xE9, 0xE2, 0xD5, 0x0C, 0xED, 0xAF,
    0x45, 0x39, 0x22, 0x06, 0x8C, 0x32, 0x4C, 0x68, 0xFD, 0xFB, 0xF5, 0x62, 0xA9, 0x6F, 0x73, 0x38,
    0xBA, 0x01, 0x47, 0x14, 0x74, 0x03,
};

/* Synthetic P-256 self-signed cert with AKI v2 (issuer + serial), valid 2026-12-13..2026-12-21 */
static const BYTE G_TEST_AKI_CERT_DER[] = {
    0x30, 0x82, 0x01, 0xa5, 0x30, 0x82, 0x01, 0x4b, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x04,
    0x01, 0x00, 0x20, 0x03, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03,
    0x02, 0x30, 0x1c, 0x31, 0x1a, 0x30, 0x18, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x11, 0x4c,
    0x6f, 0x63, 0x61, 0x6c, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x69, 0x73, 0x73, 0x75, 0x65,
    0x72, 0x30, 0x1e, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32, 0x31, 0x33, 0x31, 0x36, 0x30, 0x39,
    0x30, 0x39, 0x5a, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32, 0x32, 0x31, 0x31, 0x36, 0x30, 0x39,
    0x30, 0x39, 0x5a, 0x30, 0x1c, 0x31, 0x1a, 0x30, 0x18, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c,
    0x11, 0x4c, 0x6f, 0x63, 0x61, 0x6c, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x69, 0x73, 0x73,
    0x75, 0x65, 0x72, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
    0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
    0x7b, 0x2e, 0x22, 0xb4, 0x5d, 0x88, 0x31, 0xf4, 0x27, 0x9f, 0xb0, 0x39, 0x57, 0x0b, 0x17,
    0xcf, 0xa7, 0x0e, 0x7c, 0xb4, 0x7c, 0x3c, 0x1d, 0xf1, 0x78, 0xc5, 0x2b, 0xe5, 0x9a, 0x61,
    0xaa, 0xa2, 0x8e, 0x47, 0x77, 0xe9, 0xdd, 0x6f, 0xb1, 0xd1, 0xea, 0x78, 0x2e, 0x46, 0x46,
    0xb4, 0xcc, 0x4e, 0x1d, 0xfe, 0x98, 0x77, 0x42, 0x48, 0x73, 0x3c, 0xe4, 0xc2, 0xa6, 0x53,
    0x53, 0xe2, 0xb6, 0xa3, 0xa3, 0x7b, 0x30, 0x79, 0x30, 0x1d, 0x06, 0x03, 0x55, 0x1d, 0x0e,
    0x04, 0x16, 0x04, 0x14, 0x86, 0x8c, 0xc2, 0x96, 0x62, 0xea, 0x0a, 0xcc, 0xc3, 0xc3, 0xc8,
    0xd3, 0x01, 0xf9, 0x15, 0x35, 0x94, 0x08, 0x5c, 0x34, 0x30, 0x47, 0x06, 0x03, 0x55, 0x1d,
    0x23, 0x04, 0x40, 0x30, 0x3e, 0x80, 0x14, 0x86, 0x8c, 0xc2, 0x96, 0x62, 0xea, 0x0a, 0xcc,
    0xc3, 0xc3, 0xc8, 0xd3, 0x01, 0xf9, 0x15, 0x35, 0x94, 0x08, 0x5c, 0x34, 0xa1, 0x20, 0xa4,
    0x1e, 0x30, 0x1c, 0x31, 0x1a, 0x30, 0x18, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x11, 0x4c,
    0x6f, 0x63, 0x61, 0x6c, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x69, 0x73, 0x73, 0x75, 0x65,
    0x72, 0x82, 0x04, 0x01, 0x00, 0x20, 0x03, 0x30, 0x0f, 0x06, 0x03, 0x55, 0x1d, 0x13, 0x01,
    0x01, 0xff, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xff, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86,
    0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x20, 0x5f, 0xe8,
    0x58, 0x42, 0xb0, 0x7a, 0x33, 0x06, 0x48, 0xad, 0x78, 0x27, 0xb7, 0xd7, 0xbc, 0x3e, 0xee,
    0x1b, 0xb3, 0x1a, 0x47, 0x66, 0xae, 0x78, 0x25, 0x62, 0x44, 0x73, 0xac, 0x72, 0x56, 0x91,
    0x02, 0x21, 0x00, 0xf4, 0xa5, 0xef, 0x03, 0x8b, 0xfd, 0x8a, 0x9e, 0xa9, 0xc5, 0xd3, 0xbf,
    0x1f, 0x14, 0xf3, 0x57, 0x5e, 0x01, 0xd2, 0x3b, 0x79, 0x3c, 0x08, 0xac, 0xb3, 0xb6, 0xbc,
    0x1f, 0x5f, 0x6d, 0x04, 0x3d,
};

/* Synthetic X.509 v3 cert carrying extension 1.3.6.1.4.1.311.2.1.10 (pwszPolicyDisplayText="Agency") */
static const BYTE G_TEST_AGENCY_CERT_DER[] = {
    0x30, 0x81, 0xf8, 0x30, 0x81, 0xab, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x42, 0x30,
    0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x30, 0x16, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55,
    0x04, 0x03, 0x0c, 0x0b, 0x41, 0x67, 0x65, 0x6e, 0x63, 0x79, 0x20, 0x54, 0x65, 0x73, 0x74,
    0x30, 0x1e, 0x17, 0x0d, 0x32, 0x35, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30,
    0x30, 0x5a, 0x17, 0x0d, 0x33, 0x35, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30,
    0x30, 0x5a, 0x30, 0x16, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x0b,
    0x41, 0x67, 0x65, 0x6e, 0x63, 0x79, 0x20, 0x54, 0x65, 0x73, 0x74, 0x30, 0x2a, 0x30, 0x05,
    0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
    0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16,
    0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0xa3, 0x1e, 0x30, 0x1c, 0x30,
    0x1a, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x0a, 0x04, 0x0c,
    0x30, 0x0a, 0xa1, 0x08, 0x81, 0x06, 0x41, 0x67, 0x65, 0x6e, 0x63, 0x79, 0x30, 0x05, 0x06,
    0x03, 0x2b, 0x65, 0x70, 0x03, 0x41, 0x00, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
    0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
    0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
    0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
    0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
};

static const BYTE G_TEST_AGENCY_DER[] = {
    0x30, 0x0a, 0xa1, 0x08, 0x81, 0x06, 'A', 'g', 'e', 'n', 'c', 'y',
};

static const BYTE G_SIP_GUID_0[16] = {
    0xb8, 0xaa, 0x89, 0xc6, 0x78, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0x00, 0xc0, 0x4f, 0xc2, 0x95, 0xee,
};

static const BYTE G_SIP_GUID_5[16] = {
    0x41, 0xc1, 0xb3, 0x18, 0x0d, 0xae, 0xf9, 0x40, 0x94, 0x65, 0xe5, 0x42, 0xaf, 0xc1, 0xab, 0xc7,
};

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE crypt32 = LoadLibraryW(L"crypt32.dll");
    HMODULE wintrust = LoadLibraryW(L"wintrust.dll");
    CHECK(k32 != NULL && crypt32 != NULL && wintrust != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(crypt32) && is_port_builtin(wintrust));

    GET(wintrust, fn_CryptSIPGetInfo, CryptSIPGetInfo);
    GET(wintrust, fn_CryptSIPGetRegWorkingFlags, CryptSIPGetRegWorkingFlags);
    GET(wintrust, fn_WintrustGetRegPolicyFlags, WintrustGetRegPolicyFlags);
    GET(wintrust, fn_WintrustSetRegPolicyFlags, WintrustSetRegPolicyFlags);
    GET(wintrust, fn_MsCatConstructHashTag, MsCatConstructHashTag);
    GET(wintrust, fn_MsCatFreeHashTag, MsCatFreeHashTag);
    GET(wintrust, fn_TrustDecode, TrustDecode);
    GET(wintrust, fn_TrustFreeDecode, TrustFreeDecode);
    GET(wintrust, fn_TrustFindIssuerCertificate, TrustFindIssuerCertificate);
    GET(wintrust, fn_TrustOpenStores, TrustOpenStores);
    GET(wintrust, fn_WTHelperCheckCertUsage, WTHelperCheckCertUsage);
    GET(wintrust, fn_WTHelperGetAgencyInfo, WTHelperGetAgencyInfo);
    GET(wintrust, fn_WTHelperIsInRootStore, WTHelperIsInRootStore);
    GET(wintrust, fn_WTHelperOpenKnownStores, WTHelperOpenKnownStores);
    GET(wintrust, fn_SoftpubCleanup, SoftpubCleanup);

    GET(crypt32, fn_CertCreateCertificateContext, CertCreateCertificateContext);
    GET(crypt32, fn_CertFreeCertificateContext, CertFreeCertificateContext);
    GET(crypt32, fn_CertOpenStore, CertOpenStore);
    GET(crypt32, fn_CertCloseStore, CertCloseStore);
    GET(crypt32, fn_CertAddEncodedCertificateToStore, CertAddEncodedCertificateToStore);
    GET(crypt32, fn_CertSetCertificateContextProperty, CertSetCertificateContextProperty);
    GET(crypt32, fn_CertEnumCertificatesInStore, CertEnumCertificatesInStore);
    GET(crypt32, fn_CertDeleteCertificateFromStore, CertDeleteCertificateFromStore);

    /* Withheld exports must still resolve as distinct non-null thunks (do not call). */
    const char *withheld_names[] = {
        "AddPersonalTrustDBPages",
        "CatalogCompactHashDatabase",
        "CryptCATAdminPauseServiceForBackup",
        "CryptCATVerifyMember",
    };
    for (size_t i = 0; i < sizeof(withheld_names) / sizeof(withheld_names[0]); i++) {
        FARPROC fp = GetProcAddress(wintrust, withheld_names[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pCryptSIPGetInfo);
        CHECK((void *)fp != (void *)pTrustDecode);
    }

    /* 1. CryptSIPGetInfo (unaligned output + NULL negative) */
    BYTE raw_sip[sizeof(G_SIP_INFO) + 2];
    memset(raw_sip, 0xCC, sizeof(raw_sip));
    pCryptSIPGetInfo(raw_sip + 1);
    CHECK(raw_sip[0] == 0xCC && raw_sip[sizeof(G_SIP_INFO) + 1] == 0xCC);
    G_SIP_INFO sip_info;
    memcpy(&sip_info, raw_sip + 1, sizeof(sip_info));
    CHECK(sip_info.cbSize == 16u && sip_info.cGuids == 6u && sip_info.rgGuids != NULL);
    CHECK(memcmp(sip_info.rgGuids[0], G_SIP_GUID_0, 16) == 0);
    CHECK(memcmp(sip_info.rgGuids[5], G_SIP_GUID_5, 16) == 0);

    SetLastError(0u);
    pCryptSIPGetInfo(NULL);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 2. CryptSIPGetRegWorkingFlags (mirrors WintrustGetRegPolicyFlags + unaligned + NULL) */
    DWORD prior_flags = 0u;
    pWintrustGetRegPolicyFlags(&prior_flags);
    CHECK(pWintrustSetRegPolicyFlags(0x00023c42u) == 1);
    BYTE raw_flags[sizeof(DWORD) + 2];
    memset(raw_flags, 0x55, sizeof(raw_flags));
    pCryptSIPGetRegWorkingFlags((DWORD *)(void *)(raw_flags + 1));
    CHECK(raw_flags[0] == 0x55 && raw_flags[sizeof(DWORD) + 1] == 0x55);
    DWORD got_flags = 0u;
    memcpy(&got_flags, raw_flags + 1, sizeof(got_flags));
    CHECK(got_flags == 0x00023c42u);
    CHECK(pWintrustSetRegPolicyFlags(prior_flags) == 1);
    SetLastError(0u);
    pCryptSIPGetRegWorkingFlags(NULL);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 3. MsCatConstructHashTag & MsCatFreeHashTag */
    const BYTE digest[5] = { 0x00, 0xAB, 0x5F, 0x10, 0xFE };
    BYTE raw_tag_ptr[sizeof(LPWSTR) + 2];
    memset(raw_tag_ptr, 0x77, sizeof(raw_tag_ptr));
    CHECK(pMsCatConstructHashTag(5u, digest, (LPWSTR *)(void *)(raw_tag_ptr + 1)) == 1);
    CHECK(raw_tag_ptr[0] == 0x77 && raw_tag_ptr[sizeof(LPWSTR) + 1] == 0x77);
    LPWSTR tag = NULL;
    memcpy(&tag, raw_tag_ptr + 1, sizeof(tag));
    CHECK(tag != NULL && wcscmp(tag, L"00AB5F10FE") == 0);
    pMsCatFreeHashTag(tag);
    pMsCatFreeHashTag(NULL);
    HMODULE legacy = LoadLibraryW(L"mscat32.dll");
    CHECK(legacy != NULL);
    fn_MsCatConstructHashTag construct = (void *)GetProcAddress(legacy, "MsCatConstructHashTag");
    fn_MsCatFreeHashTag release = (void *)GetProcAddress(legacy, "MsCatFreeHashTag");
    CHECK(construct && release);
    CHECK(construct(5, digest, &tag) && wcscmp(tag, L"00AB5F10FE") == 0);
    pMsCatFreeHashTag(tag);
    CHECK(pMsCatConstructHashTag(5, digest, &tag) && wcscmp(tag, L"00AB5F10FE") == 0);
    release(tag);

    LPWSTR empty_tag = NULL;
    CHECK(pMsCatConstructHashTag(0u, NULL, &empty_tag) == 1);
    CHECK(empty_tag != NULL && empty_tag[0] == L'\0');
    pMsCatFreeHashTag(empty_tag);

    CHECK(pMsCatConstructHashTag(5u, digest, NULL) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pMsCatConstructHashTag(5u, NULL, &empty_tag) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pMsCatConstructHashTag(0x00200000u, digest, &empty_tag) == 0);
    CHECK(GetLastError() == G_E_OUTOFMEMORY);

    /* 4. TrustDecode & TrustFreeDecode (small-hint retry + hint 0 + unaligned + negatives) */
    BYTE raw_dec_ptr[sizeof(void *) + 2];
    BYTE raw_dec_cb[sizeof(DWORD) + 2];
    memset(raw_dec_ptr, 0x33, sizeof(raw_dec_ptr));
    memset(raw_dec_cb, 0x44, sizeof(raw_dec_cb));
    CHECK(pTrustDecode(
        1u,
        (void **)(void *)(raw_dec_ptr + 1),
        (DWORD *)(void *)(raw_dec_cb + 1),
        4u,
        G_X509_ASN_ENCODING,
        G_SPC_SP_AGENCY_INFO_STRUCT,
        G_TEST_AGENCY_DER,
        (DWORD)sizeof(G_TEST_AGENCY_DER),
        0u
    ) == 1);
    CHECK(raw_dec_ptr[0] == 0x33 && raw_dec_ptr[sizeof(void *) + 1] == 0x33);
    CHECK(raw_dec_cb[0] == 0x44 && raw_dec_cb[sizeof(DWORD) + 1] == 0x44);
    G_SPC_SP_AGENCY_INFO *dec_agency = NULL;
    DWORD dec_cb = 0u;
    memcpy(&dec_agency, raw_dec_ptr + 1, sizeof(dec_agency));
    memcpy(&dec_cb, raw_dec_cb + 1, sizeof(dec_cb));
    CHECK(dec_agency != NULL && dec_cb >= sizeof(G_SPC_SP_AGENCY_INFO));
    CHECK(dec_agency->pwszPolicyDisplayText != NULL);
    CHECK(wcscmp(dec_agency->pwszPolicyDisplayText, L"Agency") == 0);
    CHECK(pTrustFreeDecode(1u, (void **)(void *)(raw_dec_ptr + 1)) == 1);
    memcpy(&dec_agency, raw_dec_ptr + 1, sizeof(dec_agency));
    CHECK(dec_agency == NULL);
    CHECK(pTrustFreeDecode(1u, (void **)(void *)(raw_dec_ptr + 1)) == 1);

    void *dec2 = NULL;
    DWORD dec2_cb = 0u;
    CHECK(pTrustDecode(
        1u, &dec2, &dec2_cb, 0u, G_X509_ASN_ENCODING, G_SPC_SP_AGENCY_INFO_STRUCT,
        G_TEST_AGENCY_DER, (DWORD)sizeof(G_TEST_AGENCY_DER), 0u
    ) == 1);
    CHECK(dec2 != NULL && dec2_cb >= sizeof(G_SPC_SP_AGENCY_INFO));
    CHECK(pTrustFreeDecode(1u, &dec2) == 1 && dec2 == NULL);

    void *foreign = (void *)(uintptr_t)0x12345678ULL;
    CHECK(pTrustFreeDecode(1u, &foreign) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    const BYTE bad_der[3] = { 0xFF, 0x00, 0x01 };
    dec2 = (void *)(uintptr_t)0xDEADBEEFULL;
    CHECK(pTrustDecode(
        1u, &dec2, &dec2_cb, 32u, G_X509_ASN_ENCODING, G_SPC_SP_AGENCY_INFO_STRUCT,
        bad_der, 3u, 0u
    ) == 0);
    CHECK(dec2 == NULL);

    /* 5. WTHelperCheckCertUsage & WTHelperGetAgencyInfo */
    void *leaf = pCertCreateCertificateContext(G_X509_ASN_ENCODING, G_TEST_LEAF_DER, (DWORD)sizeof(G_TEST_LEAF_DER));
    void *ca = pCertCreateCertificateContext(G_X509_ASN_ENCODING, G_TEST_CA_DER, (DWORD)sizeof(G_TEST_CA_DER));
    void *agency_cert = pCertCreateCertificateContext(G_X509_ASN_ENCODING, G_TEST_AGENCY_CERT_DER, (DWORD)sizeof(G_TEST_AGENCY_CERT_DER));
    CHECK(leaf != NULL && ca != NULL && agency_cert != NULL);

    CHECK(pWTHelperCheckCertUsage(leaf, "1.3.6.1.5.5.7.3.1") == 1);
    CHECK(pWTHelperCheckCertUsage(leaf, "1.3.6.1.5.5.7.3.3") == 0);
    CHECK(GetLastError() == G_CERT_E_WRONG_USAGE);
    CHECK(pWTHelperCheckCertUsage(ca, "1.3.6.1.5.5.7.3.3") == 1);

    static const BYTE eku_yesno[] = {
        0x30, 0x16, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x06,
        0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0a, 0x04, 0x01,
    };
    G_DATA_BLOB eku_blob = { (DWORD)sizeof(eku_yesno), 0u, eku_yesno };
    CHECK(pCertSetCertificateContextProperty(leaf, G_CERT_ENHKEY_USAGE_PROP_ID, 0u, &eku_blob) == 1);
    CHECK(pWTHelperCheckCertUsage(leaf, "1.3.6.1.5.5.7.3.1") == 0);
    CHECK(GetLastError() == G_CERT_E_WRONG_USAGE);
    CHECK(pWTHelperCheckCertUsage(NULL, "1.3.6.1.5.5.7.3.1") == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    DWORD agency_cb = 64u;
    CHECK(pWTHelperGetAgencyInfo(ca, &agency_cb, NULL) == 0);
    CHECK(agency_cb == 0u);

    DWORD need_agency = 0u;
    CHECK(pWTHelperGetAgencyInfo(agency_cert, &need_agency, NULL) == 0);
    CHECK(GetLastError() == G_ERROR_INSUFFICIENT_BUFFER && need_agency >= sizeof(G_SPC_SP_AGENCY_INFO));

    DWORD small_cb = need_agency - 1u;
    BYTE small_buf[256];
    CHECK(small_cb < sizeof(small_buf));
    CHECK(pWTHelperGetAgencyInfo(agency_cert, &small_cb, small_buf) == 0);
    CHECK(GetLastError() == G_ERROR_INSUFFICIENT_BUFFER && small_cb == need_agency);

    BYTE agency_buf[258];
    CHECK(need_agency + 2u <= sizeof(agency_buf));
    memset(agency_buf, 0xAA, sizeof(agency_buf));
    DWORD got_agency_cb = need_agency;
    CHECK(pWTHelperGetAgencyInfo(agency_cert, &got_agency_cb, agency_buf + 1) == 1);
    CHECK(agency_buf[0] == 0xAA && agency_buf[need_agency + 1] == 0xAA);
    G_SPC_SP_AGENCY_INFO out_agency;
    memcpy(&out_agency, agency_buf + 1, sizeof(out_agency));
    CHECK(out_agency.pwszPolicyDisplayText != NULL && wcscmp(out_agency.pwszPolicyDisplayText, L"Agency") == 0);
    CHECK(pWTHelperGetAgencyInfo(NULL, &got_agency_cb, NULL) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 6. TrustFindIssuerCertificate */
    void *mem_store = pCertOpenStore(G_CERT_STORE_PROV_MEMORY, 0u, 0u, 0u, NULL);
    CHECK(mem_store != NULL);
    void *ca_in_store = NULL;
    void *aki_in_store = NULL;
    CHECK(pCertAddEncodedCertificateToStore(mem_store, G_X509_ASN_ENCODING, G_TEST_CA_DER, (DWORD)sizeof(G_TEST_CA_DER), G_CERT_STORE_ADD_ALWAYS, &ca_in_store) == 1);
    CHECK(pCertAddEncodedCertificateToStore(mem_store, G_X509_ASN_ENCODING, G_TEST_AKI_CERT_DER, (DWORD)sizeof(G_TEST_AKI_CERT_DER), G_CERT_STORE_ADD_ALWAYS, &aki_in_store) == 1);

    /* 2026-12-15T00:00:00Z = 0x01dd8c273a420000 */
    FILETIME ft_valid = { 0x3a420000u, 0x01dd8c27u };
    /* 2018-01-01T00:00:00Z = 0x01d3829377778000 */
    FILETIME ft_old = { 0x77778000u, 0x01d38293u };
    DWORD conf = 0u, err_code = 0xFFFFFFFFu;
    void *found_aki = pTrustFindIssuerCertificate(aki_in_store, G_X509_ASN_ENCODING, 1u, &mem_store, &ft_valid, &conf, &err_code, 0u);
    CHECK(found_aki != NULL && conf == G_CERT_CONFIDENCE_HIGHEST && err_code == 0u);
    CHECK(pCertFreeCertificateContext(found_aki) == 1);

    void *found_ca = pTrustFindIssuerCertificate(leaf, G_X509_ASN_ENCODING, 1u, &mem_store, &ft_valid, &conf, &err_code, 0u);
    CHECK(found_ca != NULL && conf == (G_CERT_CONFIDENCE_SIG | G_CERT_CONFIDENCE_TIME | G_CERT_CONFIDENCE_TIMENEST) && err_code == 0u);
    CHECK(pCertFreeCertificateContext(found_ca) == 1);

    void *found_old = pTrustFindIssuerCertificate(aki_in_store, G_X509_ASN_ENCODING, 1u, &mem_store, &ft_old, &conf, &err_code, 0u);
    CHECK(found_old != NULL && conf == (G_CERT_CONFIDENCE_SIG | G_CERT_CONFIDENCE_TIMENEST | G_CERT_CONFIDENCE_AUTHIDEXT | G_CERT_CONFIDENCE_HYGIENE) && err_code == 0u);
    CHECK(pCertFreeCertificateContext(found_old) == 1);

    BYTE bad_leaf_der[sizeof(G_TEST_LEAF_DER)];
    memcpy(bad_leaf_der, G_TEST_LEAF_DER, sizeof(bad_leaf_der));
    bad_leaf_der[sizeof(bad_leaf_der) - 1] ^= 0xFF;
    void *bad_leaf = pCertCreateCertificateContext(G_X509_ASN_ENCODING, bad_leaf_der, (DWORD)sizeof(bad_leaf_der));
    CHECK(bad_leaf != NULL);
    void *found_bad = pTrustFindIssuerCertificate(bad_leaf, G_X509_ASN_ENCODING, 1u, &mem_store, &ft_valid, &conf, &err_code, 0u);
    CHECK(found_bad != NULL && (conf & G_CERT_CONFIDENCE_SIG) == 0u && err_code == G_TRUST_E_CERT_SIGNATURE);
    CHECK(pCertFreeCertificateContext(found_bad) == 1);
    CHECK(pCertFreeCertificateContext(bad_leaf) == 1);

    CHECK(pTrustFindIssuerCertificate(leaf, G_X509_ASN_ENCODING, 1u, &mem_store, &ft_valid, &conf, &err_code, 1u) == NULL);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 7. TrustOpenStores (size query, undersized, full open + ROOT read-only ACL) */
    DWORD store_count = 0u;
    CHECK(pTrustOpenStores(0u, &store_count, NULL, 0u) == 1);
    CHECK(GetLastError() == G_ERROR_MORE_DATA && store_count == 5u);

    void *one_store[1] = { NULL };
    DWORD one_count = 1u;
    CHECK(pTrustOpenStores(0u, &one_count, one_store, 0u) == 0);
    CHECK(GetLastError() == G_ERROR_MORE_DATA && one_count == 5u);

    void *known_stores[8] = { NULL };
    DWORD got_stores = 8u;
    CHECK(pTrustOpenStores(0u, &got_stores, known_stores, 0u) == 1 && got_stores == 5u);
    for (DWORD i = 0; i < got_stores; i++) {
        CHECK(known_stores[i] != NULL);
    }
    void *root_cert = pCertEnumCertificatesInStore(known_stores[0], NULL);
    if (root_cert != NULL) {
        CHECK(pCertDeleteCertificateFromStore(root_cert) == 0);
        CHECK(GetLastError() == G_E_ACCESSDENIED);
    }
    for (DWORD i = 0; i < got_stores; i++) {
        CHECK(pCertCloseStore(known_stores[i], 0u) == 1);
    }
    CHECK(pTrustOpenStores(0u, &got_stores, NULL, 1u) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 8. WTHelperOpenKnownStores & WTHelperIsInRootStore & SoftpubCleanup */
    G_CRYPT_PROVIDER_DATA prov;
    G_WINTRUST_DATA wtd;
    G_WINTRUST_CERT_INFO wt_cert;
    memset(&prov, 0, sizeof(prov));
    memset(&wtd, 0, sizeof(wtd));
    memset(&wt_cert, 0, sizeof(wt_cert));
    wt_cert.cbStruct = sizeof(wt_cert);
    wt_cert.dwFlags = G_WTCI_DONT_OPEN_STORES;
    wtd.cbStruct = sizeof(wtd);
    wtd.dwUnionChoice = G_WTD_CHOICE_CERT;
    wtd.pChoice = &wt_cert;
    prov.cbStruct = sizeof(prov);
    prov.pWintrustData = &wtd;
    prov.dwEncoding = G_X509_ASN_ENCODING;

    CHECK(pWTHelperOpenKnownStores(&prov) == 1);
    CHECK(prov.chStores == 1u && prov.pahStores != NULL && prov.pahStores[0] != NULL);
    void *added_ca = NULL;
    CHECK(pCertAddEncodedCertificateToStore(prov.pahStores[0], G_X509_ASN_ENCODING, G_TEST_CA_DER, (DWORD)sizeof(G_TEST_CA_DER), G_CERT_STORE_ADD_ALWAYS, &added_ca) == 1);
    CHECK(pWTHelperIsInRootStore(&prov, added_ca) == 1);
    CHECK(pWTHelperIsInRootStore(&prov, ca) == 1);
    CHECK(pWTHelperIsInRootStore(&prov, leaf) == 0);
    CHECK(pCertFreeCertificateContext(added_ca) == 1);
    CHECK(pSoftpubCleanup(&prov) == 0);
    CHECK(prov.chStores == 0u);
    CHECK(pWTHelperIsInRootStore(&prov, ca) == 0);

    wt_cert.dwFlags = G_WTCI_OPEN_ONLY_ROOT;
    CHECK(pWTHelperOpenKnownStores(&prov) == 1 && prov.chStores == 1u);
    CHECK(pWTHelperIsInRootStore(&prov, leaf) == 0);
    CHECK(pSoftpubCleanup(&prov) == 0);

    prov.pWintrustData = NULL;
    CHECK(pWTHelperOpenKnownStores(&prov) == 1 && prov.chStores == 5u);
    CHECK(pSoftpubCleanup(&prov) == 0);

    CHECK(pWTHelperOpenKnownStores(NULL) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    CHECK(pCertFreeCertificateContext(aki_in_store) == 1);
    CHECK(pCertFreeCertificateContext(ca_in_store) == 1);
    CHECK(pCertCloseStore(mem_store, 0u) == 1);
    CHECK(pCertFreeCertificateContext(agency_cert) == 1);
    CHECK(pCertFreeCertificateContext(ca) == 1);
    CHECK(pCertFreeCertificateContext(leaf) == 1);
    CHECK(FreeLibrary(wintrust));
    CHECK(FreeLibrary(crypt32));
    puts("PASS zero_wintrust_retail");
    return 0;
}
