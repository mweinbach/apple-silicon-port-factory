// Win64 guest test for documented ncrypt.dll CNG SSL provider exports
// (sslprovider.h): SslCreateClientAuthHash, SslComputeClientAuthHash,
// SslComputeFinishedHash, SslComputeEapKeyBlock, SslExportKeyingMaterial,
// SslCreateEphemeralKey, SslOpenPrivateKey, SslExportKey, SslImportKey,
// SslGetKeyProperty, SslSignHash, SslVerifySignature, SslGenerateMasterKey,
// SslImportMasterKey, SslGenerateSessionKeys, SslEncryptPacket,
// SslDecryptPacket.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

typedef LONG SECURITY_STATUS;
typedef ULONG_PTR G_NCRYPT_PROV_HANDLE;
typedef ULONG_PTR G_NCRYPT_KEY_HANDLE;
typedef ULONG_PTR G_NCRYPT_HASH_HANDLE;

#define G_ERROR_SUCCESS           ((SECURITY_STATUS)0x00000000L)
#define G_NTE_BAD_DATA            ((SECURITY_STATUS)0x80090005L)
#define G_NTE_BAD_SIGNATURE       ((SECURITY_STATUS)0x80090006L)
#define G_NTE_BAD_FLAGS           ((SECURITY_STATUS)0x80090009L)
#define G_NTE_NO_KEY              ((SECURITY_STATUS)0x8009000DL)
#define G_NTE_NOT_FOUND           ((SECURITY_STATUS)0x80090011L)
#define G_NTE_INVALID_HANDLE      ((SECURITY_STATUS)0x80090026L)
#define G_NTE_INVALID_PARAMETER   ((SECURITY_STATUS)0x80090027L)
#define G_NTE_BUFFER_TOO_SMALL    ((SECURITY_STATUS)0x80090028L)
#define G_NTE_NOT_SUPPORTED       ((SECURITY_STATUS)0x80090029L)

#define G_NCRYPT_SSL_CLIENT_FLAG           0x00000001u
#define G_NCRYPT_SSL_SERVER_FLAG           0x00000002u
#define G_NCRYPT_SSL_SIGN_INCLUDE_HASHOID  0x00000001u

#define G_NCRYPTBUFFER_VERSION             0u
#define G_NCRYPTBUFFER_SSL_CLIENT_RANDOM   20u
#define G_NCRYPTBUFFER_SSL_SERVER_RANDOM   21u
#define G_NCRYPTBUFFER_SSL_HIGHEST_VERSION 22u
#define G_NCRYPTBUFFER_SSL_CLEAR_KEY       23u
#define G_NCRYPTBUFFER_SSL_SESSION_HASH    25u

#define G_CT_HANDSHAKE                     22u
#define G_CT_APPLICATIONDATA               23u
#define G_TLS_CURVE_SECP256R1              23u

typedef struct {
    ULONG cbBuffer;
    ULONG BufferType;
    PVOID pvBuffer;
} G_NCryptBuffer;

typedef struct {
    ULONG ulVersion;
    ULONG cBuffers;
    G_NCryptBuffer *pBuffers;
} G_NCryptBufferDesc;

typedef struct {
    DWORD cbData;
    const BYTE *pbData;
} G_CRYPTOAPI_BLOB;

typedef struct {
    LPCSTR pszObjId;
    G_CRYPTOAPI_BLOB Parameters;
} G_CRYPT_ALGORITHM_IDENTIFIER;

typedef struct {
    DWORD dwCertEncodingType;
    BYTE *pbCertEncoded;
    DWORD cbCertEncoded;
    void *pCertInfo;
    void *hCertStore;
} G_CERT_CONTEXT;

_Static_assert(sizeof(G_NCryptBuffer) == 16, "Win64 NCryptBuffer size");
_Static_assert(sizeof(G_NCryptBufferDesc) == 16, "Win64 NCryptBufferDesc size");
_Static_assert(sizeof(G_CERT_CONTEXT) == 40, "Win64 CERT_CONTEXT size");
_Static_assert(offsetof(G_CERT_CONTEXT, pbCertEncoded) == 8, "pbCertEncoded offset");
_Static_assert(offsetof(G_CERT_CONTEXT, cbCertEncoded) == 16, "cbCertEncoded offset");

typedef SECURITY_STATUS (WINAPI *fn_ssl_open_prov)(G_NCRYPT_PROV_HANDLE *, LPCWSTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_free_obj)(ULONG_PTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_free_buf)(PVOID);
typedef SECURITY_STATUS (WINAPI *fn_ssl_enum_suites)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, void **, void **, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_create_hh)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_HASH_HANDLE *, DWORD, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_hash_hs)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_HASH_HANDLE, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_compute_sh)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_HASH_HANDLE, DWORD, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_create_ca)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_HASH_HANDLE *, DWORD, DWORD, LPCWSTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_compute_ca)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, G_NCRYPT_HASH_HANDLE, LPCWSTR, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_compute_fin)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, G_NCRYPT_HASH_HANDLE, BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_compute_eap)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, const BYTE *, DWORD, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_export_ekm)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, LPCSTR, const BYTE *, DWORD, const BYTE *, WORD, BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_create_eph)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE *, DWORD, DWORD, DWORD, DWORD, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_open_priv)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE *, const void *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_export_key)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, LPCWSTR, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_import_key)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE *, LPCWSTR, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_get_key_prop)(G_NCRYPT_KEY_HANDLE, LPCWSTR, BYTE **, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_sign_hash)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, const BYTE *, DWORD, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_verify_sig)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, const BYTE *, DWORD, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_gen_master)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, G_NCRYPT_KEY_HANDLE, G_NCRYPT_KEY_HANDLE *, DWORD, DWORD, const G_NCryptBufferDesc *, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_imp_master)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, G_NCRYPT_KEY_HANDLE *, DWORD, DWORD, const G_NCryptBufferDesc *, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_gen_sess)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, G_NCRYPT_KEY_HANDLE *, G_NCRYPT_KEY_HANDLE *, const G_NCryptBufferDesc *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_enc_pkt)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, const BYTE *, DWORD, BYTE *, DWORD, DWORD *, ULONGLONG, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_dec_pkt)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, const BYTE *, DWORD, BYTE *, DWORD, DWORD *, ULONGLONG, DWORD);

typedef SECURITY_STATUS (WINAPI *fn_ncrypt_open_prov)(G_NCRYPT_PROV_HANDLE *, LPCWSTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_create_key)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE *, LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_finalize_key)(G_NCRYPT_KEY_HANDLE, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_free_obj)(ULONG_PTR);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_free_buf)(PVOID);

typedef G_CERT_CONTEXT *(WINAPI *fn_cert_self_sign)(ULONG_PTR, const void *, DWORD, const void *, const void *, const void *, const void *, const void *);
typedef G_CERT_CONTEXT *(WINAPI *fn_cert_create)(DWORD, const BYTE *, DWORD);
typedef BOOL (WINAPI *fn_cert_free)(const void *);

#define BIND(mod, type, name) type p##name = (type)(void *)GetProcAddress((mod), #name); CHECK(p##name)

static int hex_eq(const BYTE *buf, size_t len, const char *hex) {
    if (strlen(hex) != len * 2) return 0;
    for (size_t i = 0; i < len; i++) {
        char pair[3] = { hex[i * 2], hex[i * 2 + 1], 0 };
        unsigned long v = strtoul(pair, NULL, 16);
        if (buf[i] != (BYTE)v) return 0;
    }
    return 1;
}

int main(void) {
    HMODULE ncrypt = LoadLibraryA("ncrypt.dll");
    HMODULE crypt32 = LoadLibraryA("crypt32.dll");
    CHECK(ncrypt && crypt32);

    BIND(ncrypt, fn_ssl_open_prov, SslOpenProvider);
    BIND(ncrypt, fn_ssl_free_obj, SslFreeObject);
    BIND(ncrypt, fn_ssl_free_buf, SslFreeBuffer);
    BIND(ncrypt, fn_ssl_enum_suites, SslEnumCipherSuites);
    BIND(ncrypt, fn_ssl_create_hh, SslCreateHandshakeHash);
    BIND(ncrypt, fn_ssl_hash_hs, SslHashHandshake);
    BIND(ncrypt, fn_ssl_compute_sh, SslComputeSessionHash);
    BIND(ncrypt, fn_ssl_create_ca, SslCreateClientAuthHash);
    BIND(ncrypt, fn_ssl_compute_ca, SslComputeClientAuthHash);
    BIND(ncrypt, fn_ssl_compute_fin, SslComputeFinishedHash);
    BIND(ncrypt, fn_ssl_compute_eap, SslComputeEapKeyBlock);
    BIND(ncrypt, fn_ssl_export_ekm, SslExportKeyingMaterial);
    BIND(ncrypt, fn_ssl_create_eph, SslCreateEphemeralKey);
    BIND(ncrypt, fn_ssl_open_priv, SslOpenPrivateKey);
    BIND(ncrypt, fn_ssl_export_key, SslExportKey);
    BIND(ncrypt, fn_ssl_import_key, SslImportKey);
    BIND(ncrypt, fn_ssl_get_key_prop, SslGetKeyProperty);
    BIND(ncrypt, fn_ssl_sign_hash, SslSignHash);
    BIND(ncrypt, fn_ssl_verify_sig, SslVerifySignature);
    BIND(ncrypt, fn_ssl_gen_master, SslGenerateMasterKey);
    BIND(ncrypt, fn_ssl_imp_master, SslImportMasterKey);
    BIND(ncrypt, fn_ssl_gen_sess, SslGenerateSessionKeys);
    BIND(ncrypt, fn_ssl_enc_pkt, SslEncryptPacket);
    BIND(ncrypt, fn_ssl_dec_pkt, SslDecryptPacket);

    BIND(ncrypt, fn_ncrypt_open_prov, NCryptOpenStorageProvider);
    BIND(ncrypt, fn_ncrypt_create_key, NCryptCreatePersistedKey);
    BIND(ncrypt, fn_ncrypt_finalize_key, NCryptFinalizeKey);
    BIND(ncrypt, fn_ncrypt_free_obj, NCryptFreeObject);
    BIND(ncrypt, fn_ncrypt_free_buf, NCryptFreeBuffer);

    BIND(crypt32, fn_cert_self_sign, CertCreateSelfSignCertificate);
    BIND(crypt32, fn_cert_create, CertCreateCertificateContext);
    BIND(crypt32, fn_cert_free, CertFreeCertificateContext);

    G_NCRYPT_PROV_HANDLE prov = 0, other = 0, ksp = 0;
    CHECK(pSslOpenProvider(&prov, NULL, 0) == G_ERROR_SUCCESS && prov != 0);
    CHECK(pSslOpenProvider(&other, NULL, 0) == G_ERROR_SUCCESS && other != 0 && other != prov);
    CHECK(pNCryptOpenStorageProvider(&ksp, NULL, 0) == G_ERROR_SUCCESS && ksp != 0);

    // -----------------------------------------------------------------------
    // 1. Independent RFC 5246 / 7627 / 5705 / 5216 / 5288 / 7905 vectors
    // -----------------------------------------------------------------------
    BYTE pms[48];
    pms[0] = 0x03;
    pms[1] = 0x03;
    for (int i = 2; i < 48; i++) pms[i] = (BYTE)(i - 1);

    BYTE cr[32], sr[32], randoms[64];
    for (int i = 0; i < 32; i++) {
        cr[i] = (BYTE)(0x10 + i);
        sr[i] = (BYTE)(0x30 + i);
    }
    memcpy(randoms, cr, 32);
    memcpy(randoms + 32, sr, 32);

    G_NCryptBuffer kex_bufs[3] = {
        { 32, G_NCRYPTBUFFER_SSL_CLIENT_RANDOM, cr },
        { 32, G_NCRYPTBUFFER_SSL_SERVER_RANDOM, sr },
        { 48, G_NCRYPTBUFFER_SSL_CLEAR_KEY, pms },
    };
    G_NCryptBufferDesc kex_desc = { G_NCRYPTBUFFER_VERSION, 3, kex_bufs };

    G_NCRYPT_KEY_HANDLE mc = 0, ms = 0;
    CHECK(pSslGenerateMasterKey(prov, 0, 0, &mc, 0x0303, 0xC02F, &kex_desc, NULL, 0, NULL, 0) == G_NTE_BAD_FLAGS);
    CHECK(pSslGenerateMasterKey(prov, 0, 0, &mc, 0x0303, 0xC02F, &kex_desc, NULL, 0, NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslGenerateMasterKey(prov, 0, 0, &ms, 0x0303, 0xC02F, &kex_desc, NULL, 0, NULL, G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);
    CHECK(pNCryptFreeObject(mc) == G_NTE_INVALID_HANDLE);

    G_NCRYPT_HASH_HANDLE hh = 0;
    CHECK(pSslCreateHandshakeHash(prov, &hh, 0x0303, 0xC02F, 0) == G_ERROR_SUCCESS);
    const char *transcript = "ClientHelloServerHello";
    CHECK(pSslHashHandshake(prov, hh, (const BYTE *)transcript, (DWORD)strlen(transcript), 0) == G_ERROR_SUCCESS);

    BYTE fin_c[14], fin_s[14];
    memset(fin_c, 0xA5, sizeof(fin_c));
    memset(fin_s, 0xA5, sizeof(fin_s));
    CHECK(pSslComputeFinishedHash(prov, mc, hh, fin_c + 1, 12, 0) == G_NTE_BAD_FLAGS);
    CHECK(pSslComputeFinishedHash(prov, mc, hh, fin_c + 1, 12, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslComputeFinishedHash(prov, ms, hh, fin_s + 1, 12, G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);
    CHECK(hex_eq(fin_c + 1, 12, "37dd1de6b51d0c3b12933915"));
    CHECK(hex_eq(fin_s + 1, 12, "bd195eb45d6e0cf366d21d00"));
    CHECK(fin_c[0] == 0xA5 && fin_c[13] == 0xA5 && fin_s[0] == 0xA5 && fin_s[13] == 0xA5);

    // Extended Master Secret (RFC 7627)
    BYTE sh[32];
    DWORD sh_len = 0;
    CHECK(pSslComputeSessionHash(prov, hh, 0x0303, sh, 32, &sh_len, 0) == G_ERROR_SUCCESS && sh_len == 32);
    CHECK(hex_eq(sh, 32, "1314fc0610c6d9b5ef3668f71239998a8a65a21ad377490bc391888ac80c56a7"));

    G_NCryptBuffer ems_bufs[2] = {
        { 32, G_NCRYPTBUFFER_SSL_SESSION_HASH, sh },
        { 48, G_NCRYPTBUFFER_SSL_CLEAR_KEY, pms },
    };
    G_NCryptBufferDesc ems_desc = { G_NCRYPTBUFFER_VERSION, 2, ems_bufs };
    G_NCRYPT_KEY_HANDLE m_ems = 0;
    CHECK(pSslGenerateMasterKey(prov, 0, 0, &m_ems, 0x0303, 0xC02F, &ems_desc, NULL, 0, NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    BYTE fin_ems[12];
    CHECK(pSslComputeFinishedHash(prov, m_ems, hh, fin_ems, 12, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(hex_eq(fin_ems, 12, "205bb2e5b1964c476b10ec1c"));

    // RFC 5705 SslExportKeyingMaterial
    BYTE ekm0[32], ekm_emp[32], ekm_abc[32];
    const BYTE dummy_ctx[1] = { 0 };
    CHECK(pSslExportKeyingMaterial(prov, mc, "EXPORTER-test", randoms, 64, NULL, 1, ekm0, 32, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslExportKeyingMaterial(prov, mc, "EXPORTER-test", randoms, 64, NULL, 0, ekm0, 32, 0) == G_ERROR_SUCCESS);
    CHECK(hex_eq(ekm0, 32, "bd47d865917a88241fe565d61bcd2ea67956699e56cbb8392285f715897cb3f1"));
    CHECK(pSslExportKeyingMaterial(prov, mc, "EXPORTER-test", randoms, 64, dummy_ctx, 0, ekm_emp, 32, 0) == G_ERROR_SUCCESS);
    CHECK(hex_eq(ekm_emp, 32, "2fb4c2aa20c48e64025f04a29edaf88e89a40179d55ad4b3354841bbe5875ffc"));
    CHECK(pSslExportKeyingMaterial(prov, mc, "EXPORTER-test", randoms, 64, (const BYTE *)"abc", 3, ekm_abc, 32, 0) == G_ERROR_SUCCESS);
    CHECK(hex_eq(ekm_abc, 32, "7ce17aaa5183a06ced5d6a2aaebb63f9a00ccb278fb1b44e8b12eb81bc772a25"));

    // RFC 5216 SslComputeEapKeyBlock (192B: rgbKeys[128] + rgbIVs[64])
    DWORD eap_len = 0;
    CHECK(pSslComputeEapKeyBlock(prov, mc, randoms, 64, NULL, 0, &eap_len, 0) == G_ERROR_SUCCESS && eap_len == 192);
    BYTE eap_raw[194];
    memset(eap_raw, 0x5A, sizeof(eap_raw));
    CHECK(pSslComputeEapKeyBlock(prov, mc, randoms, 64, eap_raw + 1, 191, &eap_len, 0) == G_NTE_BUFFER_TOO_SMALL && eap_len == 192);
    CHECK(pSslComputeEapKeyBlock(prov, mc, randoms, 64, eap_raw + 1, 192, &eap_len, G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);
    CHECK(hex_eq(eap_raw + 1, 16, "94424675e77f6a5694bfaef3a402258b"));
    CHECK(hex_eq(eap_raw + 113, 16, "054d220212c3465be93f1baa266ef530"));
    CHECK(hex_eq(eap_raw + 129, 16, "55ff1224616b7c750fd84ec1f3cebf86"));
    CHECK(hex_eq(eap_raw + 177, 16, "65f9e581e3cbde428df68c4b71fe48c5"));
    CHECK(eap_raw[0] == 0x5A && eap_raw[193] == 0x5A);

    // Session keys + AES-128-GCM packet encrypt/decrypt + tamper/seqnum/CT rejections
    G_NCryptBufferDesc sess_desc = { G_NCRYPTBUFFER_VERSION, 2, kex_bufs };
    G_NCRYPT_KEY_HANDLE c_read = 0, c_write = 0, s_read = 0, s_write = 0;
    BYTE overlap_h[12];
    CHECK(pSslGenerateSessionKeys(prov, mc, (G_NCRYPT_KEY_HANDLE *)overlap_h, (G_NCRYPT_KEY_HANDLE *)(overlap_h + 4), &sess_desc, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslGenerateSessionKeys(prov, mc, &c_read, &c_write, &sess_desc, 0) == G_ERROR_SUCCESS);
    CHECK(pSslGenerateSessionKeys(prov, ms, &s_read, &s_write, &sess_desc, 0) == G_ERROR_SUCCESS);

    const char *payload = "Hello TLS 1.2 AES-GCM!";
    DWORD plen = (DWORD)strlen(payload);
    DWORD ct_len = 0, pt_len = 0;
    BYTE wire[128], pt[128];
    CHECK(pSslEncryptPacket(prov, c_write, (const BYTE *)payload, plen, NULL, 0, &ct_len, 9, G_CT_APPLICATIONDATA, 0) == G_ERROR_SUCCESS);
    CHECK(ct_len == plen + 24);
    CHECK(pSslEncryptPacket(prov, c_write, (const BYTE *)payload, plen, wire, ct_len - 1, &ct_len, 9, G_CT_APPLICATIONDATA, 0) == G_NTE_BUFFER_TOO_SMALL);
    CHECK(pSslEncryptPacket(prov, c_write, (const BYTE *)payload, plen, wire, sizeof(wire), &ct_len, 9, G_CT_APPLICATIONDATA, 0) == G_ERROR_SUCCESS);
    CHECK(pSslEncryptPacket(prov, c_read, (const BYTE *)payload, plen, wire, sizeof(wire), &ct_len, 9, G_CT_APPLICATIONDATA, 0) == G_NTE_INVALID_HANDLE);
    CHECK(pSslDecryptPacket(prov, s_write, wire, ct_len, pt, sizeof(pt), &pt_len, 9, 0) == G_NTE_INVALID_HANDLE);
    CHECK(pSslDecryptPacket(prov, s_read, wire, ct_len, pt, sizeof(pt), &pt_len, 9, 0) == G_ERROR_SUCCESS);
    CHECK(pt_len == plen && memcmp(pt, payload, plen) == 0);
    CHECK(pSslDecryptPacket(prov, s_read, wire, ct_len, pt, sizeof(pt), &pt_len, 9, G_CT_HANDSHAKE) == G_NTE_BAD_DATA);
    CHECK(pSslDecryptPacket(prov, s_read, wire, ct_len, pt, sizeof(pt), &pt_len, 10, 0) == G_NTE_BAD_DATA);
    wire[ct_len - 1] ^= 0x01;
    CHECK(pSslDecryptPacket(prov, s_read, wire, ct_len, pt, sizeof(pt), &pt_len, 9, 0) == G_NTE_BAD_DATA);

    // ChaCha20-Poly1305 (0xCCA8) packet roundtrip
    G_NCRYPT_KEY_HANDLE ch_mc = 0, ch_ms = 0, ch_cr = 0, ch_cw = 0, ch_sr = 0, ch_sw = 0;
    CHECK(pSslGenerateMasterKey(prov, 0, 0, &ch_mc, 0x0303, 0xCCA8, &kex_desc, NULL, 0, NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslGenerateMasterKey(prov, 0, 0, &ch_ms, 0x0303, 0xCCA8, &kex_desc, NULL, 0, NULL, G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslGenerateSessionKeys(prov, ch_mc, &ch_cr, &ch_cw, &sess_desc, 0) == G_ERROR_SUCCESS);
    CHECK(pSslGenerateSessionKeys(prov, ch_ms, &ch_sr, &ch_sw, &sess_desc, 0) == G_ERROR_SUCCESS);
    CHECK(pSslEncryptPacket(prov, ch_sw, (const BYTE *)payload, plen, wire, sizeof(wire), &ct_len, 3, G_CT_HANDSHAKE, 0) == G_ERROR_SUCCESS);
    CHECK(ct_len == plen + 16);
    CHECK(pSslDecryptPacket(prov, ch_cr, wire, ct_len, pt, sizeof(pt), &pt_len, 3, G_CT_HANDSHAKE) == G_ERROR_SUCCESS);
    CHECK(pt_len == plen && memcmp(pt, payload, plen) == 0);

    // -----------------------------------------------------------------------
    // 2. Live ECDHE P-256 + SslGetKeyProperty + OpaqueTransport
    // -----------------------------------------------------------------------
    G_NCRYPT_KEY_HANDLE c_eph = 0, s_eph = 0;
    CHECK(pSslCreateEphemeralKey(prov, &c_eph, 0x0303, 0xC02F, G_TLS_CURVE_SECP256R1, 256, NULL, 0, 0) == G_ERROR_SUCCESS);
    CHECK(pSslCreateEphemeralKey(prov, &s_eph, 0x0303, 0xC02F, 0, 256, NULL, 0, 0) == G_ERROR_SUCCESS);

    BYTE *prop_val = NULL;
    DWORD prop_len = 0;
    CHECK(pSslGetKeyProperty(c_eph, L"Algorithm Name", &prop_val, &prop_len, 0) == G_ERROR_SUCCESS);
    CHECK(wcscmp((const wchar_t *)prop_val, L"ECDH_P256") == 0);
    CHECK(pNCryptFreeBuffer(prop_val) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslFreeBuffer(prop_val) == G_ERROR_SUCCESS);
    CHECK(pSslFreeBuffer(prop_val) == G_NTE_INVALID_PARAMETER);

    CHECK(pSslGetKeyProperty(c_eph, L"ECCCurveName", &prop_val, &prop_len, 0) == G_ERROR_SUCCESS);
    CHECK(wcscmp((const wchar_t *)prop_val, L"nistP256") == 0);
    CHECK(pSslFreeBuffer(prop_val) == G_ERROR_SUCCESS);

    CHECK(pSslGetKeyProperty(c_eph, L"Length", &prop_val, &prop_len, 0) == G_ERROR_SUCCESS);
    CHECK(prop_len == 4 && *(DWORD *)prop_val == 256);
    CHECK(pSslFreeBuffer(prop_val) == G_ERROR_SUCCESS);
    CHECK(pSslGetKeyProperty(c_eph, L"NoSuchProp", &prop_val, &prop_len, 0) == G_NTE_NOT_SUPPORTED);

    BYTE c_pub[256], s_pub[256];
    DWORD c_pub_len = 0, s_pub_len = 0;
    CHECK(pSslExportKey(prov, c_eph, L"ECCPUBLICBLOB", NULL, 0, &c_pub_len, 0) == G_ERROR_SUCCESS && c_pub_len <= sizeof(c_pub));
    CHECK(pSslExportKey(prov, c_eph, L"ECCPUBLICBLOB", c_pub, c_pub_len, &c_pub_len, 0) == G_ERROR_SUCCESS);
    CHECK(pSslExportKey(prov, s_eph, L"ECCPUBLICBLOB", NULL, 0, &s_pub_len, 0) == G_ERROR_SUCCESS && s_pub_len <= sizeof(s_pub));
    CHECK(pSslExportKey(prov, s_eph, L"ECCPUBLICBLOB", s_pub, s_pub_len, &s_pub_len, 0) == G_ERROR_SUCCESS);

    G_NCRYPT_KEY_HANDLE c_peer = 0, s_peer = 0;
    CHECK(pSslImportKey(prov, &c_peer, L"ECCPUBLICBLOB", s_pub, s_pub_len, 0) == G_ERROR_SUCCESS);
    CHECK(pSslImportKey(prov, &s_peer, L"ECCPUBLICBLOB", c_pub, c_pub_len, 0) == G_ERROR_SUCCESS);

    G_NCRYPT_KEY_HANDLE ecdhe_mc = 0, ecdhe_ms = 0, bad_m = 0;
    CHECK(pSslGenerateMasterKey(prov, c_eph, c_peer, &ecdhe_mc, 0x0303, 0xC02F, &sess_desc, NULL, 0, NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslGenerateMasterKey(prov, s_eph, s_peer, &ecdhe_ms, 0x0303, 0xC02F, &sess_desc, NULL, 0, NULL, G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslGenerateMasterKey(other, c_eph, c_peer, &bad_m, 0x0303, 0xC02F, &sess_desc, NULL, 0, NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_HANDLE);

    BYTE ef1[12], ef2[12], ef3[12];
    CHECK(pSslComputeFinishedHash(prov, ecdhe_mc, hh, ef1, 12, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslComputeFinishedHash(prov, ecdhe_ms, hh, ef2, 12, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(memcmp(ef1, ef2, 12) == 0);

    // OpaqueTransport export/import + tamper rejection
    BYTE opq[512];
    DWORD opq_len = 0;
    CHECK(pSslExportKey(prov, ecdhe_mc, L"OpaqueTransport", NULL, 0, &opq_len, 0) == G_ERROR_SUCCESS && opq_len <= sizeof(opq));
    CHECK(pSslExportKey(prov, ecdhe_mc, L"OpaqueTransport", opq, opq_len, &opq_len, 0) == G_ERROR_SUCCESS);
    G_NCRYPT_KEY_HANDLE m_reimp = 0;
    CHECK(pSslImportKey(prov, &m_reimp, L"OpaqueTransport", opq, opq_len, 0) == G_ERROR_SUCCESS);
    CHECK(pSslComputeFinishedHash(prov, m_reimp, hh, ef3, 12, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(memcmp(ef3, ef1, 12) == 0);
    opq[opq_len - 1] ^= 0x55;
    CHECK(pSslImportKey(prov, &bad_m, L"OpaqueTransport", opq, opq_len, 0) == G_NTE_BAD_DATA);

    // -----------------------------------------------------------------------
    // 3. Guest RSA & ECDSA self-signed certs -> SslOpenPrivateKey, Sign/Verify,
    //    SslCreateClientAuthHash/SslComputeClientAuthHash, RSA KEX
    // -----------------------------------------------------------------------
    static const BYTE empty_seq[2] = { 0x30, 0x00 };
    static const BYTE asn1_null[2] = { 0x05, 0x00 };
    G_CRYPTOAPI_BLOB subj = { 2, empty_seq };
    G_CRYPT_ALGORITHM_IDENTIFIER rsa_alg = { "1.2.840.113549.1.1.11", { 2, asn1_null } };
    G_CRYPT_ALGORITHM_IDENTIFIER ec_alg = { "1.2.840.10045.4.3.2", { 0, NULL } };

    G_NCRYPT_KEY_HANDLE nk_rsa = 0, nk_ec = 0;
    CHECK(pNCryptCreatePersistedKey(ksp, &nk_rsa, L"RSA", NULL, 0, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptFinalizeKey(nk_rsa, 0) == G_ERROR_SUCCESS);
    G_CERT_CONTEXT *rsa_cert = pCertCreateSelfSignCertificate(nk_rsa, &subj, 0, NULL, &rsa_alg, NULL, NULL, NULL);
    CHECK(rsa_cert != NULL);
    CHECK(pNCryptFreeObject(nk_rsa) == G_ERROR_SUCCESS);

    G_NCRYPT_KEY_HANDLE ssl_rsa_priv = 0;
    CHECK(pSslOpenPrivateKey(prov, &ssl_rsa_priv, rsa_cert, 0) == G_ERROR_SUCCESS && ssl_rsa_priv != 0);

    // Cert without private key fails SslOpenPrivateKey with NTE_NO_KEY.
    G_CERT_CONTEXT *pub_only = pCertCreateCertificateContext(1, rsa_cert->pbCertEncoded, rsa_cert->cbCertEncoded);
    CHECK(pub_only != NULL);
    G_NCRYPT_KEY_HANDLE no_priv = 0;
    CHECK(pSslOpenPrivateKey(prov, &no_priv, pub_only, 0) == G_NTE_NO_KEY);
    CHECK(pCertFreeCertificateContext(pub_only));
    CHECK(pCertFreeCertificateContext(rsa_cert));

    // SslEnumCipherSuites filtered by RSA private key succeeds.
    void *suite_row = NULL, *suite_cur = NULL;
    CHECK(pSslEnumCipherSuites(prov, ssl_rsa_priv, &suite_row, &suite_cur, 0) == G_ERROR_SUCCESS);
    CHECK(suite_row != NULL && suite_cur != NULL);
    CHECK(pSslFreeBuffer(suite_row) == G_ERROR_SUCCESS);
    CHECK(pSslFreeBuffer(suite_cur) == G_ERROR_SUCCESS);

    // Export RSA public key, sign + verify + tamper rejection.
    BYTE rpub[1024];
    DWORD rpub_len = 0;
    CHECK(pSslExportKey(prov, ssl_rsa_priv, L"RSAPUBLICBLOB", NULL, 0, &rpub_len, 0) == G_ERROR_SUCCESS && rpub_len <= sizeof(rpub));
    CHECK(pSslExportKey(prov, ssl_rsa_priv, L"RSAPUBLICBLOB", rpub, rpub_len, &rpub_len, 0) == G_ERROR_SUCCESS);
    G_NCRYPT_KEY_HANDLE ssl_rsa_pub = 0;
    CHECK(pSslImportKey(prov, &ssl_rsa_pub, L"RSAPUBLICBLOB", rpub, rpub_len, 0) == G_ERROR_SUCCESS);

    BYTE sig[512];
    DWORD sig_len = 0;
    CHECK(pSslSignHash(prov, ssl_rsa_priv, sh, 32, NULL, 0, &sig_len, G_NCRYPT_SSL_SIGN_INCLUDE_HASHOID) == G_ERROR_SUCCESS && sig_len <= sizeof(sig));
    CHECK(pSslSignHash(prov, ssl_rsa_priv, sh, 32, sig, sig_len, &sig_len, G_NCRYPT_SSL_SIGN_INCLUDE_HASHOID) == G_ERROR_SUCCESS);
    CHECK(pSslVerifySignature(prov, ssl_rsa_pub, sh, 32, sig, sig_len, G_NCRYPT_SSL_SIGN_INCLUDE_HASHOID) == G_ERROR_SUCCESS);
    CHECK(pSslSignHash(prov, ssl_rsa_pub, sh, 32, sig, sig_len, &sig_len, 0) == G_NTE_INVALID_HANDLE);
    sig[0] ^= 0x01;
    CHECK(pSslVerifySignature(prov, ssl_rsa_pub, sh, 32, sig, sig_len, G_NCRYPT_SSL_SIGN_INCLUDE_HASHOID) == G_NTE_BAD_SIGNATURE);

    // RSA key exchange: SslGenerateMasterKey (client) -> SslImportMasterKey (server)
    DWORD ver = 0x0303u;
    G_NCryptBuffer rsa_kex_bufs[3] = {
        { 32, G_NCRYPTBUFFER_SSL_CLIENT_RANDOM, cr },
        { 32, G_NCRYPTBUFFER_SSL_SERVER_RANDOM, sr },
        { 4, G_NCRYPTBUFFER_SSL_HIGHEST_VERSION, &ver },
    };
    G_NCryptBufferDesc rsa_kex_desc = { G_NCRYPTBUFFER_VERSION, 3, rsa_kex_bufs };
    BYTE enc_pms[512];
    DWORD enc_len = 0;
    G_NCRYPT_KEY_HANDLE rsa_mc = 0, rsa_ms = 0;
    CHECK(pSslGenerateMasterKey(prov, 0, ssl_rsa_pub, &rsa_mc, 0x0303, 0x009C, &rsa_kex_desc, NULL, 0, &enc_len, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(rsa_mc == 0 && enc_len > 0 && enc_len <= sizeof(enc_pms));
    CHECK(pSslGenerateMasterKey(prov, 0, ssl_rsa_pub, &rsa_mc, 0x0303, 0x009C, &rsa_kex_desc, enc_pms, enc_len, &enc_len, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslImportMasterKey(prov, ssl_rsa_priv, &rsa_ms, 0x0303, 0x009C, &rsa_kex_desc, enc_pms, enc_len, G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);
    enc_pms[0] ^= 0xFF;
    CHECK(pSslImportMasterKey(prov, ssl_rsa_priv, &bad_m, 0x0303, 0x009C, &rsa_kex_desc, enc_pms, enc_len, G_NCRYPT_SSL_SERVER_FLAG) == G_NTE_BAD_DATA);

    G_NCRYPT_HASH_HANDLE hh_rsa = 0;
    CHECK(pSslCreateHandshakeHash(prov, &hh_rsa, 0x0303, 0x009C, 0) == G_ERROR_SUCCESS);
    CHECK(pSslHashHandshake(prov, hh_rsa, (const BYTE *)"rsa-kex", 7, 0) == G_ERROR_SUCCESS);
    BYTE rf1[12], rf2[12];
    CHECK(pSslComputeFinishedHash(prov, rsa_mc, hh_rsa, rf1, 12, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslComputeFinishedHash(prov, rsa_ms, hh_rsa, rf2, 12, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(memcmp(rf1, rf2, 12) == 0);

    // ECDSA P-256 cert + SslCreateClientAuthHash + SslComputeClientAuthHash + Sign/Verify
    CHECK(pNCryptCreatePersistedKey(ksp, &nk_ec, L"ECDSA_P256", NULL, 0, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptFinalizeKey(nk_ec, 0) == G_ERROR_SUCCESS);
    G_CERT_CONTEXT *ec_cert = pCertCreateSelfSignCertificate(nk_ec, &subj, 0, NULL, &ec_alg, NULL, NULL, NULL);
    CHECK(ec_cert != NULL);
    CHECK(pNCryptFreeObject(nk_ec) == G_ERROR_SUCCESS);

    G_NCRYPT_KEY_HANDLE ssl_ec_priv = 0;
    CHECK(pSslOpenPrivateKey(prov, &ssl_ec_priv, ec_cert, 0) == G_ERROR_SUCCESS);
    CHECK(pCertFreeCertificateContext(ec_cert));

    G_NCRYPT_HASH_HANDLE h_ca = 0;
    CHECK(pSslCreateClientAuthHash(prov, &h_ca, 0x0303, 0x009C, L"SHA256", 0) == G_ERROR_SUCCESS);
    CHECK(pSslHashHandshake(prov, h_ca, (const BYTE *)transcript, (DWORD)strlen(transcript), 0) == G_ERROR_SUCCESS);
    BYTE ca_digest[32];
    DWORD ca_len = 0;
    CHECK(pSslComputeClientAuthHash(prov, rsa_mc, h_ca, L"ECDSA", NULL, 0, &ca_len, 0) == G_ERROR_SUCCESS && ca_len == 32);
    CHECK(pSslComputeClientAuthHash(prov, rsa_mc, h_ca, L"ECDSA", ca_digest, 32, &ca_len, 0) == G_ERROR_SUCCESS);
    CHECK(hex_eq(ca_digest, 32, "1314fc0610c6d9b5ef3668f71239998a8a65a21ad377490bc391888ac80c56a7"));

    BYTE ec_sig[128], ec_pub[256];
    DWORD ec_sig_len = 0, ec_pub_len = 0;
    CHECK(pSslSignHash(prov, ssl_ec_priv, ca_digest, 32, NULL, 0, &ec_sig_len, 0) == G_ERROR_SUCCESS && ec_sig_len == 64);
    CHECK(pSslSignHash(prov, ssl_ec_priv, ca_digest, 32, ec_sig, ec_sig_len, &ec_sig_len, 0) == G_ERROR_SUCCESS);
    CHECK(pSslExportKey(prov, ssl_ec_priv, L"ECCPUBLICBLOB", NULL, 0, &ec_pub_len, 0) == G_ERROR_SUCCESS && ec_pub_len <= sizeof(ec_pub));
    CHECK(pSslExportKey(prov, ssl_ec_priv, L"ECCPUBLICBLOB", ec_pub, ec_pub_len, &ec_pub_len, 0) == G_ERROR_SUCCESS);
    G_NCRYPT_KEY_HANDLE ssl_ec_pub = 0;
    CHECK(pSslImportKey(prov, &ssl_ec_pub, L"ECCPUBLICBLOB", ec_pub, ec_pub_len, 0) == G_ERROR_SUCCESS);
    CHECK(pSslVerifySignature(prov, ssl_ec_pub, ca_digest, 32, ec_sig, ec_sig_len, 0) == G_ERROR_SUCCESS);
    ec_sig[0] ^= 0x80;
    CHECK(pSslVerifySignature(prov, ssl_ec_pub, ca_digest, 32, ec_sig, ec_sig_len, 0) == G_NTE_BAD_SIGNATURE);

    // -----------------------------------------------------------------------
    // 4. Inaccessible / read-only guest memory protection checks
    // -----------------------------------------------------------------------
    BYTE *noacc = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(noacc != NULL && ro != NULL);
    CHECK(pSslCreateClientAuthHash(prov, (G_NCRYPT_HASH_HANDLE *)ro, 0x0303, 0xC02F, L"SHA256", 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslComputeFinishedHash(prov, mc, hh, ro, 12, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslExportKeyingMaterial(prov, mc, (LPCSTR)noacc, randoms, 64, NULL, 0, ekm0, 32, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslOpenPrivateKey(prov, &no_priv, noacc, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslEncryptPacket(prov, c_write, noacc, 16, wire, sizeof(wire), &ct_len, 1, G_CT_APPLICATIONDATA, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslDecryptPacket(prov, s_read, noacc, 32, pt, sizeof(pt), &pt_len, 1, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(VirtualFree(noacc, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));

    // Clean up all SSL and NCrypt handles.
    ULONG_PTR ssl_handles[] = {
        mc, ms, m_ems, hh, c_read, c_write, s_read, s_write,
        ch_mc, ch_ms, ch_cr, ch_cw, ch_sr, ch_sw,
        c_eph, s_eph, c_peer, s_peer, ecdhe_mc, ecdhe_ms, m_reimp,
        ssl_rsa_priv, ssl_rsa_pub, rsa_mc, rsa_ms, hh_rsa,
        ssl_ec_priv, ssl_ec_pub, h_ca, prov, other,
    };
    for (size_t i = 0; i < sizeof(ssl_handles) / sizeof(ssl_handles[0]); i++) {
        CHECK(pSslFreeObject(ssl_handles[i], 0) == G_ERROR_SUCCESS);
    }
    CHECK(pSslFreeObject(prov, 0) == G_NTE_INVALID_HANDLE);
    CHECK(pNCryptFreeObject(ksp) == G_ERROR_SUCCESS);

    puts("PASS zero_ncryptssl");
    return 0;
}
