/* In-memory, structural DER only. The synthetic public fields carry opaque
 * algorithm and signature bytes. Nothing requests authentication or trust. */
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#define LOAD(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p##name)
_Static_assert(sizeof(CERT_CONTEXT) == 40 && sizeof(CRYPT_DATA_BLOB) == 16, "Win64 ABI");
static const BYTE der[] = {
    0x30, 0x6c, 0x30, 0x5f, 0x2,  0x1,  0x1,  0x30, 0x5,  0x6,  0x3,  0x2a, 0x3,  0x4,  0x30, 0x12,
    0x31, 0x10, 0x30, 0xe,  0x6,  0x3,  0x55, 0x4,  0x3,  0x13, 0x7,  0x46, 0x69, 0x78, 0x74, 0x75,
    0x72, 0x65, 0x30, 0x1e, 0x17, 0xd,  0x32, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30,
    0x30, 0x30, 0x5a, 0x17, 0xd,  0x32, 0x37, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30,
    0x30, 0x5a, 0x30, 0x12, 0x31, 0x10, 0x30, 0xe,  0x6,  0x3,  0x55, 0x4,  0x3,  0x13, 0x7,  0x46,
    0x69, 0x78, 0x74, 0x75, 0x72, 0x65, 0x30, 0xb,  0x30, 0x5,  0x6,  0x3,  0x2a, 0x3,  0x4,  0x3,
    0x2,  0x0,  0xaa, 0x30, 0x5,  0x6,  0x3,  0x2a, 0x3,  0x4,  0x3,  0x2,  0x0,  0xbb,
};
int main(void) {
    HMODULE dll = LoadLibraryW(L"crypt32.dll");
    CHECK(dll);
    LOAD(CertOpenStore);
    LOAD(CertCloseStore);
    LOAD(CertCreateCertificateContext);
    LOAD(CertFreeCertificateContext);
    LOAD(CertAddCertificateLinkToStore);
    LOAD(CertAddCertificateContextToStore);
    LOAD(CertDeleteCertificateFromStore);
    LOAD(CertEnumCertificatesInStore);
    LOAD(CertSerializeCertificateStoreElement);
    LOAD(CertGetCertificateContextProperty);
    LOAD(CertSetCertificateContextProperty);
    HCERTSTORE mem = pCertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, CERT_STORE_CREATE_NEW_FLAG, NULL);
    HCERTSTORE extra = pCertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    HCERTSTORE coll = pCertOpenStore(CERT_STORE_PROV_COLLECTION, 0, 0, 0, NULL);
    PCCERT_CONTEXT source = pCertCreateCertificateContext(1, der, sizeof der);
    CHECK(mem && extra && coll && source);
    BYTE slot[10];
    memset(slot, 0x55, sizeof slot);
    CHECK(!pCertAddCertificateLinkToStore(coll, source, CERT_STORE_ADD_ALWAYS, NULL));
    CHECK(GetLastError() == (DWORD)E_INVALIDARG);
    CHECK(pCertCloseStore(coll, 0));
    CHECK(pCertAddCertificateLinkToStore(mem, source, CERT_STORE_ADD_NEW, (PCCERT_CONTEXT *)(slot + 1)));
    PCCERT_CONTEXT link = NULL, copy = NULL;
    memcpy(&link, slot + 1, 8);
    CHECK(slot[0] == 0x55 && slot[9] == 0x55 && link && link != source);
    CHECK(link->hCertStore == mem && link->pCertInfo == source->pCertInfo);
    CHECK(link->pbCertEncoded == source->pbCertEncoded && link->cbCertEncoded == sizeof der);
    CHECK(!pCertAddCertificateLinkToStore(mem, source, CERT_STORE_ADD_NEW, NULL));
    CHECK(GetLastError() == (DWORD)CRYPT_E_EXISTS);
    CRYPT_DATA_BLOB blob = {sizeof L"first", (BYTE *)L"first"};
    CHECK(pCertSetCertificateContextProperty(source, CERT_FRIENDLY_NAME_PROP_ID, 0, &blob));
    DWORD bytes = 20;
    BYTE buf[22];
    memset(buf, 0x55, sizeof buf);
    CHECK(pCertGetCertificateContextProperty(link, CERT_FRIENDLY_NAME_PROP_ID, buf + 1, &bytes));
    CHECK(bytes == sizeof L"first" && !memcmp(buf + 1, L"first", bytes));
    CHECK(pCertAddCertificateContextToStore(extra, link, CERT_STORE_ADD_ALWAYS, &copy));
    blob.cbData = sizeof L"second";
    blob.pbData = (BYTE *)L"second";
    CHECK(pCertSetCertificateContextProperty(link, CERT_FRIENDLY_NAME_PROP_ID, 0, &blob));
    bytes = 20;
    CHECK(pCertGetCertificateContextProperty(source, CERT_FRIENDLY_NAME_PROP_ID, buf + 1, &bytes));
    CHECK(bytes == sizeof L"second" && !memcmp(buf + 1, L"second", bytes));
    bytes = 20;
    CHECK(pCertGetCertificateContextProperty(copy, CERT_FRIENDLY_NAME_PROP_ID, buf + 1, &bytes));
    CHECK(bytes == sizeof L"first" && !memcmp(buf + 1, L"first", bytes));
    CHECK(buf[0] == 0x55 && buf[21] == 0x55);
    CHECK(pCertFreeCertificateContext(source));
    CHECK(pCertDeleteCertificateFromStore(copy));
    CHECK(pCertCloseStore(extra, 0));
    CHECK(!memcmp(link->pbCertEncoded, der, sizeof der));
    BYTE serialized[256];
    bytes = sizeof serialized;
    CHECK(pCertSerializeCertificateStoreElement(link, 0, serialized, &bytes));
    CHECK(bytes > sizeof der && !memcmp(serialized + bytes - sizeof der, der, sizeof der));
    CHECK(pCertDeleteCertificateFromStore(link));
    CHECK(!pCertEnumCertificatesInStore(mem, NULL));
    CHECK(pCertCloseStore(mem, 0));
    puts("PASS crypt32_links");
    return 0;
}
