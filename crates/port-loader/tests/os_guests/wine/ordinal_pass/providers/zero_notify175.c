// Dynamic Win64 guest test for ncrypt.dll!SslGeneratePreMasterKey (notify175).
// Verifies corroborated Windows x64 ABI, real RSA PKCS#1 v1.5 encryption of
// 48-byte CSPRNG TLS PreMasterSecrets, opaque handle ownership (no raw secret
// disclosure), end-to-end TLS 1.2 RSA + EMS handshakes with SslGenerateMasterKey
// / SslImportMasterKey / SslGenerateSessionKeys / SslEncryptPacket / SslDecryptPacket,
// unaligned guest pointers, guarded pages, and negative parameter/key/flag paths.
// (SslChangeNotify is withheld: retail ncrypt.dll returns constant NTE_NOT_SUPPORTED.)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

typedef LONG SECURITY_STATUS;
typedef ULONG_PTR G_NCRYPT_PROV_HANDLE;
typedef ULONG_PTR G_NCRYPT_KEY_HANDLE;
typedef ULONG_PTR G_NCRYPT_HASH_HANDLE;

#define G_ERROR_SUCCESS           ((SECURITY_STATUS)0x00000000L)
#define G_NTE_BAD_DATA            ((SECURITY_STATUS)0x80090005L)
#define G_NTE_BAD_FLAGS           ((SECURITY_STATUS)0x80090009L)
#define G_NTE_BAD_KEY_STATE       ((SECURITY_STATUS)0x8009000BL)
#define G_NTE_INVALID_HANDLE      ((SECURITY_STATUS)0x80090026L)
#define G_NTE_INVALID_PARAMETER   ((SECURITY_STATUS)0x80090027L)
#define G_NTE_BUFFER_TOO_SMALL    ((SECURITY_STATUS)0x80090028L)
#define G_NTE_NOT_SUPPORTED       ((SECURITY_STATUS)0x80090029L)

#define G_NCRYPT_PAD_PKCS1_FLAG            0x00000002u
#define G_NCRYPT_SSL_CLIENT_FLAG           0x00000001u
#define G_NCRYPT_SSL_SERVER_FLAG           0x00000002u

#define G_NCRYPTBUFFER_VERSION             0u
#define G_NCRYPTBUFFER_SSL_CLIENT_RANDOM   20u
#define G_NCRYPTBUFFER_SSL_SERVER_RANDOM   21u
#define G_NCRYPTBUFFER_SSL_HIGHEST_VERSION 22u
#define G_NCRYPTBUFFER_SSL_SESSION_HASH    25u

#define G_CT_APPLICATIONDATA               23u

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

typedef SECURITY_STATUS (WINAPI *fn_ssl_open_prov)(G_NCRYPT_PROV_HANDLE *, LPCWSTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_free_obj)(ULONG_PTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_open_priv)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE *, const void *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_export_key)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, LPCWSTR, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_get_key_prop)(G_NCRYPT_KEY_HANDLE, LPCWSTR, BYTE **, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_gen_premaster)(
    G_NCRYPT_PROV_HANDLE,
    G_NCRYPT_KEY_HANDLE,
    G_NCRYPT_KEY_HANDLE *,
    DWORD,
    DWORD,
    const G_NCryptBufferDesc *,
    BYTE *,
    DWORD,
    DWORD *,
    DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_gen_master)(
    G_NCRYPT_PROV_HANDLE,
    G_NCRYPT_KEY_HANDLE,
    G_NCRYPT_KEY_HANDLE,
    G_NCRYPT_KEY_HANDLE *,
    DWORD,
    DWORD,
    const G_NCryptBufferDesc *,
    BYTE *,
    DWORD,
    DWORD *,
    DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_imp_master)(
    G_NCRYPT_PROV_HANDLE,
    G_NCRYPT_KEY_HANDLE,
    G_NCRYPT_KEY_HANDLE *,
    DWORD,
    DWORD,
    const G_NCryptBufferDesc *,
    const BYTE *,
    DWORD,
    DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_create_hh)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_HASH_HANDLE *, DWORD, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_hash_hs)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_HASH_HANDLE, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_compute_fin)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, G_NCRYPT_HASH_HANDLE, BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_gen_sess)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, G_NCRYPT_KEY_HANDLE *, G_NCRYPT_KEY_HANDLE *, const G_NCryptBufferDesc *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_enc_pkt)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, const BYTE *, DWORD, BYTE *, DWORD, DWORD *, ULONGLONG, SIZE_T, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ssl_dec_pkt)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, const BYTE *, DWORD, BYTE *, DWORD, DWORD *, ULONGLONG, DWORD);

typedef SECURITY_STATUS (WINAPI *fn_ncrypt_open_prov)(G_NCRYPT_PROV_HANDLE *, LPCWSTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_create_key)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE *, LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_set_property)(G_NCRYPT_KEY_HANDLE, LPCWSTR, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_finalize_key)(G_NCRYPT_KEY_HANDLE, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_export_key)(G_NCRYPT_KEY_HANDLE, G_NCRYPT_KEY_HANDLE, LPCWSTR, const G_NCryptBufferDesc *, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_import_key)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE, LPCWSTR, const G_NCryptBufferDesc *, G_NCRYPT_KEY_HANDLE *, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_decrypt)(G_NCRYPT_KEY_HANDLE, const BYTE *, DWORD, PVOID, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_ncrypt_free_obj)(ULONG_PTR);

typedef G_CERT_CONTEXT *(WINAPI *fn_cert_self_sign)(ULONG_PTR, const void *, DWORD, const void *, const void *, const void *, const void *, const void *);
typedef BOOL (WINAPI *fn_cert_free)(const void *);

#define BIND(mod, type, name) type p##name = (type)(void *)GetProcAddress((mod), #name); CHECK(p##name != NULL)

int main(void) {
    HMODULE ncrypt = LoadLibraryA("ncrypt.dll");
    HMODULE crypt32 = LoadLibraryA("crypt32.dll");
    CHECK(ncrypt != NULL && crypt32 != NULL);

    BIND(ncrypt, fn_ssl_open_prov, SslOpenProvider);
    BIND(ncrypt, fn_ssl_free_obj, SslFreeObject);
    BIND(ncrypt, fn_ssl_open_priv, SslOpenPrivateKey);
    BIND(ncrypt, fn_ssl_export_key, SslExportKey);
    BIND(ncrypt, fn_ssl_get_key_prop, SslGetKeyProperty);
    BIND(ncrypt, fn_ssl_gen_premaster, SslGeneratePreMasterKey);
    BIND(ncrypt, fn_ssl_gen_master, SslGenerateMasterKey);
    BIND(ncrypt, fn_ssl_imp_master, SslImportMasterKey);
    BIND(ncrypt, fn_ssl_create_hh, SslCreateHandshakeHash);
    BIND(ncrypt, fn_ssl_hash_hs, SslHashHandshake);
    BIND(ncrypt, fn_ssl_compute_fin, SslComputeFinishedHash);
    BIND(ncrypt, fn_ssl_gen_sess, SslGenerateSessionKeys);
    BIND(ncrypt, fn_ssl_enc_pkt, SslEncryptPacket);
    BIND(ncrypt, fn_ssl_dec_pkt, SslDecryptPacket);

    BIND(ncrypt, fn_ncrypt_open_prov, NCryptOpenStorageProvider);
    BIND(ncrypt, fn_ncrypt_create_key, NCryptCreatePersistedKey);
    BIND(ncrypt, fn_ncrypt_set_property, NCryptSetProperty);
    BIND(ncrypt, fn_ncrypt_finalize_key, NCryptFinalizeKey);
    BIND(ncrypt, fn_ncrypt_export_key, NCryptExportKey);
    BIND(ncrypt, fn_ncrypt_import_key, NCryptImportKey);
    BIND(ncrypt, fn_ncrypt_decrypt, NCryptDecrypt);
    BIND(ncrypt, fn_ncrypt_free_obj, NCryptFreeObject);

    BIND(crypt32, fn_cert_self_sign, CertCreateSelfSignCertificate);
    BIND(crypt32, fn_cert_free, CertFreeCertificateContext);

    G_NCRYPT_PROV_HANDLE prov = 0, other = 0, ksp = 0;
    CHECK(pSslOpenProvider(&prov, NULL, 0) == G_ERROR_SUCCESS && prov != 0);
    CHECK(pSslOpenProvider(&other, NULL, 0) == G_ERROR_SUCCESS && other != 0);
    CHECK(pNCryptOpenStorageProvider(&ksp, NULL, 0) == G_ERROR_SUCCESS && ksp != 0);

    // Create guest RSA-2048 key pair in KSP and import RSAPUBLICBLOB as hPublicKey.
    G_NCRYPT_KEY_HANDLE rsa_priv = 0, rsa_pub = 0;
    CHECK(pNCryptCreatePersistedKey(ksp, &rsa_priv, L"RSA", NULL, 0, 0) == G_ERROR_SUCCESS);
    DWORD rsa_bits = 2048;
    CHECK(pNCryptSetProperty(rsa_priv, L"Length", (const BYTE *)&rsa_bits, sizeof(rsa_bits), 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptFinalizeKey(rsa_priv, 0) == G_ERROR_SUCCESS);

    BYTE pub_blob[1024];
    DWORD pub_len = 0;
    CHECK(pNCryptExportKey(rsa_priv, 0, L"RSAPUBLICBLOB", NULL, NULL, 0, &pub_len, 0) == G_ERROR_SUCCESS);
    CHECK(pub_len > 0 && pub_len <= sizeof(pub_blob));
    CHECK(pNCryptExportKey(rsa_priv, 0, L"RSAPUBLICBLOB", NULL, pub_blob, pub_len, &pub_len, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptImportKey(ksp, 0, L"RSAPUBLICBLOB", NULL, &rsa_pub, pub_blob, pub_len, 0) == G_ERROR_SUCCESS);

    // Bind server RSA private key to a guest self-signed certificate for SslImportMasterKey.
    static const BYTE empty_seq[2] = { 0x30, 0x00 };
    static const BYTE null_param[2] = { 0x05, 0x00 };
    G_CRYPTOAPI_BLOB subj = { 2, empty_seq };
    G_CRYPT_ALGORITHM_IDENTIFIER rsa_alg = { "1.2.840.113549.1.1.11", { 2, null_param } };
    G_CERT_CONTEXT *cert = pCertCreateSelfSignCertificate(rsa_priv, &subj, 0, NULL, &rsa_alg, NULL, NULL, NULL);
    CHECK(cert != NULL);
    G_NCRYPT_KEY_HANDLE ssl_rsa_priv = 0;
    CHECK(pSslOpenPrivateKey(prov, &ssl_rsa_priv, cert, 0) == G_ERROR_SUCCESS && ssl_rsa_priv != 0);
    CHECK(pCertFreeCertificateContext(cert));

    DWORD ver = 0x0303u;
    G_NCryptBuffer ver_buf[1] = {
        { 4, G_NCRYPTBUFFER_SSL_HIGHEST_VERSION, &ver },
    };
    G_NCryptBufferDesc ver_desc = { G_NCRYPTBUFFER_VERSION, 1, ver_buf };

    // -----------------------------------------------------------------------
    // 1. Positive: size query, buffer-too-small, real RSA encrypt/decrypt & entropy
    // -----------------------------------------------------------------------
    G_NCRYPT_KEY_HANDLE h_query = 0;
    DWORD need = 0;
    CHECK(pSslGeneratePreMasterKey(
        prov, rsa_pub, &h_query, 0x0303u, 0x009Cu, &ver_desc,
        NULL, 0, &need, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(h_query != 0 && need == 256u);
    CHECK(pSslFreeObject(h_query, 0) == G_ERROR_SUCCESS);
    CHECK(pSslFreeObject(h_query, 0) == G_NTE_INVALID_HANDLE);

    BYTE small_buf[64];
    memset(small_buf, 0xA5, sizeof(small_buf));
    G_NCRYPT_KEY_HANDLE h_small = (G_NCRYPT_KEY_HANDLE)0x11223344u;
    DWORD small_need = 0;
    CHECK(pSslGeneratePreMasterKey(
        prov, rsa_pub, &h_small, 0x0303u, 0x009Cu, &ver_desc,
        small_buf, sizeof(small_buf), &small_need, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_BUFFER_TOO_SMALL);
    CHECK(small_need == 256u && h_small == (G_NCRYPT_KEY_HANDLE)0x11223344u);
    for (size_t i = 0; i < sizeof(small_buf); i++) {
        CHECK(small_buf[i] == 0xA5);
    }

    BYTE ct1[256], ct2[256];
    DWORD ct1_len = 0, ct2_len = 0;
    G_NCRYPT_KEY_HANDLE h_pms1 = 0, h_pms2 = 0;
    CHECK(pSslGeneratePreMasterKey(
        prov, rsa_pub, &h_pms1, 0x0303u, 0x009Cu, &ver_desc,
        ct1, sizeof(ct1), &ct1_len, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(h_pms1 != 0 && ct1_len == 256u);

    CHECK(pSslGeneratePreMasterKey(
        prov, rsa_pub, &h_pms2, 0x0303u, 0x009Cu, &ver_desc,
        ct2, sizeof(ct2), &ct2_len, 0u) == G_ERROR_SUCCESS);
    CHECK(h_pms2 != 0 && h_pms2 != h_pms1 && ct2_len == 256u);
    CHECK(memcmp(ct1, ct2, 256) != 0);

    // Decrypt with server RSA private key: verify 48-byte TLS PreMasterSecret layout + randomness.
    BYTE dec1[256], dec2[256];
    DWORD dec1_len = 0, dec2_len = 0;
    CHECK(pNCryptDecrypt(rsa_priv, ct1, ct1_len, NULL, dec1, sizeof(dec1), &dec1_len, G_NCRYPT_PAD_PKCS1_FLAG) == G_ERROR_SUCCESS);
    CHECK(pNCryptDecrypt(rsa_priv, ct2, ct2_len, NULL, dec2, sizeof(dec2), &dec2_len, G_NCRYPT_PAD_PKCS1_FLAG) == G_ERROR_SUCCESS);
    CHECK(dec1_len == 48u && dec2_len == 48u);
    CHECK(dec1[0] == 0x03 && dec1[1] == 0x03);
    CHECK(dec2[0] == 0x03 && dec2[1] == 0x03);
    CHECK(memcmp(dec1 + 2, dec2 + 2, 46) != 0);

    // No raw key disclosure via SslExportKey or SslGetKeyProperty.
    DWORD exp_len = 0;
    CHECK(pSslExportKey(prov, h_pms1, L"OpaqueTransport", NULL, 0, &exp_len, 0) == G_NTE_INVALID_HANDLE);
    BYTE *prop_ptr = NULL;
    DWORD prop_len = 0;
    CHECK(pSslGetKeyProperty(h_pms1, L"Algorithm Name", &prop_ptr, &prop_len, 0) == G_NTE_INVALID_HANDLE);

    // -----------------------------------------------------------------------
    // 2. End-to-end TLS 1.2 RSA handshake (standard + Extended Master Secret)
    // -----------------------------------------------------------------------
    BYTE cr[32], sr[32];
    memset(cr, 0x17, sizeof(cr));
    memset(sr, 0x29, sizeof(sr));
    G_NCryptBuffer kex_bufs[3] = {
        { 32, G_NCRYPTBUFFER_SSL_CLIENT_RANDOM, cr },
        { 32, G_NCRYPTBUFFER_SSL_SERVER_RANDOM, sr },
        { 4, G_NCRYPTBUFFER_SSL_HIGHEST_VERSION, &ver },
    };
    G_NCryptBufferDesc kex_desc = { G_NCRYPTBUFFER_VERSION, 3, kex_bufs };

    G_NCRYPT_KEY_HANDLE m_client = 0, m_server = 0, bad_m = 0;
    CHECK(pSslGenerateMasterKey(
        prov, h_pms1, 0, &m_client, 0x0303u, 0x009Cu, &kex_desc,
        NULL, 0, NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslImportMasterKey(
        prov, ssl_rsa_priv, &m_server, 0x0303u, 0x009Cu, &kex_desc,
        ct1, ct1_len, G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);

    BYTE bad_ct[256];
    memcpy(bad_ct, ct1, sizeof(bad_ct));
    bad_ct[0] ^= 0xFF;
    CHECK(pSslImportMasterKey(
        prov, ssl_rsa_priv, &bad_m, 0x0303u, 0x009Cu, &kex_desc,
        bad_ct, ct1_len, G_NCRYPT_SSL_SERVER_FLAG) == G_NTE_BAD_DATA);

    G_NCRYPT_HASH_HANDLE hh = 0;
    CHECK(pSslCreateHandshakeHash(prov, &hh, 0x0303u, 0x009Cu, 0) == G_ERROR_SUCCESS);
    CHECK(pSslHashHandshake(prov, hh, (const BYTE *)"guest-premaster-kex", 19, 0) == G_ERROR_SUCCESS);
    BYTE fin_c[12], fin_s[12];
    CHECK(pSslComputeFinishedHash(prov, m_client, hh, fin_c, sizeof(fin_c), G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslComputeFinishedHash(prov, m_server, hh, fin_s, sizeof(fin_s), G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(memcmp(fin_c, fin_s, sizeof(fin_c)) == 0);

    G_NCRYPT_KEY_HANDLE c_read = 0, c_write = 0, s_read = 0, s_write = 0;
    CHECK(pSslGenerateSessionKeys(prov, m_client, &c_read, &c_write, &kex_desc, 0) == G_ERROR_SUCCESS);
    CHECK(pSslGenerateSessionKeys(prov, m_server, &s_read, &s_write, &kex_desc, 0) == G_ERROR_SUCCESS);

    static const BYTE msg[] = "Win64 SslGeneratePreMasterKey AES-GCM";
    BYTE wire[128], pt[128];
    DWORD wire_len = 0, pt_len = 0;
    CHECK(pSslEncryptPacket(
        prov, c_write, msg, (DWORD)(sizeof(msg) - 1u),
        wire, sizeof(wire), &wire_len, 11ULL, G_CT_APPLICATIONDATA, 0) == G_ERROR_SUCCESS);
    CHECK(pSslDecryptPacket(
        prov, s_read, wire, wire_len, pt, sizeof(pt), &pt_len, 11ULL, 0) == G_ERROR_SUCCESS);
    CHECK(pt_len == (DWORD)(sizeof(msg) - 1u) && memcmp(pt, msg, pt_len) == 0);

    // Extended Master Secret (RFC 7627) with TLS_RSA_WITH_AES_256_GCM_SHA384 (0x009D).
    BYTE sh48[48];
    memset(sh48, 0x6B, sizeof(sh48));
    G_NCryptBuffer ems_bufs[2] = {
        { 48, G_NCRYPTBUFFER_SSL_SESSION_HASH, sh48 },
        { 4, G_NCRYPTBUFFER_SSL_HIGHEST_VERSION, &ver },
    };
    G_NCryptBufferDesc ems_desc = { G_NCRYPTBUFFER_VERSION, 2, ems_bufs };
    G_NCRYPT_KEY_HANDLE h_ems_pms = 0, ems_c = 0, ems_s = 0;
    BYTE ct_ems[256];
    DWORD ct_ems_len = 0;
    CHECK(pSslGeneratePreMasterKey(
        prov, rsa_pub, &h_ems_pms, 0x0303u, 0x009Du, &ems_desc,
        ct_ems, sizeof(ct_ems), &ct_ems_len, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslGenerateMasterKey(
        prov, h_ems_pms, 0, &ems_c, 0x0303u, 0x009Du, &ems_desc,
        NULL, 0, NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslImportMasterKey(
        prov, ssl_rsa_priv, &ems_s, 0x0303u, 0x009Du, &ems_desc,
        ct_ems, ct_ems_len, G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);

    G_NCRYPT_HASH_HANDLE hh384 = 0;
    CHECK(pSslCreateHandshakeHash(prov, &hh384, 0x0303u, 0x009Du, 0) == G_ERROR_SUCCESS);
    CHECK(pSslHashHandshake(prov, hh384, (const BYTE *)"guest-ems-384", 13, 0) == G_ERROR_SUCCESS);
    BYTE efc[12], efs[12];
    CHECK(pSslComputeFinishedHash(prov, ems_c, hh384, efc, sizeof(efc), G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslComputeFinishedHash(prov, ems_s, hh384, efs, sizeof(efs), G_NCRYPT_SSL_SERVER_FLAG) == G_ERROR_SUCCESS);
    CHECK(memcmp(efc, efs, sizeof(efc)) == 0);

    // Cross-provider / ECDHE-suite / server-flag rejection on h_pms1.
    CHECK(pSslGenerateMasterKey(
        other, h_pms1, 0, &bad_m, 0x0303u, 0x009Cu, &kex_desc,
        NULL, 0, NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_HANDLE);
    CHECK(pSslGenerateMasterKey(
        prov, h_pms1, 0, &bad_m, 0x0303u, 0xC02Fu, &kex_desc,
        NULL, 0, NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_HANDLE);
    CHECK(pSslGenerateMasterKey(
        prov, h_pms1, 0, &bad_m, 0x0303u, 0x009Cu, &kex_desc,
        NULL, 0, NULL, G_NCRYPT_SSL_SERVER_FLAG) == G_NTE_NOT_SUPPORTED);

    // -----------------------------------------------------------------------
    // 3. Unaligned guest pointers (+1 byte offset with sentinels)
    // -----------------------------------------------------------------------
    BYTE u_ver_raw[6], u_buf_raw[18], u_desc_raw[18], u_h_raw[10], u_len_raw[6], u_ct_raw[258];
    memset(u_ver_raw, 0x71, sizeof(u_ver_raw));
    memset(u_buf_raw, 0x72, sizeof(u_buf_raw));
    memset(u_desc_raw, 0x73, sizeof(u_desc_raw));
    memset(u_h_raw, 0x74, sizeof(u_h_raw));
    memset(u_len_raw, 0x75, sizeof(u_len_raw));
    memset(u_ct_raw, 0x76, sizeof(u_ct_raw));

    DWORD u_ver = 0x0303u;
    memcpy(u_ver_raw + 1, &u_ver, sizeof(u_ver));
    G_NCryptBuffer u_buf = { 4, G_NCRYPTBUFFER_SSL_HIGHEST_VERSION, u_ver_raw + 1 };
    memcpy(u_buf_raw + 1, &u_buf, sizeof(u_buf));
    G_NCryptBufferDesc u_desc = { G_NCRYPTBUFFER_VERSION, 1, (G_NCryptBuffer *)(void *)(u_buf_raw + 1) };
    memcpy(u_desc_raw + 1, &u_desc, sizeof(u_desc));

    CHECK(pSslGeneratePreMasterKey(
        prov, rsa_pub,
        (G_NCRYPT_KEY_HANDLE *)(void *)(u_h_raw + 1),
        0x0303u, 0x009Cu,
        (const G_NCryptBufferDesc *)(const void *)(u_desc_raw + 1),
        u_ct_raw + 1, 256u,
        (DWORD *)(void *)(u_len_raw + 1),
        G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(u_h_raw[0] == 0x74 && u_h_raw[9] == 0x74);
    CHECK(u_len_raw[0] == 0x75 && u_len_raw[5] == 0x75);
    CHECK(u_ct_raw[0] == 0x76 && u_ct_raw[257] == 0x76);
    G_NCRYPT_KEY_HANDLE u_handle = 0;
    DWORD u_out_len = 0;
    memcpy(&u_handle, u_h_raw + 1, sizeof(u_handle));
    memcpy(&u_out_len, u_len_raw + 1, sizeof(u_out_len));
    CHECK(u_handle != 0 && u_out_len == 256u);
    CHECK(pSslFreeObject(u_handle, 0) == G_ERROR_SUCCESS);

    // -----------------------------------------------------------------------
    // 4. Negative checks: handles, protocols, suites, flags, params, keys, memory
    // -----------------------------------------------------------------------
    G_NCRYPT_KEY_HANDLE h_tmp = 0;
    DWORD len_tmp = 0;
    BYTE ct_tmp[256];

    CHECK(pSslGeneratePreMasterKey(0, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_HANDLE);
    CHECK(pSslGeneratePreMasterKey((G_NCRYPT_PROV_HANDLE)0xDEADu, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_HANDLE);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, NULL, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);

    // Protocol / suite / flag rejections
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0304u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_NOT_SUPPORTED);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0200u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_NOT_SUPPORTED);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0xC02Fu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_NOT_SUPPORTED);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0301u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_NOT_SUPPORTED);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_SERVER_FLAG) == G_NTE_BAD_FLAGS);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, 0x80000000u) == G_NTE_BAD_FLAGS);

    // Parameter list validation
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, NULL, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    G_NCryptBufferDesc bad_ver_desc = { 1, 1, ver_buf };
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &bad_ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    G_NCryptBufferDesc too_many_desc = { G_NCRYPTBUFFER_VERSION, 65, ver_buf };
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &too_many_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    G_NCryptBufferDesc null_bufs_desc = { G_NCRYPTBUFFER_VERSION, 0, NULL };
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &null_bufs_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    DWORD zero_ver = 0u;
    G_NCryptBuffer zero_ver_buf[1] = { { 4, G_NCRYPTBUFFER_SSL_HIGHEST_VERSION, &zero_ver } };
    G_NCryptBufferDesc zero_ver_desc = { G_NCRYPTBUFFER_VERSION, 1, zero_ver_buf };
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &zero_ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    G_NCryptBuffer unpaired_buf[2] = {
        { 32, G_NCRYPTBUFFER_SSL_CLIENT_RANDOM, cr },
        { 4, G_NCRYPTBUFFER_SSL_HIGHEST_VERSION, &ver },
    };
    G_NCryptBufferDesc unpaired_desc = { G_NCRYPTBUFFER_VERSION, 2, unpaired_buf };
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &unpaired_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    G_NCryptBuffer bad_sh_buf[2] = {
        { 16, G_NCRYPTBUFFER_SSL_SESSION_HASH, sh48 },
        { 4, G_NCRYPTBUFFER_SSL_HIGHEST_VERSION, &ver },
    };
    G_NCryptBufferDesc bad_sh_desc = { G_NCRYPTBUFFER_VERSION, 2, bad_sh_buf };
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &bad_sh_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);

    // NULL pcbResult and overlapping output buffers
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), NULL, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    BYTE overlap[300];
    CHECK(pSslGeneratePreMasterKey(
        prov, rsa_pub,
        (G_NCRYPT_KEY_HANDLE *)(void *)overlap,
        0x0303u, 0x009Cu, &ver_desc,
        overlap + 16, 256u,
        (DWORD *)(void *)(overlap + 4),
        G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);

    // Invalid / unfinalized / non-RSA hPublicKey
    G_NCRYPT_KEY_HANDLE unfin = 0, ec_key = 0, aes_key = 0;
    CHECK(pNCryptCreatePersistedKey(ksp, &unfin, L"RSA", NULL, 0, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptCreatePersistedKey(ksp, &ec_key, L"ECDSA_P256", NULL, 0, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptFinalizeKey(ec_key, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptCreatePersistedKey(ksp, &aes_key, L"AES", NULL, 0, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptFinalizeKey(aes_key, 0) == G_ERROR_SUCCESS);

    CHECK(pSslGeneratePreMasterKey(prov, 0, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_HANDLE);
    CHECK(pSslGeneratePreMasterKey(prov, unfin, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_BAD_KEY_STATE);
    CHECK(pSslGeneratePreMasterKey(prov, ec_key, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_NOT_SUPPORTED);
    CHECK(pSslGeneratePreMasterKey(prov, aes_key, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_BAD_FLAGS);

    // Guarded / read-only guest memory protection checks
    BYTE *noacc = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(noacc != NULL && ro != NULL);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, (G_NCRYPT_KEY_HANDLE *)(void *)ro, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, (const G_NCryptBufferDesc *)(const void *)noacc, ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ro, 256u, &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    CHECK(pSslGeneratePreMasterKey(prov, rsa_pub, &h_tmp, 0x0303u, 0x009Cu, &ver_desc, ct_tmp, sizeof(ct_tmp), (DWORD *)(void *)ro, G_NCRYPT_SSL_CLIENT_FLAG) == G_NTE_INVALID_PARAMETER);
    CHECK(VirtualFree(noacc, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));

    // Provider refcount lifecycle: freeing prov while a PreMasterKey is alive keeps prov
    // alive until the PreMasterKey is freed.
    G_NCRYPT_PROV_HANDLE ref_prov = 0;
    G_NCRYPT_KEY_HANDLE ref_pms = 0;
    CHECK(pSslOpenProvider(&ref_prov, NULL, 0) == G_ERROR_SUCCESS);
    CHECK(pSslGeneratePreMasterKey(
        ref_prov, rsa_pub, &ref_pms, 0xFEFDu, 0x009Cu, &ver_desc,
        ct_tmp, sizeof(ct_tmp), &len_tmp, G_NCRYPT_SSL_CLIENT_FLAG) == G_ERROR_SUCCESS);
    CHECK(pSslFreeObject(ref_prov, 0) == G_ERROR_SUCCESS);
    CHECK(pSslFreeObject(ref_pms, 0) == G_ERROR_SUCCESS);
    CHECK(pSslFreeObject(ref_prov, 0) == G_NTE_INVALID_HANDLE);

    // Clean up all remaining SSL and NCrypt handles.
    ULONG_PTR ssl_handles[] = {
        h_pms1, h_pms2, h_ems_pms, m_client, m_server, ems_c, ems_s,
        c_read, c_write, s_read, s_write, hh, hh384, ssl_rsa_priv, other, prov,
    };
    for (size_t i = 0; i < sizeof(ssl_handles) / sizeof(ssl_handles[0]); i++) {
        CHECK(pSslFreeObject(ssl_handles[i], 0) == G_ERROR_SUCCESS);
    }
    CHECK(pSslFreeObject(prov, 0) == G_NTE_INVALID_HANDLE);

    ULONG_PTR ncrypt_handles[] = { aes_key, ec_key, unfin, rsa_pub, rsa_priv, ksp };
    for (size_t i = 0; i < sizeof(ncrypt_handles) / sizeof(ncrypt_handles[0]); i++) {
        CHECK(pNCryptFreeObject(ncrypt_handles[i]) == G_ERROR_SUCCESS);
    }

    puts("PASS zero_notify175");
    return 0;
}
