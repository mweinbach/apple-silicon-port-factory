// Dynamic Win64 guest test for verified guest-local ncrypt.dll retail exports:
//   ncrypt.dll!NCryptNotifyChangeKey (#85, RVA 0x1a6a0)
//   ncrypt.dll!NCryptTranslateHandle (#102, RVA 0x10980)
// Withheld failure-only router exports (remain Wine 12 exception thunks):
//   ncrypt.dll!GetKeyStorageInterface (#60, RVA 0x1a3a0 -> 0x8007007f)
//   ncrypt.dll!GetSChannelInterface   (#61, RVA 0x1a3a0 -> 0x8007007f)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

typedef LONG SECURITY_STATUS;
typedef ULONG_PTR G_NCRYPT_PROV_HANDLE;
typedef ULONG_PTR G_NCRYPT_KEY_HANDLE;
typedef ULONG_PTR G_HCRYPTPROV;
typedef ULONG_PTR G_HCRYPTKEY;
typedef ULONG_PTR G_HCRYPTHASH;

#define G_ERROR_SUCCESS            ((SECURITY_STATUS)0x00000000L)
#define G_NTE_BAD_UID              ((SECURITY_STATUS)0x80090001L)
#define G_NTE_BAD_KEY              ((SECURITY_STATUS)0x80090003L)
#define G_NTE_BAD_SIGNATURE        ((SECURITY_STATUS)0x80090006L)
#define G_NTE_BAD_FLAGS            ((SECURITY_STATUS)0x80090009L)
#define G_NTE_BAD_KEY_STATE        ((SECURITY_STATUS)0x8009000BL)
#define G_NTE_PERM                 ((SECURITY_STATUS)0x80090010L)
#define G_NTE_BAD_PROVIDER         ((SECURITY_STATUS)0x80090013L)
#define G_NTE_BAD_KEYSET           ((SECURITY_STATUS)0x80090016L)
#define G_NTE_INVALID_HANDLE       ((SECURITY_STATUS)0x80090026L)
#define G_NTE_INVALID_PARAMETER    ((SECURITY_STATUS)0x80090027L)

#define G_NCRYPT_REGISTER_NOTIFY_FLAG    0x00000001u
#define G_NCRYPT_UNREGISTER_NOTIFY_FLAG  0x00000002u
#define G_NCRYPT_PAD_PKCS1_FLAG          0x00000002u
#define G_NCRYPT_MACHINE_KEY_FLAG        0x00000020u
#define G_NCRYPT_OVERWRITE_KEY_FLAG      0x00000080u

#define G_PROV_RSA_AES             24u
#define G_CRYPT_VERIFYCONTEXT      0xF0000000u
#define G_CRYPT_EXPORTABLE         0x00000001u
#define G_AT_KEYEXCHANGE           1u
#define G_AT_SIGNATURE             2u
#define G_CALG_SHA_256             0x0000800Cu
#define G_CALG_AES_256             0x00006610u
#define G_HP_HASHVAL               0x0002u
#define G_PUBLICKEYBLOB            0x06u

typedef struct {
    LPCWSTR pszAlgId;
} G_BCRYPT_PKCS1_PADDING_INFO;

typedef SECURITY_STATUS (WINAPI *fn_NCryptOpenStorageProvider)(G_NCRYPT_PROV_HANDLE *, LPCWSTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_NCryptFreeObject)(ULONG_PTR);
typedef SECURITY_STATUS (WINAPI *fn_NCryptIsKeyHandle)(G_NCRYPT_KEY_HANDLE);
typedef SECURITY_STATUS (WINAPI *fn_NCryptCreatePersistedKey)(G_NCRYPT_PROV_HANDLE, G_NCRYPT_KEY_HANDLE *, LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_NCryptFinalizeKey)(G_NCRYPT_KEY_HANDLE, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_NCryptDeleteKey)(G_NCRYPT_KEY_HANDLE, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_NCryptGetProperty)(ULONG_PTR, LPCWSTR, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_NCryptExportKey)(G_NCRYPT_KEY_HANDLE, G_NCRYPT_KEY_HANDLE, LPCWSTR, const void *, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_NCryptSignHash)(G_NCRYPT_KEY_HANDLE, void *, const BYTE *, DWORD, BYTE *, DWORD, DWORD *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_NCryptVerifySignature)(G_NCRYPT_KEY_HANDLE, void *, const BYTE *, DWORD, const BYTE *, DWORD, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_NCryptNotifyChangeKey)(G_NCRYPT_PROV_HANDLE, HANDLE *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_NCryptTranslateHandle)(G_NCRYPT_PROV_HANDLE *, G_NCRYPT_KEY_HANDLE *, G_HCRYPTPROV, G_HCRYPTKEY, DWORD, DWORD);

typedef BOOL (WINAPI *fn_CryptAcquireContextW)(G_HCRYPTPROV *, LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef BOOL (WINAPI *fn_CryptReleaseContext)(G_HCRYPTPROV, DWORD);
typedef BOOL (WINAPI *fn_CryptGenKey)(G_HCRYPTPROV, DWORD, DWORD, G_HCRYPTKEY *);
typedef BOOL (WINAPI *fn_CryptDestroyKey)(G_HCRYPTKEY);
typedef BOOL (WINAPI *fn_CryptExportKey)(G_HCRYPTKEY, G_HCRYPTKEY, DWORD, DWORD, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptCreateHash)(G_HCRYPTPROV, DWORD, G_HCRYPTKEY, DWORD, G_HCRYPTHASH *);
typedef BOOL (WINAPI *fn_CryptHashData)(G_HCRYPTHASH, const BYTE *, DWORD, DWORD);
typedef BOOL (WINAPI *fn_CryptGetHashParam)(G_HCRYPTHASH, DWORD, BYTE *, DWORD *, DWORD);
typedef BOOL (WINAPI *fn_CryptSignHashW)(G_HCRYPTHASH, DWORD, LPCWSTR, DWORD, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptVerifySignatureW)(G_HCRYPTHASH, const BYTE *, DWORD, G_HCRYPTKEY, LPCWSTR, DWORD);
typedef BOOL (WINAPI *fn_CryptDestroyHash)(G_HCRYPTHASH);

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

static void reverse_bytes(BYTE *buf, size_t len) {
    for (size_t i = 0; i < len / 2; i++) {
        BYTE tmp = buf[i];
        buf[i] = buf[len - 1 - i];
        buf[len - 1 - i] = tmp;
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ncrypt = LoadLibraryW(L"ncrypt.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && ncrypt != NULL && advapi != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ncrypt) && is_port_builtin(advapi));

    GET(ncrypt, fn_NCryptOpenStorageProvider, NCryptOpenStorageProvider);
    GET(ncrypt, fn_NCryptFreeObject, NCryptFreeObject);
    GET(ncrypt, fn_NCryptIsKeyHandle, NCryptIsKeyHandle);
    GET(ncrypt, fn_NCryptCreatePersistedKey, NCryptCreatePersistedKey);
    GET(ncrypt, fn_NCryptFinalizeKey, NCryptFinalizeKey);
    GET(ncrypt, fn_NCryptDeleteKey, NCryptDeleteKey);
    GET(ncrypt, fn_NCryptGetProperty, NCryptGetProperty);
    GET(ncrypt, fn_NCryptExportKey, NCryptExportKey);
    GET(ncrypt, fn_NCryptSignHash, NCryptSignHash);
    GET(ncrypt, fn_NCryptVerifySignature, NCryptVerifySignature);
    GET(ncrypt, fn_NCryptNotifyChangeKey, NCryptNotifyChangeKey);
    GET(ncrypt, fn_NCryptTranslateHandle, NCryptTranslateHandle);

    GET(advapi, fn_CryptAcquireContextW, CryptAcquireContextW);
    GET(advapi, fn_CryptReleaseContext, CryptReleaseContext);
    GET(advapi, fn_CryptGenKey, CryptGenKey);
    GET(advapi, fn_CryptDestroyKey, CryptDestroyKey);
    GET(advapi, fn_CryptExportKey, CryptExportKey);
    GET(advapi, fn_CryptCreateHash, CryptCreateHash);
    GET(advapi, fn_CryptHashData, CryptHashData);
    GET(advapi, fn_CryptGetHashParam, CryptGetHashParam);
    GET(advapi, fn_CryptSignHashW, CryptSignHashW);
    GET(advapi, fn_CryptVerifySignatureW, CryptVerifySignatureW);
    GET(advapi, fn_CryptDestroyHash, CryptDestroyHash);

    /* Withheld failure-only router exports remain distinct non-NULL thunks. */
    FARPROC fp_ksp = GetProcAddress(ncrypt, "GetKeyStorageInterface");
    FARPROC fp_sch = GetProcAddress(ncrypt, "GetSChannelInterface");
    CHECK(fp_ksp != NULL && fp_sch != NULL);
    CHECK((void *)fp_ksp != (void *)pNCryptNotifyChangeKey);
    CHECK((void *)fp_ksp != (void *)pNCryptTranslateHandle);
    CHECK((void *)fp_sch != (void *)pNCryptNotifyChangeKey);
    CHECK((void *)fp_sch != (void *)pNCryptTranslateHandle);

    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    BYTE *noacc_page = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    CHECK(ro_page != NULL && noacc_page != NULL);

    /* =====================================================================
     * 1. NCryptNotifyChangeKey: validation, unaligned slots, scoping, cleanup
     * ===================================================================== */
    G_NCRYPT_PROV_HANDLE h_prov = 0;
    CHECK(pNCryptOpenStorageProvider(&h_prov, NULL, 0) == G_ERROR_SUCCESS);
    CHECK(h_prov != 0);

    BYTE raw_ev[sizeof(HANDLE) + 2];
    memset(raw_ev, 0xA5, sizeof(raw_ev));
    HANDLE *unaligned_ev = (HANDLE *)(void *)(raw_ev + 1);
    HANDLE sentinel = (HANDLE)(uintptr_t)0x12345678ULL;
    memcpy(unaligned_ev, &sentinel, sizeof(sentinel));

    CHECK(pNCryptNotifyChangeKey(0, unaligned_ev, G_NCRYPT_REGISTER_NOTIFY_FLAG) == G_NTE_INVALID_HANDLE);
    CHECK(pNCryptNotifyChangeKey((G_NCRYPT_PROV_HANDLE)0xDEADBEEFULL, unaligned_ev, G_NCRYPT_REGISTER_NOTIFY_FLAG) == G_NTE_INVALID_HANDLE);
    CHECK(pNCryptNotifyChangeKey(h_prov, NULL, G_NCRYPT_REGISTER_NOTIFY_FLAG) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptNotifyChangeKey(h_prov, (HANDLE *)(void *)ro_page, G_NCRYPT_REGISTER_NOTIFY_FLAG) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptNotifyChangeKey(h_prov, (HANDLE *)(void *)noacc_page, G_NCRYPT_UNREGISTER_NOTIFY_FLAG) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptNotifyChangeKey(h_prov, unaligned_ev, 0) == G_NTE_BAD_FLAGS);
    CHECK(pNCryptNotifyChangeKey(h_prov, unaligned_ev, G_NCRYPT_REGISTER_NOTIFY_FLAG | G_NCRYPT_UNREGISTER_NOTIFY_FLAG) == G_NTE_BAD_FLAGS);
    CHECK(pNCryptNotifyChangeKey(h_prov, unaligned_ev, G_NCRYPT_UNREGISTER_NOTIFY_FLAG | G_NCRYPT_MACHINE_KEY_FLAG) == G_NTE_BAD_FLAGS);
    CHECK(pNCryptNotifyChangeKey(h_prov, unaligned_ev, G_NCRYPT_REGISTER_NOTIFY_FLAG | 0x80u) == G_NTE_BAD_FLAGS);

    HANDLE got_ev = NULL;
    memcpy(&got_ev, unaligned_ev, sizeof(got_ev));
    CHECK(got_ev == sentinel);
    CHECK(raw_ev[0] == 0xA5 && raw_ev[sizeof(HANDLE) + 1] == 0xA5);

    /* Register user & machine change notifications. */
    CHECK(pNCryptNotifyChangeKey(h_prov, unaligned_ev, G_NCRYPT_REGISTER_NOTIFY_FLAG) == G_ERROR_SUCCESS);
    CHECK(raw_ev[0] == 0xA5 && raw_ev[sizeof(HANDLE) + 1] == 0xA5);
    HANDLE h_user_ev = NULL;
    memcpy(&h_user_ev, unaligned_ev, sizeof(h_user_ev));
    CHECK(h_user_ev != NULL && h_user_ev != INVALID_HANDLE_VALUE);
    CHECK(WaitForSingleObject(h_user_ev, 0) == WAIT_TIMEOUT);

    HANDLE h_mach_ev = NULL;
    CHECK(pNCryptNotifyChangeKey(h_prov, &h_mach_ev, G_NCRYPT_REGISTER_NOTIFY_FLAG | G_NCRYPT_MACHINE_KEY_FLAG) == G_ERROR_SUCCESS);
    CHECK(h_mach_ev != NULL && h_mach_ev != INVALID_HANDLE_VALUE && h_mach_ev != h_user_ev);
    CHECK(WaitForSingleObject(h_mach_ev, 0) == WAIT_TIMEOUT);

    /* Ephemeral key finalize must NOT signal persisted-store listeners; key handle rejected as hProvider. */
    G_NCRYPT_KEY_HANDLE h_ephem = 0;
    CHECK(pNCryptCreatePersistedKey(h_prov, &h_ephem, L"AES", NULL, 0, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptNotifyChangeKey(h_ephem, &h_mach_ev, G_NCRYPT_REGISTER_NOTIFY_FLAG) == G_NTE_INVALID_HANDLE);
    CHECK(pNCryptFinalizeKey(h_ephem, 0) == G_ERROR_SUCCESS);
    CHECK(WaitForSingleObject(h_user_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h_mach_ev, 0) == WAIT_TIMEOUT);
    CHECK(pNCryptFreeObject(h_ephem) == G_ERROR_SUCCESS);

    /* Persisted user key finalize signals user event only. */
    G_NCRYPT_KEY_HANDLE h_uk = 0;
    CHECK(pNCryptCreatePersistedKey(h_prov, &h_uk, L"AES", L"zero_ncrypt50_uk", 0, G_NCRYPT_OVERWRITE_KEY_FLAG) == G_ERROR_SUCCESS);
    CHECK(pNCryptFinalizeKey(h_uk, 0) == G_ERROR_SUCCESS);
    CHECK(WaitForSingleObject(h_user_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h_mach_ev, 0) == WAIT_TIMEOUT);

    /* Second user listener fires on persisted user key delete. */
    HANDLE h_user_ev2 = NULL;
    CHECK(pNCryptNotifyChangeKey(h_prov, &h_user_ev2, G_NCRYPT_REGISTER_NOTIFY_FLAG) == G_ERROR_SUCCESS);
    CHECK(WaitForSingleObject(h_user_ev2, 0) == WAIT_TIMEOUT);
    CHECK(pNCryptDeleteKey(h_uk, 0) == G_ERROR_SUCCESS);
    CHECK(WaitForSingleObject(h_user_ev2, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h_mach_ev, 0) == WAIT_TIMEOUT);

    /* Persisted machine key finalize signals machine listener. */
    G_NCRYPT_KEY_HANDLE h_mk = 0;
    CHECK(pNCryptCreatePersistedKey(h_prov, &h_mk, L"AES", L"zero_ncrypt50_mk", 0, G_NCRYPT_MACHINE_KEY_FLAG | G_NCRYPT_OVERWRITE_KEY_FLAG) == G_ERROR_SUCCESS);
    CHECK(pNCryptFinalizeKey(h_mk, 0) == G_ERROR_SUCCESS);
    CHECK(WaitForSingleObject(h_mach_ev, 0) == WAIT_OBJECT_0);
    CHECK(pNCryptDeleteKey(h_mk, 0) == G_ERROR_SUCCESS);

    /* Foreign Win32 event is rejected without closing it. */
    HANDLE h_foreign = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(h_foreign != NULL);
    HANDLE h_foreign_saved = h_foreign;
    CHECK(pNCryptNotifyChangeKey(h_prov, &h_foreign, G_NCRYPT_UNREGISTER_NOTIFY_FLAG) == G_NTE_INVALID_HANDLE);
    CHECK(h_foreign == h_foreign_saved);
    CHECK(WaitForSingleObject(h_foreign_saved, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(h_foreign_saved));

    /* Protected handle resists unregister with NTE_PERM until protection is cleared. */
    CHECK(SetHandleInformation(h_user_ev2, HANDLE_FLAG_PROTECT_FROM_CLOSE, HANDLE_FLAG_PROTECT_FROM_CLOSE));
    CHECK(pNCryptNotifyChangeKey(h_prov, &h_user_ev2, G_NCRYPT_UNREGISTER_NOTIFY_FLAG) == G_NTE_PERM);
    CHECK(h_user_ev2 != INVALID_HANDLE_VALUE);
    CHECK(SetHandleInformation(h_user_ev2, HANDLE_FLAG_PROTECT_FROM_CLOSE, 0));
    CHECK(pNCryptNotifyChangeKey(h_prov, &h_user_ev2, G_NCRYPT_UNREGISTER_NOTIFY_FLAG) == G_ERROR_SUCCESS);
    CHECK(h_user_ev2 == INVALID_HANDLE_VALUE);

    /* Unregister unaligned user handle -> sets INVALID_HANDLE_VALUE, invalidates handle. */
    CHECK(pNCryptNotifyChangeKey(h_prov, unaligned_ev, G_NCRYPT_UNREGISTER_NOTIFY_FLAG) == G_ERROR_SUCCESS);
    CHECK(raw_ev[0] == 0xA5 && raw_ev[sizeof(HANDLE) + 1] == 0xA5);
    memcpy(&got_ev, unaligned_ev, sizeof(got_ev));
    CHECK(got_ev == INVALID_HANDLE_VALUE);
    CHECK(WaitForSingleObject(h_user_ev, 0) == WAIT_FAILED);
    CHECK(pNCryptNotifyChangeKey(h_prov, unaligned_ev, G_NCRYPT_UNREGISTER_NOTIFY_FLAG) == G_NTE_INVALID_HANDLE);

    CHECK(pNCryptNotifyChangeKey(h_prov, &h_mach_ev, G_NCRYPT_UNREGISTER_NOTIFY_FLAG) == G_ERROR_SUCCESS);
    CHECK(h_mach_ev == INVALID_HANDLE_VALUE);

    /* =====================================================================
     * 2. NCryptTranslateHandle: CAPI <-> CNG RSA interop & validation
     * ===================================================================== */
    G_HCRYPTPROV h_capi = 0;
    CHECK(pCryptAcquireContextW(&h_capi, L"zero_ncrypt50_capi", NULL, G_PROV_RSA_AES, G_CRYPT_VERIFYCONTEXT));

    G_HCRYPTKEY h_sig_key = 0;
    G_HCRYPTKEY h_kx_key = 0;
    CHECK(pCryptGenKey(h_capi, G_AT_SIGNATURE, (1024u << 16) | G_CRYPT_EXPORTABLE, &h_sig_key));
    CHECK(pCryptGenKey(h_capi, G_AT_KEYEXCHANGE, (1024u << 16) | G_CRYPT_EXPORTABLE, &h_kx_key));

    BYTE raw_prov[sizeof(G_NCRYPT_PROV_HANDLE) + 2];
    BYTE raw_key[sizeof(G_NCRYPT_KEY_HANDLE) + 2];
    memset(raw_prov, 0x5A, sizeof(raw_prov));
    memset(raw_key, 0x3C, sizeof(raw_key));
    G_NCRYPT_PROV_HANDLE *unaligned_prov = (G_NCRYPT_PROV_HANDLE *)(void *)(raw_prov + 1);
    G_NCRYPT_KEY_HANDLE *unaligned_key = (G_NCRYPT_KEY_HANDLE *)(void *)(raw_key + 1);
    G_NCRYPT_PROV_HANDLE p_sent = (G_NCRYPT_PROV_HANDLE)0x11112222ULL;
    G_NCRYPT_KEY_HANDLE k_sent = (G_NCRYPT_KEY_HANDLE)0x33334444ULL;
    memcpy(unaligned_prov, &p_sent, sizeof(p_sent));
    memcpy(unaligned_key, &k_sent, sizeof(k_sent));

    /* Negative validation checks leave unaligned output slots untouched. */
    CHECK(pNCryptTranslateHandle(unaligned_prov, NULL, h_capi, h_sig_key, 0, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptTranslateHandle(unaligned_prov, unaligned_key, 0, h_sig_key, 0, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptTranslateHandle(unaligned_prov, unaligned_key, h_capi, h_sig_key, 0, 1) == G_NTE_BAD_FLAGS);
    CHECK(pNCryptTranslateHandle(unaligned_prov, (G_NCRYPT_KEY_HANDLE *)(void *)ro_page, h_capi, h_sig_key, 0, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptTranslateHandle((G_NCRYPT_PROV_HANDLE *)(void *)noacc_page, unaligned_key, h_capi, h_sig_key, 0, 0) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptTranslateHandle(unaligned_prov, unaligned_key, (G_HCRYPTPROV)0xBAD0C0DEULL, h_sig_key, 0, 0) == G_NTE_BAD_UID);
    CHECK(pNCryptTranslateHandle(unaligned_prov, unaligned_key, h_capi, (G_HCRYPTKEY)0xBAD0C0DEULL, 0, 0) == G_NTE_BAD_KEY);
    CHECK(pNCryptTranslateHandle(unaligned_prov, unaligned_key, h_capi, 0, 99u, 0) == G_NTE_INVALID_PARAMETER);

    G_NCRYPT_PROV_HANDLE got_p = 0;
    G_NCRYPT_KEY_HANDLE got_k = 0;
    memcpy(&got_p, unaligned_prov, sizeof(got_p));
    memcpy(&got_k, unaligned_key, sizeof(got_k));
    CHECK(got_p == p_sent && got_k == k_sent);

    /* Unknown third-party CSP name rejected with NTE_BAD_PROVIDER. */
    G_HCRYPTPROV h_unknown = 0;
    CHECK(pCryptAcquireContextW(&h_unknown, NULL, L"Contoso Unknown CSP", G_PROV_RSA_AES, G_CRYPT_VERIFYCONTEXT));
    CHECK(pNCryptTranslateHandle(unaligned_prov, unaligned_key, h_unknown, 0, G_AT_SIGNATURE, 0) == G_NTE_BAD_PROVIDER);
    CHECK(pCryptReleaseContext(h_unknown, 0));

    /* Symmetric session key with dwLegacyKeySpec=0 fails cleanly with NTE_BAD_KEYSET. */
    G_HCRYPTKEY h_aes = 0;
    CHECK(pCryptGenKey(h_capi, G_CALG_AES_256, G_CRYPT_EXPORTABLE, &h_aes));
    CHECK(pNCryptTranslateHandle(unaligned_prov, unaligned_key, h_capi, h_aes, 0, 0) == G_NTE_BAD_KEYSET);
    CHECK(pCryptDestroyKey(h_aes));

    /* Positive 1: translate AT_SIGNATURE via hLegacyKey KP_ALGID auto-detection into unaligned slots. */
    CHECK(pNCryptTranslateHandle(unaligned_prov, unaligned_key, h_capi, h_sig_key, 0, 0) == G_ERROR_SUCCESS);
    CHECK(raw_prov[0] == 0x5A && raw_prov[sizeof(G_NCRYPT_PROV_HANDLE) + 1] == 0x5A);
    CHECK(raw_key[0] == 0x3C && raw_key[sizeof(G_NCRYPT_KEY_HANDLE) + 1] == 0x3C);
    G_NCRYPT_PROV_HANDLE h_nprov = 0;
    G_NCRYPT_KEY_HANDLE h_nkey = 0;
    memcpy(&h_nprov, unaligned_prov, sizeof(h_nprov));
    memcpy(&h_nkey, unaligned_key, sizeof(h_nkey));
    CHECK(h_nprov != 0 && h_nkey != 0);
    CHECK(pNCryptIsKeyHandle(h_nkey) != 0);

    /* Verify translated key properties ("Algorithm Name", "Length", "Name"). */
    wchar_t prop_str[64];
    DWORD cb = 0;
    memset(prop_str, 0, sizeof(prop_str));
    CHECK(pNCryptGetProperty(h_nkey, L"Algorithm Name", (BYTE *)prop_str, sizeof(prop_str), &cb, 0) == G_ERROR_SUCCESS);
    CHECK(wcscmp(prop_str, L"RSA") == 0);

    DWORD key_bits = 0;
    CHECK(pNCryptGetProperty(h_nkey, L"Length", (BYTE *)&key_bits, sizeof(key_bits), &cb, 0) == G_ERROR_SUCCESS);
    CHECK(key_bits == 1024u);

    memset(prop_str, 0, sizeof(prop_str));
    CHECK(pNCryptGetProperty(h_nkey, L"Name", (BYTE *)prop_str, sizeof(prop_str), &cb, 0) == G_ERROR_SUCCESS);
    CHECK(wcscmp(prop_str, L"zero_ncrypt50_capi") == 0);

    /* Public key RSAPUBKEY + modulus matches between CAPI and translated CNG key. */
    DWORD capi_pub_len = 0;
    CHECK(pCryptExportKey(h_sig_key, 0, G_PUBLICKEYBLOB, 0, NULL, &capi_pub_len));
    BYTE *capi_pub = (BYTE *)malloc(capi_pub_len);
    CHECK(capi_pub != NULL);
    CHECK(pCryptExportKey(h_sig_key, 0, G_PUBLICKEYBLOB, 0, capi_pub, &capi_pub_len));

    DWORD cng_pub_len = 0;
    CHECK(pNCryptExportKey(h_nkey, 0, L"CAPIPUBLICBLOB", NULL, NULL, 0, &cng_pub_len, 0) == G_ERROR_SUCCESS);
    CHECK(cng_pub_len == capi_pub_len && cng_pub_len > 8);
    BYTE *cng_pub = (BYTE *)malloc(cng_pub_len);
    CHECK(cng_pub != NULL);
    CHECK(pNCryptExportKey(h_nkey, 0, L"CAPIPUBLICBLOB", NULL, cng_pub, cng_pub_len, &cng_pub_len, 0) == G_ERROR_SUCCESS);
    CHECK(memcmp(cng_pub + 8, capi_pub + 8, cng_pub_len - 8) == 0);
    free(capi_pub);
    free(cng_pub);

    /* Bidirectional RSA-SHA256 PKCS#1 sign/verify interop (CAPI <-> CNG). */
    const BYTE msg[] = "zero_ncrypt_50 CAPI to CNG RSA-SHA256 verification";
    G_HCRYPTHASH h_hash = 0;
    CHECK(pCryptCreateHash(h_capi, G_CALG_SHA_256, 0, 0, &h_hash));
    CHECK(pCryptHashData(h_hash, msg, (DWORD)(sizeof(msg) - 1), 0));
    BYTE digest[32];
    DWORD dlen = sizeof(digest);
    CHECK(pCryptGetHashParam(h_hash, G_HP_HASHVAL, digest, &dlen, 0));
    CHECK(dlen == 32u);

    G_BCRYPT_PKCS1_PADDING_INFO pad = { L"SHA256" };
    DWORD sig_len = 0;
    CHECK(pNCryptSignHash(h_nkey, &pad, digest, 32, NULL, 0, &sig_len, G_NCRYPT_PAD_PKCS1_FLAG) == G_ERROR_SUCCESS);
    CHECK(sig_len == 128u);
    BYTE sig_buf[256];
    CHECK(pNCryptSignHash(h_nkey, &pad, digest, 32, sig_buf, sig_len, &sig_len, G_NCRYPT_PAD_PKCS1_FLAG) == G_ERROR_SUCCESS);
    reverse_bytes(sig_buf, sig_len);
    CHECK(pCryptVerifySignatureW(h_hash, sig_buf, sig_len, h_sig_key, NULL, 0));

    DWORD capi_sig_len = sizeof(sig_buf);
    CHECK(pCryptSignHashW(h_hash, G_AT_SIGNATURE, NULL, 0, sig_buf, &capi_sig_len));
    CHECK(capi_sig_len == 128u);
    reverse_bytes(sig_buf, capi_sig_len);
    CHECK(pNCryptVerifySignature(h_nkey, &pad, digest, 32, sig_buf, capi_sig_len, G_NCRYPT_PAD_PKCS1_FLAG) == G_ERROR_SUCCESS);
    sig_buf[0] ^= 0x01;
    CHECK(pNCryptVerifySignature(h_nkey, &pad, digest, 32, sig_buf, capi_sig_len, G_NCRYPT_PAD_PKCS1_FLAG) == G_NTE_BAD_SIGNATURE);

    /* Positive 2: optional phProvider = NULL, hLegacyKey = 0, explicit AT_KEYEXCHANGE. */
    G_NCRYPT_KEY_HANDLE h_nkx = 0;
    CHECK(pNCryptTranslateHandle(NULL, &h_nkx, h_capi, 0, G_AT_KEYEXCHANGE, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptIsKeyHandle(h_nkx) != 0);
    CHECK(pNCryptFreeObject(h_nkx) == G_ERROR_SUCCESS);

    /* Non-exportable CAPI key honestly fails with NTE_BAD_KEY_STATE (no bypass). */
    G_HCRYPTPROV h_nonexp = 0;
    G_HCRYPTKEY h_nonexp_key = 0;
    CHECK(pCryptAcquireContextW(&h_nonexp, NULL, NULL, G_PROV_RSA_AES, G_CRYPT_VERIFYCONTEXT));
    CHECK(pCryptGenKey(h_nonexp, G_AT_KEYEXCHANGE, (1024u << 16), &h_nonexp_key));
    G_NCRYPT_KEY_HANDLE h_fail = 0;
    CHECK(pNCryptTranslateHandle(NULL, &h_fail, h_nonexp, h_nonexp_key, 0, 0) == G_NTE_BAD_KEY_STATE);
    CHECK(h_fail == 0);
    CHECK(pCryptDestroyKey(h_nonexp_key));
    CHECK(pCryptReleaseContext(h_nonexp, 0));

    /* Positive 3: pre-persisted CNG key bridged by matching container name. */
    G_NCRYPT_KEY_HANDLE h_ecdsa = 0;
    CHECK(pNCryptCreatePersistedKey(h_prov, &h_ecdsa, L"ECDSA_P256", L"zero_ncrypt50_cng_bridge", 0, G_NCRYPT_OVERWRITE_KEY_FLAG) == G_ERROR_SUCCESS);
    CHECK(pNCryptFinalizeKey(h_ecdsa, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptFreeObject(h_ecdsa) == G_ERROR_SUCCESS);

    G_HCRYPTPROV h_capi_bridge = 0;
    CHECK(pCryptAcquireContextW(&h_capi_bridge, L"zero_ncrypt50_cng_bridge", NULL, G_PROV_RSA_AES, G_CRYPT_VERIFYCONTEXT));
    G_NCRYPT_PROV_HANDLE h_bprov = 0;
    G_NCRYPT_KEY_HANDLE h_bkey = 0;
    CHECK(pNCryptTranslateHandle(&h_bprov, &h_bkey, h_capi_bridge, 0, 0, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptIsKeyHandle(h_bkey) != 0);
    memset(prop_str, 0, sizeof(prop_str));
    CHECK(pNCryptGetProperty(h_bkey, L"Algorithm Name", (BYTE *)prop_str, sizeof(prop_str), &cb, 0) == G_ERROR_SUCCESS);
    CHECK(wcscmp(prop_str, L"ECDSA_P256") == 0);

    CHECK(pNCryptDeleteKey(h_bkey, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptFreeObject(h_bprov) == G_ERROR_SUCCESS);
    CHECK(pCryptReleaseContext(h_capi_bridge, 0));

    CHECK(pCryptDestroyHash(h_hash));
    CHECK(pNCryptFreeObject(h_nkey) == G_ERROR_SUCCESS);
    CHECK(pNCryptFreeObject(h_nprov) == G_ERROR_SUCCESS);
    CHECK(pCryptDestroyKey(h_sig_key));
    CHECK(pCryptDestroyKey(h_kx_key));
    CHECK(pCryptReleaseContext(h_capi, 0));
    CHECK(pNCryptFreeObject(h_prov) == G_ERROR_SUCCESS);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(noacc_page, 0, MEM_RELEASE));

    puts("PASS zero_ncrypt_50");
    return 0;
}
