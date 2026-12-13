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

    LOAD(CryptFormatObject);
    {
        BYTE data[] = {0x30, 6, 1, 1, 0xff, 2, 1, 5};
        const WCHAR expected_text[] = L"Subject Type=CA\r\nPath Length Constraint=5";
        BYTE formatted[sizeof(expected_text) + 2];
        memset(formatted, 0xcc, sizeof(formatted));
        DWORD bytes = 1;
        CHECK(!pCryptFormatObject(X509_ASN_ENCODING, 0, CRYPT_FORMAT_STR_MULTI_LINE, NULL,
                                  szOID_BASIC_CONSTRAINTS2, data, sizeof(data), formatted + 1, &bytes));
        CHECK(GetLastError() == ERROR_MORE_DATA && bytes == sizeof(expected_text));
        CHECK(formatted[1] == 0xcc);
        CHECK(pCryptFormatObject(X509_ASN_ENCODING, 0, CRYPT_FORMAT_STR_MULTI_LINE, NULL,
                                 X509_BASIC_CONSTRAINTS2, data, sizeof(data), formatted + 1, &bytes));
        CHECK(bytes == sizeof(expected_text) && !memcmp(formatted + 1, expected_text, bytes));
        CHECK(formatted[0] == 0xcc && formatted[bytes + 1] == 0xcc);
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
    saved.cbData = 0;
    CHECK(pCertSaveStore(store, PKCS_7_ASN_ENCODING, CERT_STORE_SAVE_AS_PKCS7, CERT_STORE_SAVE_TO_MEMORY,
                         &saved, 0));
    BYTE bundle[256];
    CHECK(saved.cbData < sizeof(bundle));
    saved.pbData = bundle + 1;
    CHECK(pCertSaveStore(store, PKCS_7_ASN_ENCODING, CERT_STORE_SAVE_AS_PKCS7, CERT_STORE_SAVE_TO_MEMORY,
                         &saved, 0));
    CHECK(bundle[1] == 0x30 && bundle[saved.cbData] == 0 && bundle[saved.cbData - 1] == 0x31);
    HCERTSTORE reopened = pCertOpenStore(CERT_STORE_PROV_PKCS7, PKCS_7_ASN_ENCODING, 0, 0, &saved);
    CHECK(reopened);
    PCCRL_CONTEXT current = pCertEnumCRLsInStore(reopened, NULL);
    CHECK(current && current->cbCrlEncoded == sizeof(crl));
    CHECK(!memcmp(current->pbCrlEncoded, crl, sizeof(crl)));
    CHECK(!pCertGetCRLContextProperty(current, CERT_DESCRIPTION_PROP_ID, NULL, &needed));
    CHECK(GetLastError() == (DWORD)CRYPT_E_NOT_FOUND);
    CHECK(pCertFreeCRLContext(current) && pCertCloseStore(reopened, 0));
    {
        LOAD(CryptQueryObject);
        LOAD(CryptMsgClose);
        LOAD(CryptMsgGetParam);
        DWORD encoding = 0, content = 0, format = 0;
        HCERTSTORE queried = (HCERTSTORE)(ULONG_PTR)1;
        HCRYPTMSG message = (HCRYPTMSG)(ULONG_PTR)1;
        const void *context = (void *)(ULONG_PTR)1;
        CRYPT_DATA_BLOB element = {len, serialized + 1};
        CHECK(!pCryptQueryObject(CERT_QUERY_OBJECT_BLOB, &element, CERT_QUERY_CONTENT_FLAG_SERIALIZED_CTL,
                                 CERT_QUERY_FORMAT_FLAG_BINARY, 0, &encoding, &content, &format, &queried,
                                 &message, &context));
        CHECK(GetLastError() == (DWORD)CRYPT_E_NO_MATCH && !queried && !message && !context);
        CHECK(pCryptQueryObject(CERT_QUERY_OBJECT_BLOB, &element, CERT_QUERY_CONTENT_FLAG_SERIALIZED_CRL,
                                CERT_QUERY_FORMAT_FLAG_BINARY, 0, &encoding, &content, &format, &queried,
                                &message, &context));
        CHECK(encoding == X509_ASN_ENCODING && content == CERT_QUERY_CONTENT_SERIALIZED_CRL);
        CHECK(format == CERT_QUERY_FORMAT_BINARY && queried && !message && context);
        needed = sizeof(value);
        memset(value, 0, sizeof(value));
        CHECK(pCertGetCRLContextProperty(context, CERT_DESCRIPTION_PROP_ID, value, &needed));
        CHECK(needed == sizeof(text) && !memcmp(value, text, needed));
        CHECK(pCertFreeCRLContext(context) && pCertCloseStore(queried, 0));
        BYTE data[] = {0x30, 18, 6, 9, 42, 134, 72, 134, 247, 13, 1, 7, 1, 0xa0, 5, 4, 3, 'a', 'b', 'c'};
        CRYPT_DATA_BLOB unsigned_msg = {sizeof(data), data};
        CHECK(pCryptQueryObject(CERT_QUERY_OBJECT_BLOB, &unsigned_msg, CERT_QUERY_CONTENT_FLAG_PKCS7_UNSIGNED,
                                CERT_QUERY_FORMAT_FLAG_BINARY, 0, &encoding, &content, &format, &queried,
                                &message, &context));
        CHECK(encoding == (X509_ASN_ENCODING | PKCS_7_ASN_ENCODING));
        CHECK(content == CERT_QUERY_CONTENT_PKCS7_UNSIGNED && format == CERT_QUERY_FORMAT_BINARY);
        CHECK(!queried && message && !context);
        needed = sizeof(value);
        memset(value, 0, sizeof(value));
        CHECK(pCryptMsgGetParam(message, CMSG_CONTENT_PARAM, 0, value, &needed));
        CHECK(needed == sizeof(text) && !memcmp(value, text, needed));
        CHECK(pCryptMsgClose(message));
    }
    CHECK(pCertDeleteCRLFromStore(restored));
    CHECK(!pCertEnumCRLsInStore(store, NULL) && GetLastError() == (DWORD)CRYPT_E_NOT_FOUND);
    CHECK(pCertCloseStore(store, 0));
    puts("crypt32 local contexts, serialization, OID dispatch and TLS passed");
    puts("PASS crypt32");
    return 0;
}
