// Win64 guest test for documented crypt32.dll (wincrypt.h) CMS and PKCS#8 exports:
// CryptSignMessageWithKey, CryptDecryptMessage, CryptSignAndEncryptMessage,
// CryptDecryptAndVerifyMessageSignature, CryptMsgCountersignEncoded,
// CryptExportPKCS8, CryptImportPKCS8.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

#define G_E_INVALIDARG                 0x80070057u
#define G_CRYPT_E_UNKNOWN_ALGO         0x80091002u
#define G_CRYPT_E_UNEXPECTED_ENCODING  0x80091005u
#define G_CRYPT_E_INVALID_MSG_TYPE     0x8009200Au
#define G_CRYPT_E_NO_DECRYPT_CERT      0x8009200Cu
#define G_CMSG_ENCODED_SIGNER          28u
#define G_CRYPT_MESSAGE_KEYID_RECIPIENT 0x00000004u
#define G_CRYPT_MESSAGE_SILENT_KEYSET  0x00000040u
#define G_CRYPT_EXPORT_PKCS8_FLAG      0x00008000u

static const char G_OID_SHA256[] = "2.16.840.1.101.3.4.2.1";
static const char G_OID_AES256_CBC[] = "2.16.840.1.101.3.4.1.42";
static const char G_OID_RSA_RSA[] = "1.2.840.113549.1.1.1";
static const char G_OID_EC_PUBKEY[] = "1.2.840.10045.2.1";
static const char G_OID_CONTENT_TYPE[] = "1.2.840.113549.1.9.3";
static const char G_OID_SIGNING_TIME[] = "1.2.840.113549.1.9.5";

typedef struct {
    DWORD cbSize;
    DWORD dwMsgAndCertEncodingType;
    HCRYPTPROV hCryptProv;
    DWORD dwKeySpec;
    CRYPT_ALGORITHM_IDENTIFIER HashAlgorithm;
    void *pvHashAuxInfo;
} G_CRYPT_KEY_SIGN_MESSAGE_PARA_56;

typedef struct {
    G_CRYPT_KEY_SIGN_MESSAGE_PARA_56 base;
    CRYPT_ALGORITHM_IDENTIFIER PubKeyAlgorithm;
} G_CRYPT_KEY_SIGN_MESSAGE_PARA_80;

typedef struct {
    DWORD cbSize;
    DWORD dwMsgAndCertEncodingType;
    DWORD cCertStore;
    HCERTSTORE *rghCertStore;
} G_CRYPT_DECRYPT_MESSAGE_PARA_24;

typedef struct {
    DWORD cbSize;
    DWORD dwMsgAndCertEncodingType;
    DWORD cCertStore;
    HCERTSTORE *rghCertStore;
    DWORD dwFlags;
} G_CRYPT_DECRYPT_MESSAGE_PARA_32;

typedef struct {
    DWORD Version;
    CRYPT_ALGORITHM_IDENTIFIER Algorithm;
    CRYPT_DATA_BLOB PrivateKey;
    void *pAttributes;
} G_CRYPT_PRIVATE_KEY_INFO;

typedef BOOL (WINAPI *G_RESOLVE_PROV_FN)(G_CRYPT_PRIVATE_KEY_INFO *, HCRYPTPROV *, LPVOID);
typedef BOOL (WINAPI *G_DECRYPT_KEY_FN)(
    CRYPT_ALGORITHM_IDENTIFIER, CRYPT_DATA_BLOB, BYTE *, DWORD *, LPVOID);

typedef struct {
    CRYPT_DATA_BLOB PrivateKey;
    G_RESOLVE_PROV_FN pResolvehCryptProvFunc;
    LPVOID pVoidResolveFunc;
    G_DECRYPT_KEY_FN pDecryptPrivateKeyFunc;
    LPVOID pVoidDecryptFunc;
} G_CRYPT_PKCS8_IMPORT_PARAMS;

typedef struct {
    DWORD cbSize;
    DWORD dwMsgEncodingType;
    HCRYPTPROV hCryptProv;
    CRYPT_ALGORITHM_IDENTIFIER ContentEncryptionAlgorithm;
    void *pvEncryptionAuxInfo;
    DWORD dwFlags;
    DWORD dwInnerContentType;
} G_CRYPT_ENCRYPT_MESSAGE_PARA_56;

typedef struct {
    DWORD cbSize;
    PCERT_INFO pCertInfo;
    HCRYPTPROV hCryptProv;
    DWORD dwKeySpec;
    CRYPT_ALGORITHM_IDENTIFIER HashAlgorithm;
    void *pvHashAuxInfo;
    DWORD cAuthAttr;
    PCRYPT_ATTRIBUTE rgAuthAttr;
    DWORD cUnauthAttr;
    PCRYPT_ATTRIBUTE rgUnauthAttr;
} G_CMSG_SIGNER_ENCODE_INFO_96;

_Static_assert(sizeof(G_CRYPT_KEY_SIGN_MESSAGE_PARA_56) == 56, "key sign para 56");
_Static_assert(sizeof(G_CRYPT_KEY_SIGN_MESSAGE_PARA_80) == 80, "key sign para 80");
_Static_assert(sizeof(G_CRYPT_DECRYPT_MESSAGE_PARA_24) == 24, "decrypt para 24");
_Static_assert(sizeof(G_CRYPT_DECRYPT_MESSAGE_PARA_32) == 32, "decrypt para 32");
_Static_assert(sizeof(G_CRYPT_ENCRYPT_MESSAGE_PARA_56) == 56, "encrypt para 56");
_Static_assert(sizeof(G_CMSG_SIGNER_ENCODE_INFO_96) == 96, "signer encode info 96");
_Static_assert(sizeof(G_CRYPT_PRIVATE_KEY_INFO) == 56, "private key info 56");
_Static_assert(sizeof(G_CRYPT_PKCS8_IMPORT_PARAMS) == 48, "pkcs8 import params 48");

typedef BOOL (WINAPI *fn_CryptSignMessageWithKey)(
    const void *, const BYTE *, DWORD, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptVerifyMessageSignatureWithKey)(
    const void *, PCERT_PUBLIC_KEY_INFO, const BYTE *, DWORD, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptEncryptMessage)(
    const void *, DWORD, PCCERT_CONTEXT *, const BYTE *, DWORD, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptDecryptMessage)(
    const void *, const BYTE *, DWORD, BYTE *, DWORD *, PCCERT_CONTEXT *);
typedef BOOL (WINAPI *fn_CryptSignMessage)(
    const void *, BOOL, DWORD, const BYTE *[], DWORD[], BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptSignAndEncryptMessage)(
    const void *, const void *, DWORD, PCCERT_CONTEXT *, const BYTE *, DWORD, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptDecryptAndVerifyMessageSignature)(
    const void *, const void *, DWORD, const BYTE *, DWORD, BYTE *, DWORD *,
    PCCERT_CONTEXT *, PCCERT_CONTEXT *);
typedef BOOL (WINAPI *fn_CryptMsgCountersignEncoded)(
    DWORD, PBYTE, DWORD, DWORD, const void *, PBYTE, PDWORD);
typedef BOOL (WINAPI *fn_CryptMsgVerifyCountersignatureEncoded)(
    HCRYPTPROV, DWORD, PBYTE, DWORD, PBYTE, DWORD, PCERT_INFO);
typedef BOOL (WINAPI *fn_CryptExportPKCS8)(
    HCRYPTPROV, DWORD, LPSTR, DWORD, void *, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptImportPKCS8)(
    G_CRYPT_PKCS8_IMPORT_PARAMS, DWORD, HCRYPTPROV *, void *);

typedef PCCERT_CONTEXT (WINAPI *fn_CertCreateSelfSignCertificate)(
    HCRYPTPROV, PCERT_NAME_BLOB, DWORD, void *, void *, void *, void *, void *);
typedef BOOL (WINAPI *fn_CertFreeCertificateContext)(PCCERT_CONTEXT);
typedef HCERTSTORE (WINAPI *fn_CertOpenStore)(LPCSTR, DWORD, HCRYPTPROV, DWORD, const void *);
typedef BOOL (WINAPI *fn_CertCloseStore)(HCERTSTORE, DWORD);
typedef BOOL (WINAPI *fn_CertAddCertificateContextToStore)(
    HCERTSTORE, PCCERT_CONTEXT, DWORD, PCCERT_CONTEXT *);
typedef BOOL (WINAPI *fn_CryptAcquireCertificatePrivateKey)(
    PCCERT_CONTEXT, DWORD, void *, HCRYPTPROV *, DWORD *, BOOL *);
typedef BOOL (WINAPI *fn_CryptExportPublicKeyInfo)(
    HCRYPTPROV, DWORD, DWORD, PCERT_PUBLIC_KEY_INFO, DWORD *);
typedef HCRYPTMSG (WINAPI *fn_CryptMsgOpenToDecode)(
    DWORD, DWORD, DWORD, HCRYPTPROV, PCERT_INFO, void *);
typedef BOOL (WINAPI *fn_CryptMsgUpdate)(HCRYPTMSG, const BYTE *, DWORD, BOOL);
typedef BOOL (WINAPI *fn_CryptMsgGetParam)(HCRYPTMSG, DWORD, DWORD, void *, DWORD *);
typedef BOOL (WINAPI *fn_CryptMsgClose)(HCRYPTMSG);

typedef BOOL (WINAPI *fn_CryptAcquireContextW)(HCRYPTPROV *, LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef BOOL (WINAPI *fn_CryptReleaseContext)(HCRYPTPROV, DWORD);
typedef BOOL (WINAPI *fn_CryptGenKey)(HCRYPTPROV, ALG_ID, DWORD, HCRYPTKEY *);
typedef BOOL (WINAPI *fn_CryptDestroyKey)(HCRYPTKEY);

#define GET(mod, ty, name) ty p##name = (ty)(void *)GetProcAddress((mod), #name); CHECK(p##name)

typedef struct {
    HCRYPTPROV prov;
    DWORD calls;
} ResolveCtx;

static BOOL WINAPI guest_resolve_prov(
    G_CRYPT_PRIVATE_KEY_INFO *pki, HCRYPTPROV *ph_prov, LPVOID ctx_void) {
    ResolveCtx *ctx = (ResolveCtx *)ctx_void;
    if (!pki || !ph_prov || !ctx || pki->Version != 0 || !pki->Algorithm.pszObjId)
        return FALSE;
    if (strcmp(pki->Algorithm.pszObjId, G_OID_RSA_RSA) != 0 || pki->PrivateKey.cbData == 0)
        return FALSE;
    ctx->calls++;
    *ph_prov = ctx->prov;
    return TRUE;
}

typedef struct {
    BYTE mask;
    DWORD calls;
} DecryptCtx;

static BOOL WINAPI guest_decrypt_key(
    CRYPT_ALGORITHM_IDENTIFIER alg,
    CRYPT_DATA_BLOB enc,
    BYTE *clear,
    DWORD *clear_len,
    LPVOID ctx_void) {
    DecryptCtx *ctx = (DecryptCtx *)ctx_void;
    if (!alg.pszObjId || strcmp(alg.pszObjId, G_OID_AES256_CBC) != 0 || !clear_len || !ctx)
        return FALSE;
    ctx->calls++;
    if (!clear) {
        *clear_len = enc.cbData;
        return TRUE;
    }
    if (*clear_len < enc.cbData) {
        *clear_len = enc.cbData;
        return FALSE;
    }
    for (DWORD i = 0; i < enc.cbData; i++)
        clear[i] = enc.pbData[i] ^ ctx->mask;
    *clear_len = enc.cbData;
    return TRUE;
}

static DWORD put_der_len(BYTE *dst, DWORD len) {
    if (len < 128) {
        dst[0] = (BYTE)len;
        return 1;
    }
    if (len < 256) {
        dst[0] = 0x81;
        dst[1] = (BYTE)len;
        return 2;
    }
    dst[0] = 0x82;
    dst[1] = (BYTE)(len >> 8);
    dst[2] = (BYTE)(len & 0xFF);
    return 3;
}

static DWORD build_encrypted_pkcs8(const BYTE *plain, DWORD plain_len, BYTE mask, BYTE *out) {
    // AlgorithmIdentifier: SEQUENCE { OID aes256-CBC, OCTET STRING 16x00 }
    static const BYTE alg_der[] = {
        0x30, 0x1D,
        0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2A,
        0x04, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    };
    BYTE oct_hdr[4];
    oct_hdr[0] = 0x04;
    DWORD oct_hdr_len = 1 + put_der_len(oct_hdr + 1, plain_len);
    DWORD body_len = (DWORD)sizeof(alg_der) + oct_hdr_len + plain_len;

    DWORD pos = 0;
    out[pos++] = 0x30;
    pos += put_der_len(out + pos, body_len);
    memcpy(out + pos, alg_der, sizeof(alg_der));
    pos += (DWORD)sizeof(alg_der);
    memcpy(out + pos, oct_hdr, oct_hdr_len);
    pos += oct_hdr_len;
    for (DWORD i = 0; i < plain_len; i++)
        out[pos + i] = plain[i] ^ mask;
    return pos + plain_len;
}

int main(void) {
    HMODULE crypt32 = LoadLibraryW(L"crypt32.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(crypt32 && advapi32 && is_port_builtin(crypt32) && is_port_builtin(advapi32));

    GET(crypt32, fn_CryptSignMessageWithKey, CryptSignMessageWithKey);
    GET(crypt32, fn_CryptVerifyMessageSignatureWithKey, CryptVerifyMessageSignatureWithKey);
    GET(crypt32, fn_CryptEncryptMessage, CryptEncryptMessage);
    GET(crypt32, fn_CryptDecryptMessage, CryptDecryptMessage);
    GET(crypt32, fn_CryptSignMessage, CryptSignMessage);
    GET(crypt32, fn_CryptSignAndEncryptMessage, CryptSignAndEncryptMessage);
    GET(crypt32, fn_CryptDecryptAndVerifyMessageSignature, CryptDecryptAndVerifyMessageSignature);
    GET(crypt32, fn_CryptMsgCountersignEncoded, CryptMsgCountersignEncoded);
    GET(crypt32, fn_CryptMsgVerifyCountersignatureEncoded, CryptMsgVerifyCountersignatureEncoded);
    GET(crypt32, fn_CryptExportPKCS8, CryptExportPKCS8);
    GET(crypt32, fn_CryptImportPKCS8, CryptImportPKCS8);
    GET(crypt32, fn_CertCreateSelfSignCertificate, CertCreateSelfSignCertificate);
    GET(crypt32, fn_CertFreeCertificateContext, CertFreeCertificateContext);
    GET(crypt32, fn_CertOpenStore, CertOpenStore);
    GET(crypt32, fn_CertCloseStore, CertCloseStore);
    GET(crypt32, fn_CertAddCertificateContextToStore, CertAddCertificateContextToStore);
    GET(crypt32, fn_CryptAcquireCertificatePrivateKey, CryptAcquireCertificatePrivateKey);
    GET(crypt32, fn_CryptExportPublicKeyInfo, CryptExportPublicKeyInfo);
    GET(crypt32, fn_CryptMsgOpenToDecode, CryptMsgOpenToDecode);
    GET(crypt32, fn_CryptMsgUpdate, CryptMsgUpdate);
    GET(crypt32, fn_CryptMsgGetParam, CryptMsgGetParam);
    GET(crypt32, fn_CryptMsgClose, CryptMsgClose);

    GET(advapi32, fn_CryptAcquireContextW, CryptAcquireContextW);
    GET(advapi32, fn_CryptReleaseContext, CryptReleaseContext);
    GET(advapi32, fn_CryptGenKey, CryptGenKey);
    GET(advapi32, fn_CryptDestroyKey, CryptDestroyKey);

    const DWORD enc = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
    const WCHAR *prov_name = L"Microsoft Enhanced RSA and AES Cryptographic Provider";

    // 1. CryptSignMessageWithKey (both 56B and 80B structs, unaligned I/O, negatives)
    HCRYPTPROV h_prov = 0;
    CHECK(pCryptAcquireContextW(&h_prov, NULL, prov_name, 24, CRYPT_VERIFYCONTEXT));
    HCRYPTKEY h_key = 0;
    CHECK(pCryptGenKey(h_prov, AT_KEYEXCHANGE, (1024u << 16) | CRYPT_EXPORTABLE, &h_key));
    CHECK(pCryptDestroyKey(h_key));

    BYTE spki_buf[1024];
    DWORD spki_len = sizeof(spki_buf);
    CHECK(pCryptExportPublicKeyInfo(
        h_prov, AT_KEYEXCHANGE, X509_ASN_ENCODING, (PCERT_PUBLIC_KEY_INFO)spki_buf, &spki_len));

    G_CRYPT_KEY_SIGN_MESSAGE_PARA_80 ksp = {0};
    ksp.base.cbSize = sizeof(ksp);
    ksp.base.dwMsgAndCertEncodingType = enc;
    ksp.base.hCryptProv = h_prov;
    ksp.base.dwKeySpec = AT_KEYEXCHANGE;
    ksp.base.HashAlgorithm.pszObjId = (LPSTR)G_OID_SHA256;
    ksp.PubKeyAlgorithm.pszObjId = (LPSTR)G_OID_RSA_RSA;

    BYTE ksp_raw[sizeof(ksp) + 2];
    memset(ksp_raw, 0x55, sizeof(ksp_raw));
    memcpy(ksp_raw + 1, &ksp, sizeof(ksp));

    BYTE len_raw[6];
    memset(len_raw, 0xA5, sizeof(len_raw));
    DWORD zero = 0;
    memcpy(len_raw + 1, &zero, sizeof(zero));

    const BYTE payload1[] = "guest-key-signed-cms-message";
    CHECK(pCryptSignMessageWithKey(
        ksp_raw + 1, payload1, sizeof(payload1) - 1, NULL, (DWORD *)(len_raw + 1)));
    CHECK(len_raw[0] == 0xA5 && len_raw[5] == 0xA5);
    DWORD sig1_len = 0;
    memcpy(&sig1_len, len_raw + 1, sizeof(sig1_len));
    CHECK(sig1_len > 64 && sig1_len < 2048);

    BYTE sig1[2048];
    DWORD small1 = sig1_len - 1;
    CHECK(!pCryptSignMessageWithKey(ksp_raw + 1, payload1, sizeof(payload1) - 1, sig1, &small1));
    CHECK(GetLastError() == ERROR_MORE_DATA && small1 == sig1_len);
    CHECK(pCryptSignMessageWithKey(ksp_raw + 1, payload1, sizeof(payload1) - 1, sig1, &sig1_len));

    CRYPT_KEY_VERIFY_MESSAGE_PARA kvp = {0};
    kvp.cbSize = sizeof(kvp);
    kvp.dwMsgEncodingType = enc;
    BYTE dec1[64];
    DWORD dec1_len = sizeof(dec1);
    CHECK(pCryptVerifyMessageSignatureWithKey(
        &kvp, (PCERT_PUBLIC_KEY_INFO)spki_buf, sig1, sig1_len, dec1, &dec1_len));
    CHECK(dec1_len == sizeof(payload1) - 1 && memcmp(dec1, payload1, dec1_len) == 0);

    // 56-byte legacy struct also works; mismatched PubKeyAlgorithm fails.
    G_CRYPT_KEY_SIGN_MESSAGE_PARA_56 ksp56 = ksp.base;
    ksp56.cbSize = sizeof(ksp56);
    DWORD sig56_len = sizeof(sig1);
    CHECK(pCryptSignMessageWithKey(&ksp56, payload1, sizeof(payload1) - 1, sig1, &sig56_len));
    dec1_len = sizeof(dec1);
    CHECK(pCryptVerifyMessageSignatureWithKey(
        &kvp, (PCERT_PUBLIC_KEY_INFO)spki_buf, sig1, sig56_len, dec1, &dec1_len));
    CHECK(dec1_len == sizeof(payload1) - 1 && memcmp(dec1, payload1, dec1_len) == 0);

    ksp.PubKeyAlgorithm.pszObjId = (LPSTR)G_OID_EC_PUBKEY;
    DWORD bad_len = 0;
    CHECK(!pCryptSignMessageWithKey(&ksp, payload1, sizeof(payload1) - 1, NULL, &bad_len));
    CHECK(GetLastError() == G_CRYPT_E_UNKNOWN_ALGO);
    ksp56.cbSize = 12;
    CHECK(!pCryptSignMessageWithKey(&ksp56, payload1, sizeof(payload1) - 1, NULL, &bad_len));
    CHECK(GetLastError() == G_E_INVALIDARG);

    // 2. CryptDecryptMessage (IssuerAndSerial & SKI, 24B & 32B structs, negatives)
    BYTE subj_der[] = {0x30, 0x00};
    CERT_NAME_BLOB subj = {sizeof(subj_der), subj_der};
    PCCERT_CONTEXT recip = pCertCreateSelfSignCertificate(0, &subj, 0, NULL, NULL, NULL, NULL, NULL);
    PCCERT_CONTEXT signer = pCertCreateSelfSignCertificate(0, &subj, 0, NULL, NULL, NULL, NULL, NULL);
    PCCERT_CONTEXT other = pCertCreateSelfSignCertificate(0, &subj, 0, NULL, NULL, NULL, NULL, NULL);
    CHECK(recip && signer && other);

    HCERTSTORE recip_store = pCertOpenStore((LPCSTR)2, 0, 0, 0, NULL);
    HCERTSTORE other_store = pCertOpenStore((LPCSTR)2, 0, 0, 0, NULL);
    CHECK(recip_store && other_store);
    CHECK(pCertAddCertificateContextToStore(recip_store, recip, CERT_STORE_ADD_ALWAYS, NULL));
    CHECK(pCertAddCertificateContextToStore(other_store, other, CERT_STORE_ADD_ALWAYS, NULL));

    G_CRYPT_ENCRYPT_MESSAGE_PARA_56 ep = {0};
    ep.cbSize = sizeof(ep);
    ep.dwMsgEncodingType = enc;
    ep.ContentEncryptionAlgorithm.pszObjId = (LPSTR)G_OID_AES256_CBC;
    PCCERT_CONTEXT recips[] = {recip};
    const BYTE secret[] = "guest-enveloped-secret-bytes";
    BYTE env_blob[4096];
    DWORD env_len = sizeof(env_blob);
    CHECK(pCryptEncryptMessage(&ep, 1, recips, secret, sizeof(secret) - 1, env_blob, &env_len));

    HCERTSTORE stores[] = {recip_store};
    G_CRYPT_DECRYPT_MESSAGE_PARA_32 dp = {sizeof(dp), enc, 1, stores, G_CRYPT_MESSAGE_SILENT_KEYSET};
    BYTE dp_raw[sizeof(dp) + 2];
    memset(dp_raw, 0x55, sizeof(dp_raw));
    memcpy(dp_raw + 1, &dp, sizeof(dp));

    DWORD dec_len = 0;
    CHECK(pCryptDecryptMessage(dp_raw + 1, env_blob, env_len, NULL, &dec_len, NULL));
    CHECK(dec_len == sizeof(secret) - 1);

    BYTE dec_buf[64];
    memset(dec_buf, 0xCC, sizeof(dec_buf));
    DWORD too_small = dec_len - 1;
    PCCERT_CONTEXT xchg = (PCCERT_CONTEXT)(uintptr_t)1;
    CHECK(!pCryptDecryptMessage(dp_raw + 1, env_blob, env_len, dec_buf, &too_small, &xchg));
    CHECK(GetLastError() == ERROR_MORE_DATA && too_small == dec_len && xchg == NULL);

    CHECK(pCryptDecryptMessage(dp_raw + 1, env_blob, env_len, dec_buf + 1, &dec_len, &xchg));
    CHECK(dec_buf[0] == 0xCC && dec_buf[1 + dec_len] == 0xCC);
    CHECK(dec_len == sizeof(secret) - 1 && memcmp(dec_buf + 1, secret, dec_len) == 0 && xchg != NULL);
    CHECK(pCertFreeCertificateContext(xchg));

    // Also test SKI recipient encryption/decryption with 24B struct.
    ep.dwFlags = G_CRYPT_MESSAGE_KEYID_RECIPIENT;
    BYTE ski_blob[4096];
    DWORD ski_len = sizeof(ski_blob);
    CHECK(pCryptEncryptMessage(&ep, 1, recips, secret, sizeof(secret) - 1, ski_blob, &ski_len));
    G_CRYPT_DECRYPT_MESSAGE_PARA_24 dp24 = {sizeof(dp24), enc, 1, stores};
    dec_len = sizeof(dec_buf);
    CHECK(pCryptDecryptMessage(&dp24, ski_blob, ski_len, dec_buf, &dec_len, NULL));
    CHECK(dec_len == sizeof(secret) - 1 && memcmp(dec_buf, secret, dec_len) == 0);
    ep.dwFlags = 0;

    // Negatives: wrong store, invalid flags, wrong message type (SignedData).
    HCERTSTORE wrong_stores[] = {other_store};
    G_CRYPT_DECRYPT_MESSAGE_PARA_24 dp_wrong = {sizeof(dp_wrong), enc, 1, wrong_stores};
    dec_len = sizeof(dec_buf);
    CHECK(!pCryptDecryptMessage(&dp_wrong, env_blob, env_len, dec_buf, &dec_len, NULL));
    CHECK(GetLastError() == G_CRYPT_E_NO_DECRYPT_CERT);
    dp.dwFlags = 0x100;
    CHECK(!pCryptDecryptMessage(&dp, env_blob, env_len, NULL, &dec_len, NULL));
    CHECK(GetLastError() == G_E_INVALIDARG);
    dp.dwFlags = G_CRYPT_MESSAGE_SILENT_KEYSET;
    CHECK(!pCryptDecryptMessage(&dp24, sig1, sig56_len, NULL, &dec_len, NULL));
    CHECK(GetLastError() == G_CRYPT_E_INVALID_MSG_TYPE);

    // 3. CryptSignAndEncryptMessage + CryptDecryptAndVerifyMessageSignature
    PCCERT_CONTEXT msg_certs[] = {signer};
    CRYPT_SIGN_MESSAGE_PARA sp = {0};
    sp.cbSize = sizeof(sp);
    sp.dwMsgEncodingType = enc;
    sp.pSigningCert = signer;
    sp.HashAlgorithm.pszObjId = (LPSTR)G_OID_SHA256;
    sp.cMsgCert = 1;
    sp.rgpMsgCert = msg_certs;

    const BYTE combo_msg[] = "guest-signed-and-encrypted-cms";
    DWORD combo_len = 0;
    CHECK(pCryptSignAndEncryptMessage(
        &sp, &ep, 1, recips, combo_msg, sizeof(combo_msg) - 1, NULL, &combo_len));
    CHECK(combo_len > 128 && combo_len < 8192);
    BYTE combo_blob[8192];
    CHECK(pCryptSignAndEncryptMessage(
        &sp, &ep, 1, recips, combo_msg, sizeof(combo_msg) - 1, combo_blob, &combo_len));

    CRYPT_VERIFY_MESSAGE_PARA vp = {0};
    vp.cbSize = sizeof(vp);
    vp.dwMsgAndCertEncodingType = enc;
    BYTE combo_out[64];
    DWORD combo_out_len = sizeof(combo_out);
    PCCERT_CONTEXT out_xchg = NULL;
    PCCERT_CONTEXT out_signer = NULL;
    CHECK(pCryptDecryptAndVerifyMessageSignature(
        &dp24, &vp, 0, combo_blob, combo_len, combo_out, &combo_out_len, &out_xchg, &out_signer));
    CHECK(combo_out_len == sizeof(combo_msg) - 1 &&
          memcmp(combo_out, combo_msg, combo_out_len) == 0);
    CHECK(out_xchg != NULL && out_signer != NULL);
    CHECK(pCertFreeCertificateContext(out_xchg));
    CHECK(pCertFreeCertificateContext(out_signer));

    // Negative: decrypting plain EnvelopedData (not signed) fails & leaves certs NULL.
    out_xchg = (PCCERT_CONTEXT)(uintptr_t)1;
    out_signer = (PCCERT_CONTEXT)(uintptr_t)1;
    combo_out_len = sizeof(combo_out);
    CHECK(!pCryptDecryptAndVerifyMessageSignature(
        &dp24, &vp, 0, env_blob, env_len, combo_out, &combo_out_len, &out_xchg, &out_signer));
    CHECK(out_xchg == NULL && out_signer == NULL);

    // 4. CryptMsgCountersignEncoded -> CryptMsgVerifyCountersignatureEncoded
    const BYTE *chunks[] = {combo_msg};
    DWORD chunk_lens[] = {sizeof(combo_msg) - 1};
    BYTE signed_only[4096];
    DWORD signed_only_len = sizeof(signed_only);
    CHECK(pCryptSignMessage(&sp, FALSE, 1, chunks, chunk_lens, signed_only, &signed_only_len));

    HCRYPTMSG hmsg = pCryptMsgOpenToDecode(enc, 0, 0, 0, NULL, NULL);
    CHECK(hmsg != NULL);
    CHECK(pCryptMsgUpdate(hmsg, signed_only, signed_only_len, TRUE));
    BYTE orig_si[2048];
    DWORD orig_si_len = sizeof(orig_si);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_ENCODED_SIGNER, 0, orig_si, &orig_si_len));
    CHECK(pCryptMsgClose(hmsg));

    // Countersign using a fresh self-signed cert's acquired private key.
    PCCERT_CONTEXT cs_cert = pCertCreateSelfSignCertificate(
        0, &subj, 0, NULL, NULL, NULL, NULL, NULL);
    CHECK(cs_cert != NULL);
    HCRYPTPROV cs_prov = 0;
    DWORD cs_spec = 0;
    BOOL cs_free = FALSE;
    CHECK(pCryptAcquireCertificatePrivateKey(cs_cert, 0, NULL, &cs_prov, &cs_spec, &cs_free));
    CHECK(cs_prov != 0);

    BYTE utc_time[] = {
        0x17, 0x0D, '2', '6', '1', '2', '1', '3', '1', '2', '0', '0', '0', '0', 'Z'
    };
    CRYPT_ATTR_BLOB time_blob = {sizeof(utc_time), utc_time};
    CRYPT_ATTRIBUTE cs_auth = {(LPSTR)G_OID_SIGNING_TIME, 1, &time_blob};
    G_CMSG_SIGNER_ENCODE_INFO_96 cs_info = {0};
    cs_info.cbSize = sizeof(cs_info);
    cs_info.pCertInfo = cs_cert->pCertInfo;
    cs_info.hCryptProv = cs_prov;
    cs_info.dwKeySpec = cs_spec;
    cs_info.HashAlgorithm.pszObjId = (LPSTR)G_OID_SHA256;
    cs_info.cAuthAttr = 1;
    cs_info.rgAuthAttr = &cs_auth;

    DWORD cs_len = 0;
    CHECK(pCryptMsgCountersignEncoded(enc, orig_si, orig_si_len, 1, &cs_info, NULL, &cs_len));
    CHECK(cs_len > 64 && cs_len < 2048);
    BYTE cs_blob[2048];
    DWORD cs_small = cs_len - 1;
    CHECK(!pCryptMsgCountersignEncoded(enc, orig_si, orig_si_len, 1, &cs_info, cs_blob, &cs_small));
    CHECK(GetLastError() == ERROR_MORE_DATA && cs_small == cs_len);
    CHECK(pCryptMsgCountersignEncoded(enc, orig_si, orig_si_len, 1, &cs_info, cs_blob, &cs_len));
    CHECK(pCryptMsgVerifyCountersignatureEncoded(
        0, enc, orig_si, orig_si_len, cs_blob, cs_len, cs_cert->pCertInfo));

    // Negative: cCountersigners != 1, bad DER SignerInfo, forbidden contentType auth attr.
    CHECK(!pCryptMsgCountersignEncoded(enc, orig_si, orig_si_len, 2, &cs_info, NULL, &bad_len));
    CHECK(GetLastError() == G_E_INVALIDARG);
    BYTE bad_si[] = {0x30, 0x01, 0x05};
    CHECK(!pCryptMsgCountersignEncoded(enc, bad_si, sizeof(bad_si), 1, &cs_info, NULL, &bad_len));
    CHECK(GetLastError() == G_CRYPT_E_UNEXPECTED_ENCODING);
    CRYPT_ATTRIBUTE forbidden_attr = {(LPSTR)G_OID_CONTENT_TYPE, 1, &time_blob};
    cs_info.rgAuthAttr = &forbidden_attr;
    CHECK(!pCryptMsgCountersignEncoded(enc, orig_si, orig_si_len, 1, &cs_info, NULL, &bad_len));
    CHECK(GetLastError() == G_E_INVALIDARG);
    if (cs_free)
        CHECK(pCryptReleaseContext(cs_prov, 0));
    CHECK(pCertFreeCertificateContext(cs_cert));

    // 5. CryptExportPKCS8 + CryptImportPKCS8 (plaintext + EncryptedPrivateKeyInfo callbacks)
    DWORD pkcs8_len = 0;
    CHECK(pCryptExportPKCS8(
        h_prov, AT_KEYEXCHANGE, (LPSTR)G_OID_RSA_RSA, 0, NULL, NULL, &pkcs8_len));
    CHECK(pkcs8_len > 200 && pkcs8_len < 4096);
    BYTE pkcs8_buf[4096];
    DWORD pkcs8_small = pkcs8_len - 1;
    CHECK(!pCryptExportPKCS8(
        h_prov, AT_KEYEXCHANGE, (LPSTR)G_OID_RSA_RSA, G_CRYPT_EXPORT_PKCS8_FLAG, NULL,
        pkcs8_buf, &pkcs8_small));
    CHECK(GetLastError() == ERROR_MORE_DATA && pkcs8_small == pkcs8_len);
    CHECK(pCryptExportPKCS8(
        h_prov, AT_KEYEXCHANGE, (LPSTR)G_OID_RSA_RSA, G_CRYPT_EXPORT_PKCS8_FLAG, NULL,
        pkcs8_buf, &pkcs8_len));

    // Plaintext import (by-value 48B struct) + re-export byte-for-byte parity.
    G_CRYPT_PKCS8_IMPORT_PARAMS imp_plain = {0};
    imp_plain.PrivateKey.cbData = pkcs8_len;
    imp_plain.PrivateKey.pbData = pkcs8_buf;
    HCRYPTPROV imp_prov = 0;
    CHECK(pCryptImportPKCS8(imp_plain, CRYPT_EXPORTABLE, &imp_prov, NULL));
    CHECK(imp_prov != 0);

    BYTE re_pkcs8[4096];
    DWORD re_len = sizeof(re_pkcs8);
    CHECK(pCryptExportPKCS8(
        imp_prov, AT_KEYEXCHANGE, (LPSTR)G_OID_RSA_RSA, G_CRYPT_EXPORT_PKCS8_FLAG, NULL,
        re_pkcs8, &re_len));
    CHECK(re_len == pkcs8_len && memcmp(re_pkcs8, pkcs8_buf, pkcs8_len) == 0);

    // Imported key signs a message verifiable by original SPKI.
    G_CRYPT_KEY_SIGN_MESSAGE_PARA_56 imp_ksp = {0};
    imp_ksp.cbSize = sizeof(imp_ksp);
    imp_ksp.dwMsgAndCertEncodingType = enc;
    imp_ksp.hCryptProv = imp_prov;
    imp_ksp.dwKeySpec = AT_KEYEXCHANGE;
    imp_ksp.HashAlgorithm.pszObjId = (LPSTR)G_OID_SHA256;
    DWORD imp_sig_len = sizeof(sig1);
    CHECK(pCryptSignMessageWithKey(&imp_ksp, payload1, sizeof(payload1) - 1, sig1, &imp_sig_len));
    dec1_len = sizeof(dec1);
    CHECK(pCryptVerifyMessageSignatureWithKey(
        &kvp, (PCERT_PUBLIC_KEY_INFO)spki_buf, sig1, imp_sig_len, dec1, &dec1_len));
    CHECK(dec1_len == sizeof(payload1) - 1 && memcmp(dec1, payload1, dec1_len) == 0);
    CHECK(pCryptReleaseContext(imp_prov, 0));

    // EncryptedPrivateKeyInfo import using guest decrypt & resolve callbacks.
    BYTE epki_buf[4096];
    DWORD epki_len = build_encrypted_pkcs8(pkcs8_buf, pkcs8_len, 0xA3, epki_buf);
    HCRYPTPROV custom_prov = 0;
    CHECK(pCryptAcquireContextW(&custom_prov, NULL, prov_name, 24, CRYPT_VERIFYCONTEXT));
    ResolveCtx rctx = {custom_prov, 0};
    DecryptCtx dctx = {0xA3, 0};
    G_CRYPT_PKCS8_IMPORT_PARAMS imp_enc = {0};
    imp_enc.PrivateKey.cbData = epki_len;
    imp_enc.PrivateKey.pbData = epki_buf;
    imp_enc.pResolvehCryptProvFunc = guest_resolve_prov;
    imp_enc.pVoidResolveFunc = &rctx;
    imp_enc.pDecryptPrivateKeyFunc = guest_decrypt_key;
    imp_enc.pVoidDecryptFunc = &dctx;
    HCRYPTPROV out_prov = 0;
    CHECK(pCryptImportPKCS8(imp_enc, 0, &out_prov, NULL));
    CHECK(out_prov == custom_prov && rctx.calls == 1 && dctx.calls == 2);
    // Imported with dwFlags=0 (not exportable) -> CryptExportPKCS8 must fail.
    CHECK(!pCryptExportPKCS8(
        custom_prov, AT_KEYEXCHANGE, (LPSTR)G_OID_RSA_RSA, 0, NULL, NULL, &bad_len));
    CHECK(pCryptReleaseContext(custom_prov, 0));

    // PKCS#8 negatives: bad OID, unknown flags, EncryptedPrivateKeyInfo without decrypt callback.
    CHECK(!pCryptExportPKCS8(
        h_prov, AT_KEYEXCHANGE, (LPSTR)G_OID_EC_PUBKEY, 0, NULL, NULL, &bad_len));
    CHECK(GetLastError() == G_CRYPT_E_UNKNOWN_ALGO);
    G_CRYPT_PKCS8_IMPORT_PARAMS imp_no_dec = {0};
    imp_no_dec.PrivateKey.cbData = epki_len;
    imp_no_dec.PrivateKey.pbData = epki_buf;
    CHECK(!pCryptImportPKCS8(imp_no_dec, 0, &out_prov, NULL));
    CHECK(GetLastError() == G_E_INVALIDARG);
    CHECK(!pCryptImportPKCS8(imp_plain, 0x8000, &out_prov, NULL));
    CHECK(GetLastError() == G_E_INVALIDARG);

    CHECK(pCertCloseStore(recip_store, 0));
    CHECK(pCertCloseStore(other_store, 0));
    CHECK(pCertFreeCertificateContext(recip));
    CHECK(pCertFreeCertificateContext(signer));
    CHECK(pCertFreeCertificateContext(other));
    CHECK(pCryptReleaseContext(h_prov, 0));

    puts("PASS zero_cryptmore");
    return 0;
}
