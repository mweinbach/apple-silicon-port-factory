#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

/* Local data only. The synthetic CRL has arbitrary signature bytes that
 * are decoded as an opaque field. No verification is requested. */
#define LOAD(name)                                                             \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(dll, #name); \
    CHECK(p##name)
int main(void) {
    HMODULE dll = LoadLibraryW(L"crypt32.dll");
    CHECK(dll);
    LOAD(CertOpenStore);
    LOAD(CertCloseStore);
    LOAD(CertCreateContext);
    LOAD(CertSetCRLContextProperty);
    LOAD(CertGetCRLContextProperty);
    LOAD(CertSerializeCRLStoreElement);
    LOAD(CertAddSerializedElementToStore);
    LOAD(CertSaveStore);
    LOAD(CertFreeCRLContext);
    LOAD(CertDeleteCRLFromStore);
    LOAD(CertEnumCRLsInStore);
    LOAD(CryptEncodeObjectEx);
    LOAD(CryptDecodeObjectEx);
    LOAD(CryptGetOIDFunctionAddress);
    LOAD(CryptInitOIDFunctionSet);
    LOAD(CryptFreeOIDFunctionAddress);
    LOAD(CryptFindLocalizedName);
    LOAD(CertIsRDNAttrsInCertificateName);
    {
        BYTE der_name[] = {0x30, 15, 0x31, 13, 0x30, 11, 6, 3, 0x55, 4, 3, 0x13, 4, 'T', 'e', 's', 't'};
        CERT_NAME_BLOB name = {sizeof(der_name), der_name};
        CERT_RDN_ATTR attr = {(LPSTR)szOID_COMMON_NAME, CERT_RDN_PRINTABLE_STRING, {8, (BYTE *)L"test"}};
        CERT_RDN rdn = {1, &attr};
        DWORD flags = CERT_UNICODE_IS_RDN_ATTRS_FLAG;
        CHECK(!pCertIsRDNAttrsInCertificateName(1, flags, &name, &rdn));
        CHECK(GetLastError() == (DWORD)CRYPT_E_NO_MATCH);
        flags |= CERT_CASE_INSENSITIVE_IS_RDN_ATTRS_FLAG;
        CHECK(pCertIsRDNAttrsInCertificateName(1, flags, &name, &rdn));
        attr.dwValueType = CERT_RDN_ANY_TYPE;
        attr.Value.pbData = NULL;
        CHECK(pCertIsRDNAttrsInCertificateName(1, 0, &name, &rdn));
    }

    LPCWSTR label = pCryptFindLocalizedName(L"mY");
    CHECK(label && !wcscmp(label, L"Personal"));
    DWORD(WINAPI * alloc_tls)(void) = (void *)GetProcAddress(dll, "I_CryptAllocTls");
    BOOL(WINAPI * set_tls)(DWORD, void *) = (void *)GetProcAddress(dll, "I_CryptSetTls");
    void *(WINAPI * detach_tls)(DWORD) = (void *)GetProcAddress(dll, "I_CryptDetachTls");
    BOOL(WINAPI * free_tls)(DWORD, DWORD) = (void *)GetProcAddress(dll, "I_CryptFreeTls");
    CHECK(alloc_tls && set_tls && detach_tls && free_tls);
    DWORD slot = alloc_tls();
    CHECK(slot != TLS_OUT_OF_INDEXES && set_tls(slot, &slot));
    CHECK(TlsGetValue(slot) == &slot && detach_tls(slot) == &slot);
    CHECK(TlsGetValue(slot) == NULL && free_tls(slot, 0));
    CHECK(!free_tls(slot, 0) && GetLastError() == (DWORD)E_INVALIDARG);

    DWORD pair[2] = {1, 0}, len = 0;
    BYTE expected[] = {0x30, 6, 1, 1, 0xff, 1, 1, 0};
    BYTE *encoded = NULL;
    CHECK(pCryptEncodeObjectEx(1, (LPCSTR)2002, pair, CRYPT_ENCODE_ALLOC_FLAG, NULL, &encoded, &len));
    CHECK(encoded && len == sizeof(expected) && !memcmp(expected, encoded, len));
    DWORD *decoded = NULL, needed = 0;
    CHECK(pCryptDecodeObjectEx(1, "1.3.6.1.4.1.311.2.1.27", encoded, len, CRYPT_DECODE_ALLOC_FLAG, NULL,
                               &decoded, &needed));
    CHECK(decoded && needed == sizeof(pair) && !memcmp(pair, decoded, needed));
    CHECK(!LocalFree(decoded) && !LocalFree(encoded));
    HCRYPTOIDFUNCSET set = pCryptInitOIDFunctionSet("CryptDllEncodeObject", 0);
    HCRYPTOIDFUNCADDR ref = NULL;
    BOOL(WINAPI * encoder)(DWORD, LPCSTR, const void *, BYTE *, DWORD *) = NULL;
    CHECK(set && pCryptGetOIDFunctionAddress(set, 1, (LPCSTR)2002, 0, (void **)&encoder, &ref));
    BYTE bytes[9] = {0x77};
    len = 8;
    CHECK(encoder && encoder(1, (LPCSTR)2002, pair, bytes + 1, &len));
    CHECK(bytes[0] == 0x77 && !memcmp(bytes + 1, expected, 8));
    CHECK(pCryptFreeOIDFunctionAddress(ref, 0));

    static const BYTE crl[] = {48,  96,  48,  74,  2,   1,   1,   48, 13, 6,  9,  42, 134, 72, 134, 247, 13,
                               1,   1,   11,  5,   0,   48,  17,  49, 15, 48, 13, 6,  3,   85, 4,   3,   12,
                               6,   105, 115, 115, 117, 101, 114, 23, 13, 50, 54, 48, 49,  48, 49,  48,  48,
                               48,  48,  48,  48,  90,  48,  20,  48, 18, 2,  1,  66, 23,  13, 50,  54,  48,
                               49,  48,  49,  48,  48,  48,  48,  48, 48, 90, 48, 13, 6,   9,  42,  134, 72,
                               134, 247, 13,  1,   1,   11,  5,   0,  3,  3,  0,  1,  2};
    PCCRL_CONTEXT original =
        pCertCreateContext(CERT_STORE_CRL_CONTEXT, X509_ASN_ENCODING, crl, sizeof(crl), 0, NULL);
    CHECK(original && original->pCrlInfo && original->pCrlInfo->cCRLEntry == 1);
    BYTE text[] = {'a', 'b', 'c'};
    CRYPT_DATA_BLOB desc = {sizeof(text), text};
    CHECK(pCertSetCRLContextProperty(original, CERT_DESCRIPTION_PROP_ID, 0, &desc));
    CHECK(pCertSerializeCRLStoreElement(original, 0, NULL, &len));
    CHECK(len == sizeof(crl) + 27);
    BYTE serialized[sizeof(crl) + 29];
    memset(serialized, 0xcc, sizeof(serialized));
    len--;
    CHECK(!pCertSerializeCRLStoreElement(original, 0, serialized + 1, &len));
    CHECK(GetLastError() == ERROR_MORE_DATA && len == sizeof(crl) + 27 && serialized[1] == 0xcc);
    CHECK(pCertSerializeCRLStoreElement(original, 0, serialized + 1, &len));
    CHECK(serialized[0] == 0xcc && serialized[len + 1] == 0xcc);
    CHECK(serialized[1] == CERT_DESCRIPTION_PROP_ID && serialized[16] == 33);
    CHECK(pCertFreeCRLContext(original));

    HCERTSTORE store = pCertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    DWORD kind = 0;
    const void *restored = NULL;
    CHECK(store && pCertAddSerializedElementToStore(store, serialized + 1, len, CERT_STORE_ADD_NEW, 0,
                                                    CERT_STORE_CRL_CONTEXT_FLAG, &kind, &restored));
    CHECK(kind == CERT_STORE_CRL_CONTEXT && restored);
    BYTE value[3];
    needed = sizeof(value);
    CHECK(pCertGetCRLContextProperty(restored, CERT_DESCRIPTION_PROP_ID, value, &needed));
    CHECK(needed == sizeof(text) && !memcmp(value, text, needed));
    CRYPT_DATA_BLOB saved = {0};
    CHECK(pCertSaveStore(store, 1, CERT_STORE_SAVE_AS_STORE, CERT_STORE_SAVE_TO_MEMORY, &saved, 0));
    CHECK(saved.cbData == len + 20);
    CHECK(pCertDeleteCRLFromStore(restored));
    CHECK(!pCertEnumCRLsInStore(store, NULL) && GetLastError() == (DWORD)CRYPT_E_NOT_FOUND);
    CHECK(pCertCloseStore(store, 0));
    puts("crypt32 local contexts, serialization, OID dispatch and TLS passed");
    puts("PASS crypt32_rdn");
    return 0;
}
