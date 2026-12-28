#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#include <stddef.h>

/* In-memory X.509 extension fixtures. No file or URI is opened. */
#define LOAD(name)                                                                \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
_Static_assert(sizeof(CERT_ALT_NAME_ENTRY) == 24, "CERT_ALT_NAME_ENTRY");
_Static_assert(offsetof(CERT_ALT_NAME_ENTRY, pwszURL) == 8, "name member");
_Static_assert(sizeof(CRL_DIST_POINT) == 64, "CRL_DIST_POINT");
_Static_assert(sizeof(CRL_ISSUING_DIST_POINT) == 64, "CRL_ISSUING_DIST_POINT");
_Static_assert(offsetof(CRL_INFO, cExtension) == 80, "CRL_INFO extension count");

int main(void) {
    HMODULE module = LoadLibraryW(L"crypt32.dll");
    CHECK(module);
    LOAD(CryptEncodeObjectEx);
    LOAD(CryptDecodeObjectEx);
    LOAD(CertIsValidCRLForCertificate);

    CRL_INFO list_info = {0};
    CRL_CONTEXT list = {0};
    list.dwCertEncodingType = X509_ASN_ENCODING;
    list.pCrlInfo = &list_info;
    CERT_INFO cert_info = {0};
    CERT_CONTEXT cert = {0};
    cert.dwCertEncodingType = X509_ASN_ENCODING;
    cert.pCertInfo = &cert_info;
    CHECK(pCertIsValidCRLForCertificate(&cert, &list, 0, NULL));
    CHECK(!pCertIsValidCRLForCertificate(&cert, &list, 1, NULL));
    CHECK(GetLastError() == (DWORD)E_INVALIDARG);

    CERT_ALT_NAME_ENTRY names[2] = {{0}, {0}};
    names[0].dwAltNameChoice = CERT_ALT_NAME_URL;
    names[0].pwszURL = L"file:local";
    names[1].dwAltNameChoice = CERT_ALT_NAME_URL;
    names[1].pwszURL = L"file:metadata";
    BYTE reason = 0x40;
    CRL_ISSUING_DIST_POINT idp = {0};
    idp.DistPointName.dwDistPointNameChoice = CRL_DIST_POINT_FULL_NAME;
    idp.DistPointName.FullName.cAltEntry = 2;
    idp.DistPointName.FullName.rgAltEntry = names;
    idp.OnlySomeReasonFlags.cbData = 1;
    idp.OnlySomeReasonFlags.pbData = &reason;
    CERT_EXTENSION idp_extension = {0};
    idp_extension.pszObjId = (LPSTR) "2.5.29.28";
    CHECK(pCryptEncodeObjectEx(1, X509_ISSUING_DIST_POINT, &idp, CRYPT_ENCODE_ALLOC_FLAG, NULL,
                               &idp_extension.Value.pbData, &idp_extension.Value.cbData));
    CHECK(idp_extension.Value.pbData && idp_extension.Value.cbData > 24);
    list_info.cExtension = 1;
    list_info.rgExtension = &idp_extension;
    CHECK(!pCertIsValidCRLForCertificate(&cert, &list, 0, NULL));
    CHECK(GetLastError() == (DWORD)CRYPT_E_NO_MATCH);

    PCRL_ISSUING_DIST_POINT readback = NULL;
    DWORD size = 0;
    CHECK(pCryptDecodeObjectEx(1, idp_extension.pszObjId, idp_extension.Value.pbData,
                               idp_extension.Value.cbData, CRYPT_DECODE_ALLOC_FLAG, NULL, &readback, &size));
    CHECK(readback && size >= sizeof(*readback));
    CHECK(readback->DistPointName.FullName.cAltEntry == 2);
    CHECK(!wcscmp(readback->DistPointName.FullName.rgAltEntry[1].pwszURL, L"file:metadata"));
    CHECK(readback->OnlySomeReasonFlags.cbData == 1 && readback->OnlySomeReasonFlags.pbData[0] == 0x40);
    CHECK(!LocalFree(readback));

    CRL_DIST_POINT point = {0};
    point.DistPointName = idp.DistPointName;
    point.ReasonFlags = idp.OnlySomeReasonFlags;
    names[0].pwszURL = L"FILE:LOCAL";
    CRL_DIST_POINTS_INFO points = {1, &point};
    CERT_EXTENSION cdp = {0};
    cdp.pszObjId = (LPSTR) "2.5.29.31";
    BYTE raw[256];
    memset(raw, 0xcc, sizeof(raw));
    cdp.Value.pbData = raw + 1;
    cdp.Value.cbData = sizeof(raw) - 2;
    CHECK(pCryptEncodeObjectEx(1, cdp.pszObjId, &points, 0, NULL, cdp.Value.pbData, &cdp.Value.cbData));
    CHECK(raw[0] == 0xcc && raw[cdp.Value.cbData + 1] == 0xcc);
    cert_info.cExtension = 1;
    cert_info.rgExtension = &cdp;
    CHECK(pCertIsValidCRLForCertificate(&cert, &list, 0, NULL));
    reason = 0x20;
    CHECK(pCryptEncodeObjectEx(1, X509_CRL_DIST_POINTS, &points, 0, NULL, raw + 1, &cdp.Value.cbData));
    CHECK(!pCertIsValidCRLForCertificate(&cert, &list, 0, NULL));
    CHECK(GetLastError() == (DWORD)CRYPT_E_NO_MATCH);

    names[1].pwszURL = L"file:\x226f";
    size = 0;
    CHECK(!pCryptEncodeObjectEx(1, X509_CRL_DIST_POINTS, &points, 0, NULL, NULL, &size));
    CHECK(GetLastError() == (DWORD)CRYPT_E_INVALID_IA5_STRING && size == 0x10005);
    CHECK(!LocalFree(idp_extension.Value.pbData));
    BYTE restricted[] = {0x30, 3, 0x82, 1, 0xff};
    idp_extension.Value.cbData = sizeof(restricted);
    idp_extension.Value.pbData = restricted;
    CHECK(!pCertIsValidCRLForCertificate(&cert, &list, 0, NULL));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    BOOL(WINAPI * subject)(LPCWSTR, HANDLE, GUID *) =
        (void *)GetProcAddress(module, "CryptSIPRetrieveSubjectGuidForCatalogFile");
    GUID id, empty = {0};
    memset(&id, 0xff, sizeof(id));
    CHECK(subject && !subject(NULL, INVALID_HANDLE_VALUE, &id));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE && !memcmp(&id, &empty, sizeof(id)));
    puts("crypt32 distribution-point metadata, codec roundtrips and subject errors passed");
    puts("PASS crypt32_points");
    return 0;
}
