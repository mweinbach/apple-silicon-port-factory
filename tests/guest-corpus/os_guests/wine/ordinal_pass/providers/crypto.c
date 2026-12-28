// Offline ASN.1 minimal criteria codec, public-key CMS verification,
// and CNG SSL protocol-provider metadata & handshake transcript hashing.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

typedef LONG SECURITY_STATUS;
typedef ULONG_PTR NCRYPT_PROV_HANDLE;
typedef ULONG_PTR NCRYPT_HASH_HANDLE;

typedef struct _NCRYPT_SSL_CIPHER_LENGTHS {
    DWORD cbLength;
    DWORD dwHeaderLen;
    DWORD dwFixedTrailerLen;
    DWORD dwMaxVariableTrailerLen;
    DWORD dwFlags;
} NCRYPT_SSL_CIPHER_LENGTHS;

typedef struct _NCRYPT_SSL_ECC_CURVE {
    WCHAR szCurveName[255];
    char szOID[255];
    DWORD dwPublicKeyLength;
    DWORD dwCurveType;
    DWORD dwFlags;
} NCRYPT_SSL_ECC_CURVE;

_Static_assert(sizeof(NCRYPT_SSL_CIPHER_LENGTHS) == 20, "cipher lengths size");
_Static_assert(sizeof(NCRYPT_SSL_ECC_CURVE) == 780, "ecc curve size");

typedef BOOL (WINAPI *asn_encode_fn)(DWORD, LPCSTR, const void *, BYTE *, DWORD *);
typedef BOOL (WINAPI *asn_decode_fn)(DWORD, LPCSTR, const BYTE *, DWORD, DWORD, void *, DWORD *);
typedef SECURITY_STATUS (WINAPI *ssl_open_fn)(NCRYPT_PROV_HANDLE *, LPCWSTR, DWORD);
typedef SECURITY_STATUS (WINAPI *ssl_free_obj_fn)(ULONG_PTR, DWORD);
typedef SECURITY_STATUS (WINAPI *ssl_free_buf_fn)(void *);
typedef SECURITY_STATUS (WINAPI *ncrypt_free_buf_fn)(void *);
typedef SECURITY_STATUS (WINAPI *ncrypt_free_obj_fn)(ULONG_PTR);
typedef SECURITY_STATUS (WINAPI *ssl_lengths_fn)(
    NCRYPT_PROV_HANDLE, DWORD, DWORD, DWORD, NCRYPT_SSL_CIPHER_LENGTHS *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *ssl_curves_fn)(
    NCRYPT_PROV_HANDLE, DWORD *, NCRYPT_SSL_ECC_CURVE **, DWORD);
typedef SECURITY_STATUS (WINAPI *ssl_prop_fn)(
    NCRYPT_PROV_HANDLE, LPCWSTR, BYTE **, DWORD *, void **, DWORD);
typedef SECURITY_STATUS (WINAPI *ssl_create_hash_fn)(
    NCRYPT_PROV_HANDLE, NCRYPT_HASH_HANDLE *, DWORD, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *ssl_hash_fn)(
    NCRYPT_PROV_HANDLE, NCRYPT_HASH_HANDLE, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *ssl_session_hash_fn)(
    NCRYPT_PROV_HANDLE, NCRYPT_HASH_HANDLE, DWORD, BYTE *, DWORD, DWORD *, DWORD);

#define GET(mod, type, name) type p##name = (type)(void *)GetProcAddress((mod), #name); CHECK(p##name)

static int test_minimal_criteria(HMODULE wintrust, HMODULE crypt32) {
    GET(wintrust, asn_encode_fn, WVTAsn1SpcMinimalCriteriaInfoEncode);
    GET(wintrust, asn_decode_fn, WVTAsn1SpcMinimalCriteriaInfoDecode);
    __typeof__(&CryptEncodeObject) pCryptEncodeObject =
        (__typeof__(&CryptEncodeObject))(void *)GetProcAddress(crypt32, "CryptEncodeObject");
    __typeof__(&CryptDecodeObject) pCryptDecodeObject =
        (__typeof__(&CryptDecodeObject))(void *)GetProcAddress(crypt32, "CryptDecodeObject");
    CHECK(pCryptEncodeObject && pCryptDecodeObject);

    BYTE in_raw[6];
    memset(in_raw, 0x55, sizeof(in_raw));
    BOOL val_true = 42;
    memcpy(in_raw + 1, &val_true, sizeof(val_true));

    BYTE size_raw[6];
    memset(size_raw, 0x55, sizeof(size_raw));
    DWORD *size_ptr = (DWORD *)(size_raw + 1);
    DWORD init_len = 0;
    memcpy(size_ptr, &init_len, sizeof(init_len));

    CHECK(pWVTAsn1SpcMinimalCriteriaInfoEncode(X509_ASN_ENCODING, NULL, in_raw + 1, NULL, size_ptr));
    DWORD needed = 0;
    memcpy(&needed, size_ptr, sizeof(needed));
    CHECK(needed == 3 && size_raw[0] == 0x55 && size_raw[5] == 0x55);

    BYTE der_raw[6];
    memset(der_raw, 0xA5, sizeof(der_raw));
    DWORD small_len = 2;
    memcpy(size_ptr, &small_len, sizeof(small_len));
    CHECK(!pWVTAsn1SpcMinimalCriteriaInfoEncode(X509_ASN_ENCODING, NULL, in_raw + 1, der_raw + 1, size_ptr));
    CHECK(GetLastError() == ERROR_MORE_DATA);
    CHECK(der_raw[1] == 0xA5 && der_raw[2] == 0xA5);

    CHECK(pWVTAsn1SpcMinimalCriteriaInfoEncode(X509_ASN_ENCODING, NULL, in_raw + 1, der_raw + 1, size_ptr));
    CHECK(der_raw[0] == 0xA5 && der_raw[4] == 0xA5);
    CHECK(der_raw[1] == 0x01 && der_raw[2] == 0x01 && der_raw[3] == 0xFF);

    BYTE out_raw[6];
    memset(out_raw, 0xA5, sizeof(out_raw));
    DWORD out_len = 4;
    CHECK(pWVTAsn1SpcMinimalCriteriaInfoDecode(
        X509_ASN_ENCODING, NULL, der_raw + 1, 3, 0, out_raw + 1, &out_len));
    BOOL decoded = 0;
    memcpy(&decoded, out_raw + 1, sizeof(decoded));
    CHECK(out_len == 4 && decoded == 1 && out_raw[0] == 0xA5 && out_raw[5] == 0xA5);

    // Malformed tag & trailing byte rejected.
    BYTE bad_tag[] = {0x02, 0x01, 0x00};
    out_len = 4;
    CHECK(!pWVTAsn1SpcMinimalCriteriaInfoDecode(
        X509_ASN_ENCODING, NULL, bad_tag, sizeof(bad_tag), 0, out_raw + 1, &out_len));
    CHECK(GetLastError() == (DWORD)CRYPT_E_ASN1_BADTAG);
    BYTE trailing[] = {0x01, 0x01, 0x00, 0x00};
    out_len = 4;
    CHECK(!pWVTAsn1SpcMinimalCriteriaInfoDecode(
        X509_ASN_ENCODING, NULL, trailing, sizeof(trailing), 0, out_raw + 1, &out_len));
    CHECK(GetLastError() == (DWORD)CRYPT_E_ASN1_CORRUPT);

    // OID dispatch via CryptEncodeObject/CryptDecodeObject (OID and numeric ID 2001).
    BOOL val_false = FALSE;
    BYTE oid_der[8] = {0};
    DWORD oid_len = sizeof(oid_der);
    CHECK(pCryptEncodeObject(X509_ASN_ENCODING, "1.3.6.1.4.1.311.2.1.26", &val_false, oid_der, &oid_len));
    CHECK(oid_len == 3 && oid_der[0] == 0x01 && oid_der[1] == 0x01 && oid_der[2] == 0x00);
    decoded = 99;
    out_len = sizeof(decoded);
    CHECK(pCryptDecodeObject(
        X509_ASN_ENCODING, MAKEINTRESOURCEA(2001), oid_der, oid_len, 0, &decoded, &out_len));
    CHECK(out_len == 4 && decoded == 0);
    return 0;
}

static int test_verify_message_with_key(HMODULE crypt32) {
    __typeof__(&CertCreateSelfSignCertificate) pCertCreateSelfSignCertificate =
        (__typeof__(&CertCreateSelfSignCertificate))(void *)GetProcAddress(crypt32, "CertCreateSelfSignCertificate");
    __typeof__(&CertFreeCertificateContext) pCertFreeCertificateContext =
        (__typeof__(&CertFreeCertificateContext))(void *)GetProcAddress(crypt32, "CertFreeCertificateContext");
    __typeof__(&CryptSignMessage) pCryptSignMessage =
        (__typeof__(&CryptSignMessage))(void *)GetProcAddress(crypt32, "CryptSignMessage");
    __typeof__(&CryptVerifyMessageSignatureWithKey) pCryptVerifyMessageSignatureWithKey =
        (__typeof__(&CryptVerifyMessageSignatureWithKey))(void *)GetProcAddress(
            crypt32, "CryptVerifyMessageSignatureWithKey");
    CHECK(pCertCreateSelfSignCertificate && pCertFreeCertificateContext &&
          pCryptSignMessage && pCryptVerifyMessageSignatureWithKey);

    BYTE subj[] = {0x30, 0x00};
    CERT_NAME_BLOB name = {sizeof(subj), subj};
    PCCERT_CONTEXT cert = pCertCreateSelfSignCertificate(0, &name, 0, NULL, NULL, NULL, NULL, NULL);
    PCCERT_CONTEXT other = pCertCreateSelfSignCertificate(0, &name, 0, NULL, NULL, NULL, NULL, NULL);
    CHECK(cert && other);

    const DWORD enc = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
    CRYPT_SIGN_MESSAGE_PARA sp = {
        .cbSize = sizeof(sp),
        .dwMsgEncodingType = enc,
        .pSigningCert = cert,
        .HashAlgorithm = {.pszObjId = szOID_NIST_sha256},
    };
    const BYTE payload[] = "synthetic-cms-verify-key";
    const BYTE *chunks[] = {payload};
    DWORD chunk_sizes[] = {sizeof(payload) - 1};
    BYTE signed_blob[4096];
    DWORD signed_len = sizeof(signed_blob);
    CHECK(pCryptSignMessage(&sp, FALSE, 1, chunks, chunk_sizes, signed_blob, &signed_len));

    // Unaligned CRYPT_KEY_VERIFY_MESSAGE_PARA and output length.
    BYTE vp_raw[sizeof(CRYPT_KEY_VERIFY_MESSAGE_PARA) + 2];
    memset(vp_raw, 0x55, sizeof(vp_raw));
    CRYPT_KEY_VERIFY_MESSAGE_PARA vp = {
        .cbSize = sizeof(vp),
        .dwMsgEncodingType = PKCS_7_ASN_ENCODING,
        .hCryptProv = 0,
    };
    memcpy(vp_raw + 1, &vp, sizeof(vp));

    BYTE len_raw[6];
    memset(len_raw, 0x55, sizeof(len_raw));
    DWORD *len_ptr = (DWORD *)(len_raw + 1);
    CHECK(pCryptVerifyMessageSignatureWithKey(
        (PCRYPT_KEY_VERIFY_MESSAGE_PARA)(vp_raw + 1),
        &cert->pCertInfo->SubjectPublicKeyInfo,
        signed_blob, signed_len, NULL, len_ptr));
    DWORD dec_len = 0;
    memcpy(&dec_len, len_ptr, sizeof(dec_len));
    CHECK(dec_len == sizeof(payload) - 1 && len_raw[0] == 0x55 && len_raw[5] == 0x55);

    BYTE out_raw[64];
    memset(out_raw, 0xA5, sizeof(out_raw));
    DWORD tiny = dec_len - 1;
    memcpy(len_ptr, &tiny, sizeof(tiny));
    CHECK(!pCryptVerifyMessageSignatureWithKey(
        (PCRYPT_KEY_VERIFY_MESSAGE_PARA)(vp_raw + 1),
        &cert->pCertInfo->SubjectPublicKeyInfo,
        signed_blob, signed_len, out_raw + 1, len_ptr));
    CHECK(GetLastError() == ERROR_MORE_DATA && out_raw[1] == 0xA5);

    CHECK(pCryptVerifyMessageSignatureWithKey(
        (PCRYPT_KEY_VERIFY_MESSAGE_PARA)(vp_raw + 1),
        &cert->pCertInfo->SubjectPublicKeyInfo,
        signed_blob, signed_len, out_raw + 1, len_ptr));
    CHECK(memcmp(out_raw + 1, payload, sizeof(payload) - 1) == 0);
    CHECK(out_raw[0] == 0xA5 && out_raw[sizeof(payload)] == 0xA5);

    // Wrong key & tampered signature must fail with NTE_BAD_SIGNATURE.
    CHECK(!pCryptVerifyMessageSignatureWithKey(
        (PCRYPT_KEY_VERIFY_MESSAGE_PARA)(vp_raw + 1),
        &other->pCertInfo->SubjectPublicKeyInfo,
        signed_blob, signed_len, NULL, NULL));
    CHECK(GetLastError() == (DWORD)NTE_BAD_SIGNATURE);

    signed_blob[signed_len - 1] ^= 1;
    CHECK(!pCryptVerifyMessageSignatureWithKey(
        (PCRYPT_KEY_VERIFY_MESSAGE_PARA)(vp_raw + 1),
        &cert->pCertInfo->SubjectPublicKeyInfo,
        signed_blob, signed_len, NULL, NULL));
    CHECK(GetLastError() == (DWORD)NTE_BAD_SIGNATURE);

    CHECK(pCertFreeCertificateContext(cert));
    CHECK(pCertFreeCertificateContext(other));
    return 0;
}

static int test_ssl_provider_metadata(HMODULE ncrypt) {
    GET(ncrypt, ssl_open_fn, SslOpenProvider);
    GET(ncrypt, ssl_free_obj_fn, SslFreeObject);
    GET(ncrypt, ssl_free_buf_fn, SslFreeBuffer);
    GET(ncrypt, ncrypt_free_buf_fn, NCryptFreeBuffer);
    GET(ncrypt, ncrypt_free_obj_fn, NCryptFreeObject);
    GET(ncrypt, ssl_lengths_fn, SslLookupCipherLengths);
    GET(ncrypt, ssl_curves_fn, SslEnumEccCurves);
    GET(ncrypt, ssl_prop_fn, SslGetProviderProperty);
    GET(ncrypt, ssl_create_hash_fn, SslCreateHandshakeHash);
    GET(ncrypt, ssl_hash_fn, SslHashHandshake);
    GET(ncrypt, ssl_session_hash_fn, SslComputeSessionHash);

    NCRYPT_PROV_HANDLE prov = 0;
    CHECK(pSslOpenProvider(&prov, NULL, 0) == 0 && prov != 0);

    // SslLookupCipherLengths: TLS 1.2 GCM, TLS 1.2 ChaCha20-Poly1305, TLS 1.3.
    BYTE len_raw[sizeof(NCRYPT_SSL_CIPHER_LENGTHS) + 2];
    memset(len_raw, 0xA5, sizeof(len_raw));
    NCRYPT_SSL_CIPHER_LENGTHS *lp = (NCRYPT_SSL_CIPHER_LENGTHS *)(len_raw + 1);
    CHECK(pSslLookupCipherLengths(prov, 0x0303, 0xC02F, 0, lp, 19, 0) == NTE_BUFFER_TOO_SMALL);
    CHECK(pSslLookupCipherLengths(prov, 0x0303, 0xC02F, 0, lp, 20, 0) == 0);
    NCRYPT_SSL_CIPHER_LENGTHS lengths;
    memcpy(&lengths, lp, sizeof(lengths));
    CHECK(lengths.cbLength == 20 && lengths.dwHeaderLen == 8 &&
          lengths.dwFixedTrailerLen == 16 && lengths.dwMaxVariableTrailerLen == 0 &&
          lengths.dwFlags == 0);
    CHECK(pSslLookupCipherLengths(prov, 0x0303, 0xCCA8, 0, lp, 20, 0) == 0);
    memcpy(&lengths, lp, sizeof(lengths));
    CHECK(lengths.dwHeaderLen == 0 && lengths.dwFixedTrailerLen == 16);
    CHECK(pSslLookupCipherLengths(prov, 0x0304, 0x1301, 0, lp, 20, 0) == 0);
    memcpy(&lengths, lp, sizeof(lengths));
    CHECK(lengths.dwHeaderLen == 0 && lengths.dwFixedTrailerLen == 17);
    CHECK(len_raw[0] == 0xA5 && len_raw[sizeof(len_raw) - 1] == 0xA5);

    // SslEnumEccCurves: unaligned outputs, overlap rejection, SslFreeBuffer ownership.
    BYTE curve_raw[16];
    memset(curve_raw, 0x55, sizeof(curve_raw));
    DWORD *c_count = (DWORD *)(curve_raw + 1);
    NCRYPT_SSL_ECC_CURVE **c_list = (NCRYPT_SSL_ECC_CURVE **)(curve_raw + 7);
    CHECK(pSslEnumEccCurves(prov, c_count, (NCRYPT_SSL_ECC_CURVE **)(curve_raw + 4), 0) ==
          NTE_INVALID_PARAMETER);
    CHECK(pSslEnumEccCurves(prov, c_count, c_list, 0) == 0);
    DWORD count = 0;
    NCRYPT_SSL_ECC_CURVE *curves = NULL;
    memcpy(&count, c_count, sizeof(count));
    memcpy(&curves, c_list, sizeof(curves));
    CHECK(count >= 2 && curves != NULL);
    int saw_p256 = 0;
    for (DWORD i = 0; i < count; ++i) {
        if (wcscmp(curves[i].szCurveName, L"nistP256") == 0 &&
            strcmp(curves[i].szOID, "1.2.840.10045.3.1.7") == 0 &&
            curves[i].dwPublicKeyLength == 256 && curves[i].dwCurveType == 1) {
            saw_p256 = 1;
        }
    }
    CHECK(saw_p256);
    CHECK(pNCryptFreeBuffer(curves) == NTE_INVALID_PARAMETER);
    CHECK(pSslFreeBuffer(curves) == 0);
    CHECK(pSslFreeBuffer(curves) == NTE_INVALID_PARAMETER);

    // SslGetProviderProperty: Name, Impl Type, Version, unknown property.
    BYTE *prop_buf = NULL;
    DWORD prop_len = 0;
    void *enum_state = NULL;
    CHECK(pSslGetProviderProperty(prov, L"Name", &prop_buf, &prop_len, &enum_state, 0) == 0);
    CHECK(prop_buf && wcscmp((const WCHAR *)prop_buf, L"Microsoft SSL Protocol Provider") == 0);
    CHECK(pSslFreeBuffer(prop_buf) == 0);

    CHECK(pSslGetProviderProperty(prov, L"Impl Type", &prop_buf, &prop_len, NULL, 0) == 0);
    CHECK(prop_buf && prop_len == 4 && *(const DWORD *)prop_buf == 2);
    CHECK(pSslFreeBuffer(prop_buf) == 0);

    CHECK(pSslGetProviderProperty(prov, L"Version", &prop_buf, &prop_len, NULL, 0) == 0);
    CHECK(prop_buf && prop_len == 4 && *(const DWORD *)prop_buf == 0x00010000);
    CHECK(pSslFreeBuffer(prop_buf) == 0);

    CHECK(pSslGetProviderProperty(prov, L"UnknownProp", &prop_buf, &prop_len, NULL, 0) ==
          NTE_NOT_SUPPORTED);

    // SslCreateHandshakeHash + SslHashHandshake + SslComputeSessionHash (SHA-256 of "abc").
    NCRYPT_HASH_HANDLE h = 0;
    CHECK(pSslCreateHandshakeHash(prov, &h, 0x0303, 0xC02F, 0) == 0 && h != 0);
    CHECK(pNCryptFreeObject(h) == NTE_INVALID_HANDLE);
    CHECK(pSslHashHandshake(prov, h, (const BYTE *)"a", 1, 0) == 0);
    CHECK(pSslHashHandshake(prov, h, (const BYTE *)"bc", 2, 0) == 0);

    DWORD res_len = 0;
    CHECK(pSslComputeSessionHash(prov, h, 0x0304, NULL, 0, &res_len, 0) == NTE_INVALID_PARAMETER);
    CHECK(pSslComputeSessionHash(prov, h, 0x0303, NULL, 0, &res_len, 0) == 0 && res_len == 32);

    BYTE digest_raw[34];
    memset(digest_raw, 0xA5, sizeof(digest_raw));
    CHECK(pSslComputeSessionHash(prov, h, 0x0303, digest_raw + 1, 31, &res_len, 0) ==
          NTE_BUFFER_TOO_SMALL);
    CHECK(pSslComputeSessionHash(prov, h, 0x0303, digest_raw + 1, 32, &res_len, 0) == 0);
    static const BYTE sha256_abc[32] = {
        0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
        0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
        0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
        0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
    };
    CHECK(memcmp(digest_raw + 1, sha256_abc, 32) == 0);
    CHECK(digest_raw[0] == 0xA5 && digest_raw[33] == 0xA5);

    CHECK(pSslFreeObject(h, 0) == 0);
    CHECK(pSslFreeObject(h, 0) == NTE_INVALID_HANDLE);
    CHECK(pSslFreeObject(prov, 0) == 0);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE wintrust = LoadLibraryW(L"wintrust.dll");
    HMODULE crypt32 = LoadLibraryW(L"crypt32.dll");
    HMODULE ncrypt = LoadLibraryW(L"ncrypt.dll");
    CHECK(wintrust && crypt32 && ncrypt);

    CHECK(test_minimal_criteria(wintrust, crypt32) == 0);
    CHECK(test_verify_message_with_key(crypt32) == 0);
    CHECK(test_ssl_provider_metadata(ncrypt) == 0);

    puts("PASS crypto");
    return 0;
}
