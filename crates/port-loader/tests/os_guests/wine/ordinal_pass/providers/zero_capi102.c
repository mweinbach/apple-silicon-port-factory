// Dynamic Win64 guest test for verified historical Windows 7 SP1 / Windows 8
// crypt32.dll legacy Unicode (*U) CryptoAPI and Registry helpers (capi102):
//   CryptEnumProvidersU
//   CryptSetProviderU
//   CryptSignHashU
//   CryptVerifySignatureU
//   RegCreateKeyExU
//   RegOpenKeyExU
//   RegQueryValueExU
//   RegSetValueExU
//   RegDeleteValueU
//   RegEnumValueU
//   RegQueryInfoKeyU
//   RegCreateHKCUKeyExU
//   RegOpenHKCUKeyExU
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define G_ERROR_SUCCESS            0u
#define G_ERROR_FILE_NOT_FOUND     2u
#define G_ERROR_INVALID_PARAMETER  87u
#define G_ERROR_MORE_DATA          234u
#define G_ERROR_NO_MORE_ITEMS      259u
#define G_ERROR_NOACCESS           998u

#define G_PROV_RSA_FULL            1u
#define G_PROV_RSA_AES             24u
#define G_CRYPT_VERIFYCONTEXT      0xF0000000u
#define G_CRYPT_USER_DEFAULT       2u
#define G_CRYPT_EXPORTABLE         0x00000001u
#define G_CRYPT_NOHASHOID          0x00000001u
#define G_AT_SIGNATURE             2u
#define G_PUBLICKEYBLOB            6u
#define G_CALG_SHA_256             0x0000800Cu

#define G_NTE_BAD_SIGNATURE        0x80090006u
#define G_NTE_BAD_FLAGS            0x80090009u
#define G_NTE_BAD_PROVIDER         0x80090013u
#define G_NTE_BAD_PROV_TYPE        0x80090014u

#define G_HKEY_CURRENT_USER        ((HKEY)(uintptr_t)(intptr_t)(int32_t)0x80000001)
#define G_HKEY_CURRENT_USER_ZEXT   ((HKEY)(uintptr_t)0x80000001u)
#define G_KEY_ALL_ACCESS           0x000F003Fu
#define G_KEY_READ                 0x00020019u
#define G_REG_OPTION_VOLATILE      1u
#define G_REG_CREATED_NEW_KEY      1u
#define G_REG_OPENED_EXISTING_KEY  2u
#define G_REG_SZ                   1u
#define G_REG_BINARY               3u
#define G_REG_DWORD                4u
#define G_GUARD_STRIDE             0x4000u

typedef BOOL (WINAPI *fn_CryptEnumProvidersU)(DWORD, const DWORD *, DWORD, DWORD *, LPWSTR, DWORD *);
typedef BOOL (WINAPI *fn_CryptSetProviderU)(LPCWSTR, DWORD);
typedef BOOL (WINAPI *fn_CryptSignHashU)(size_t, DWORD, LPCWSTR, DWORD, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptVerifySignatureU)(size_t, const BYTE *, DWORD, size_t, LPCWSTR, DWORD);

typedef LONG (WINAPI *fn_RegCreateKeyExU)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *fn_RegOpenKeyExU)(HKEY, LPCWSTR, DWORD, REGSAM, HKEY *);
typedef LONG (WINAPI *fn_RegQueryValueExU)(HKEY, LPCWSTR, DWORD *, DWORD *, BYTE *, DWORD *);
typedef LONG (WINAPI *fn_RegSetValueExU)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteValueU)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegEnumValueU)(
    HKEY, DWORD, LPWSTR, DWORD *, DWORD *, DWORD *, BYTE *, DWORD *);
typedef LONG (WINAPI *fn_RegQueryInfoKeyU)(
    HKEY, LPWSTR, DWORD *, DWORD *, DWORD *, DWORD *, DWORD *,
    DWORD *, DWORD *, DWORD *, DWORD *, FILETIME *);

typedef BOOL (WINAPI *fn_CryptEnumProvidersW)(DWORD, const DWORD *, DWORD, DWORD *, LPWSTR, DWORD *);
typedef BOOL (WINAPI *fn_CryptGetDefaultProviderW)(DWORD, const DWORD *, DWORD, LPWSTR, DWORD *);
typedef BOOL (WINAPI *fn_CryptAcquireContextW)(size_t *, LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef BOOL (WINAPI *fn_CryptReleaseContext)(size_t, DWORD);
typedef BOOL (WINAPI *fn_CryptGenKey)(size_t, DWORD, DWORD, size_t *);
typedef BOOL (WINAPI *fn_CryptExportKey)(size_t, size_t, DWORD, DWORD, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptImportKey)(size_t, const BYTE *, DWORD, size_t, DWORD, size_t *);
typedef BOOL (WINAPI *fn_CryptDestroyKey)(size_t);
typedef BOOL (WINAPI *fn_CryptCreateHash)(size_t, DWORD, size_t, DWORD, size_t *);
typedef BOOL (WINAPI *fn_CryptHashData)(size_t, const BYTE *, DWORD, DWORD);
typedef BOOL (WINAPI *fn_CryptDestroyHash)(size_t);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, DWORD *, DWORD *, BYTE *, DWORD *);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);

static void copy_wide_unaligned(BYTE *dst, LPCWSTR src) {
    size_t len = wcslen(src) + 1u;
    memcpy(dst, src, len * sizeof(WCHAR));
}

static int test_capi_providers_u(HMODULE c32, HMODULE adv, BYTE *boundary) {
    GET(c32, fn_CryptEnumProvidersU, CryptEnumProvidersU);
    GET(c32, fn_CryptSetProviderU, CryptSetProviderU);
    GET(adv, fn_CryptEnumProvidersW, CryptEnumProvidersW);
    GET(adv, fn_CryptGetDefaultProviderW, CryptGetDefaultProviderW);

    DWORD count = 0u;
    int saw_rsa_aes = 0;
    for (;;) {
        BYTE pt_raw[6];
        BYTE cb_raw[6];
        memset(pt_raw, 0xAA, sizeof(pt_raw));
        memset(cb_raw, 0xBB, sizeof(cb_raw));
        DWORD *pt_u = (DWORD *)(void *)(pt_raw + 1);
        DWORD *cb_u = (DWORD *)(void *)(cb_raw + 1);

        BOOL ok_u = pCryptEnumProvidersU(count, NULL, 0u, pt_u, NULL, cb_u);
        DWORD pt_w = 0u;
        DWORD cb_w = 0u;
        BOOL ok_w = pCryptEnumProvidersW(count, NULL, 0u, &pt_w, NULL, &cb_w);
        CHECK(ok_u == ok_w);
        if (!ok_u) {
            CHECK(GetLastError() == G_ERROR_NO_MORE_ITEMS);
            break;
        }

        DWORD got_pt = 0u;
        DWORD got_cb = 0u;
        memcpy(&got_pt, pt_raw + 1, 4u);
        memcpy(&got_cb, cb_raw + 1, 4u);
        CHECK(got_pt == pt_w && got_cb == cb_w);
        CHECK(pt_raw[0] == 0xAAu && pt_raw[5] == 0xAAu);
        CHECK(cb_raw[0] == 0xBBu && cb_raw[5] == 0xBBu);
        CHECK(cb_w >= 4u && cb_w <= 512u);

        /* Short buffer returns ERROR_MORE_DATA with exact required size. */
        BYTE tiny_raw[8];
        memset(tiny_raw, 0x5A, sizeof(tiny_raw));
        DWORD tiny_cb = 2u;
        CHECK(pCryptEnumProvidersU(count, NULL, 0u, pt_u, (LPWSTR)(void *)(tiny_raw + 1), &tiny_cb) == FALSE);
        CHECK(GetLastError() == G_ERROR_MORE_DATA);
        CHECK(tiny_cb == cb_w);

        /* Unaligned full read matches CryptEnumProvidersW byte-for-byte. */
        BYTE name_raw[520];
        memset(name_raw, 0xCC, sizeof(name_raw));
        DWORD out_cb = cb_w;
        CHECK(pCryptEnumProvidersU(count, NULL, 0u, pt_u, (LPWSTR)(void *)(name_raw + 1), &out_cb) == TRUE);
        CHECK(out_cb == cb_w);
        CHECK(name_raw[0] == 0xCCu && name_raw[1u + cb_w] == 0xCCu);

        WCHAR ref_buf[256];
        DWORD ref_cb = cb_w;
        memset(ref_buf, 0, sizeof(ref_buf));
        CHECK(pCryptEnumProvidersW(count, NULL, 0u, &pt_w, ref_buf, &ref_cb) == TRUE);
        CHECK(ref_cb == cb_w);
        CHECK(memcmp(name_raw + 1, ref_buf, cb_w) == 0);

        if (pt_w == G_PROV_RSA_AES) {
            saw_rsa_aes = 1;
        }
        count++;
    }
    CHECK(count >= 4u && saw_rsa_aes == 1);

    /* Invalid parameter / flags checks. */
    DWORD pt = 0u, cb = 0u, res = 0u;
    CHECK(pCryptEnumProvidersU(0u, &res, 0u, &pt, NULL, &cb) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pCryptEnumProvidersU(0u, NULL, 1u, &pt, NULL, &cb) == FALSE);
    CHECK(GetLastError() == G_NTE_BAD_FLAGS);

    /* Save current user default for PROV_RSA_FULL, mutate via CryptSetProviderU, verify, restore. */
    DWORD orig_cb = 0u;
    CHECK(pCryptGetDefaultProviderW(G_PROV_RSA_FULL, NULL, G_CRYPT_USER_DEFAULT, NULL, &orig_cb) == TRUE);
    CHECK(orig_cb >= 4u && orig_cb <= 512u);
    WCHAR orig_name[256];
    memset(orig_name, 0, sizeof(orig_name));
    CHECK(pCryptGetDefaultProviderW(G_PROV_RSA_FULL, NULL, G_CRYPT_USER_DEFAULT, orig_name, &orig_cb) == TRUE);

    static const WCHAR kEnhanced[] = L"Microsoft Enhanced Cryptographic Provider v1.0";
    BYTE enh_raw[256];
    memset(enh_raw, 0x77, sizeof(enh_raw));
    copy_wide_unaligned(enh_raw + 1, kEnhanced);
    CHECK(pCryptSetProviderU((LPCWSTR)(const void *)(enh_raw + 1), G_PROV_RSA_FULL) == TRUE);

    DWORD cur_cb = 0u;
    CHECK(pCryptGetDefaultProviderW(G_PROV_RSA_FULL, NULL, G_CRYPT_USER_DEFAULT, NULL, &cur_cb) == TRUE);
    WCHAR cur_name[256];
    memset(cur_name, 0, sizeof(cur_name));
    CHECK(pCryptGetDefaultProviderW(G_PROV_RSA_FULL, NULL, G_CRYPT_USER_DEFAULT, cur_name, &cur_cb) == TRUE);
    CHECK(wcscmp(cur_name, kEnhanced) == 0);

    /* Negative CryptSetProviderU paths. */
    CHECK(pCryptSetProviderU(NULL, G_PROV_RSA_FULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pCryptSetProviderU(L"Nonexistent Guest CSP", G_PROV_RSA_FULL) == FALSE);
    CHECK(GetLastError() == G_NTE_BAD_PROVIDER);
    CHECK(pCryptSetProviderU(kEnhanced, 1000u) == FALSE);
    CHECK(GetLastError() == G_NTE_BAD_PROV_TYPE);

    /* Restore original default and verify restoration. */
    CHECK(pCryptSetProviderU(orig_name, G_PROV_RSA_FULL) == TRUE);
    DWORD rest_cb = sizeof(cur_name);
    memset(cur_name, 0, sizeof(cur_name));
    CHECK(pCryptGetDefaultProviderW(G_PROV_RSA_FULL, NULL, G_CRYPT_USER_DEFAULT, cur_name, &rest_cb) == TRUE);
    CHECK(wcscmp(cur_name, orig_name) == 0);

    /* Guard-page checks (0x4000 stride). */
    DWORD g_cb = 256u;
    CHECK(pCryptEnumProvidersU(0u, NULL, 0u, (DWORD *)(void *)(boundary - 2), NULL, &g_cb) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    CHECK(pCryptEnumProvidersU(0u, NULL, 0u, &pt, NULL, (DWORD *)(void *)(boundary - 2)) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    CHECK(pCryptEnumProvidersU(0u, NULL, 0u, &pt, (LPWSTR)(void *)(boundary - 4), &g_cb) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    memset(boundary - 4, 'A', 4u);
    CHECK(pCryptSetProviderU((LPCWSTR)(const void *)(boundary - 4), G_PROV_RSA_FULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    return 0;
}

static int test_capi_sign_verify_u(HMODULE c32, HMODULE adv, BYTE *boundary) {
    GET(c32, fn_CryptSignHashU, CryptSignHashU);
    GET(c32, fn_CryptVerifySignatureU, CryptVerifySignatureU);
    GET(adv, fn_CryptAcquireContextW, CryptAcquireContextW);
    GET(adv, fn_CryptReleaseContext, CryptReleaseContext);
    GET(adv, fn_CryptGenKey, CryptGenKey);
    GET(adv, fn_CryptExportKey, CryptExportKey);
    GET(adv, fn_CryptImportKey, CryptImportKey);
    GET(adv, fn_CryptDestroyKey, CryptDestroyKey);
    GET(adv, fn_CryptCreateHash, CryptCreateHash);
    GET(adv, fn_CryptHashData, CryptHashData);
    GET(adv, fn_CryptDestroyHash, CryptDestroyHash);

    size_t hprov = 0u;
    CHECK(pCryptAcquireContextW(&hprov, NULL, NULL, G_PROV_RSA_AES, G_CRYPT_VERIFYCONTEXT) == TRUE);
    size_t hkey = 0u;
    CHECK(pCryptGenKey(hprov, G_AT_SIGNATURE, (1024u << 16) | G_CRYPT_EXPORTABLE, &hkey) == TRUE);

    DWORD pub_len = 0u;
    CHECK(pCryptExportKey(hkey, 0u, G_PUBLICKEYBLOB, 0u, NULL, &pub_len) == TRUE);
    CHECK(pub_len > 0u && pub_len <= 512u);
    BYTE pub_blob[512];
    CHECK(pCryptExportKey(hkey, 0u, G_PUBLICKEYBLOB, 0u, pub_blob, &pub_len) == TRUE);

    size_t hpub = 0u;
    CHECK(pCryptImportKey(hprov, pub_blob, pub_len, 0u, 0u, &hpub) == TRUE);

    size_t hhash = 0u;
    CHECK(pCryptCreateHash(hprov, G_CALG_SHA_256, 0u, 0u, &hhash) == TRUE);
    static const BYTE kMsg[] = "zero_capi102 guest sign/verify payload";
    CHECK(pCryptHashData(hhash, kMsg, (DWORD)(sizeof(kMsg) - 1u), 0u) == TRUE);

    /* Size query into unaligned pdwSigLen with canaries. */
    BYTE slen_raw[6];
    memset(slen_raw, 0x33, sizeof(slen_raw));
    CHECK(pCryptSignHashU(hhash, G_AT_SIGNATURE, NULL, 0u, NULL, (DWORD *)(void *)(slen_raw + 1)) == TRUE);
    DWORD sig_len = 0u;
    memcpy(&sig_len, slen_raw + 1, 4u);
    CHECK(sig_len == 128u);
    CHECK(slen_raw[0] == 0x33u && slen_raw[5] == 0x33u);

    /* Short buffer -> ERROR_MORE_DATA. */
    BYTE tiny_sig[16];
    DWORD tiny_len = 16u;
    CHECK(pCryptSignHashU(hhash, G_AT_SIGNATURE, NULL, 0u, tiny_sig, &tiny_len) == FALSE);
    CHECK(GetLastError() == G_ERROR_MORE_DATA);
    CHECK(tiny_len == 128u);

    /* Sign into unaligned buffer with unaligned non-null sDescription. */
    BYTE desc_raw[64];
    memset(desc_raw, 0x66, sizeof(desc_raw));
    copy_wide_unaligned(desc_raw + 1, L"guest-capi102");

    BYTE sig_raw[140];
    memset(sig_raw, 0x55, sizeof(sig_raw));
    DWORD out_len = sig_len;
    CHECK(pCryptSignHashU(
        hhash, G_AT_SIGNATURE, (LPCWSTR)(const void *)(desc_raw + 1), 0u, sig_raw + 1, &out_len
    ) == TRUE);
    CHECK(out_len == 128u);
    CHECK(sig_raw[0] == 0x55u && sig_raw[129] == 0x55u);

    /* Verify signature on unaligned buffer against re-imported public key. */
    CHECK(pCryptVerifySignatureU(
        hhash, sig_raw + 1, out_len, hpub, (LPCWSTR)(const void *)(desc_raw + 1), 0u
    ) == TRUE);

    /* Bit flip must fail with NTE_BAD_SIGNATURE. */
    sig_raw[1] ^= 0x01u;
    CHECK(pCryptVerifySignatureU(hhash, sig_raw + 1, out_len, hpub, NULL, 0u) == FALSE);
    CHECK(GetLastError() == G_NTE_BAD_SIGNATURE);

    /* CRYPT_NOHASHOID round-trip. */
    BYTE nooid_sig[128];
    DWORD nooid_len = 128u;
    CHECK(pCryptSignHashU(hhash, G_AT_SIGNATURE, NULL, G_CRYPT_NOHASHOID, nooid_sig, &nooid_len) == TRUE);
    CHECK(nooid_len == 128u);
    CHECK(pCryptVerifySignatureU(hhash, nooid_sig, nooid_len, hpub, NULL, G_CRYPT_NOHASHOID) == TRUE);

    /* Invalid parameters. */
    CHECK(pCryptSignHashU(hhash, G_AT_SIGNATURE, NULL, 0u, NULL, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pCryptVerifySignatureU(hhash, NULL, 128u, hpub, NULL, 0u) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pCryptVerifySignatureU(hhash, nooid_sig, 0u, hpub, NULL, 0u) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* Guard-page checks (0x4000 stride). */
    DWORD g_len = 128u;
    CHECK(pCryptSignHashU(hhash, G_AT_SIGNATURE, NULL, 0u, boundary - 8, &g_len) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    CHECK(pCryptSignHashU(hhash, G_AT_SIGNATURE, NULL, 0u, NULL, (DWORD *)(void *)(boundary - 2)) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    memset(boundary - 4, 'S', 4u);
    CHECK(pCryptSignHashU(hhash, G_AT_SIGNATURE, (LPCWSTR)(const void *)(boundary - 4), 0u, NULL, &g_len) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    CHECK(pCryptVerifySignatureU(hhash, boundary - 8, 128u, hpub, NULL, 0u) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    CHECK(pCryptVerifySignatureU(
        hhash, nooid_sig, nooid_len, hpub, (LPCWSTR)(const void *)(boundary - 4), G_CRYPT_NOHASHOID
    ) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    CHECK(pCryptDestroyHash(hhash) == TRUE);
    CHECK(pCryptDestroyKey(hpub) == TRUE);
    CHECK(pCryptDestroyKey(hkey) == TRUE);
    CHECK(pCryptReleaseContext(hprov, 0u) == TRUE);
    return 0;
}

static int test_reg_u_and_hkcu_u(HMODULE c32, HMODULE adv, BYTE *boundary) {
    GET(c32, fn_RegCreateKeyExU, RegCreateKeyExU);
    GET(c32, fn_RegCreateKeyExU, RegCreateHKCUKeyExU);
    GET(c32, fn_RegOpenKeyExU, RegOpenKeyExU);
    GET(c32, fn_RegOpenKeyExU, RegOpenHKCUKeyExU);
    GET(c32, fn_RegQueryValueExU, RegQueryValueExU);
    GET(c32, fn_RegSetValueExU, RegSetValueExU);
    GET(c32, fn_RegDeleteValueU, RegDeleteValueU);
    GET(c32, fn_RegEnumValueU, RegEnumValueU);
    GET(c32, fn_RegQueryInfoKeyU, RegQueryInfoKeyU);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegQueryValueExW, RegQueryValueExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegCloseKey, RegCloseKey);
    GET(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    GET(adv, fn_RegOverridePredefKey, RegOverridePredefKey);

    static const WCHAR kRoot[] = L"Software\\PortFactoryGuest\\Capi102Guest";
    static const WCHAR kLeaf[] = L"Software\\PortFactoryGuest\\Capi102Guest\\Leaf";
    static const WCHAR kClass[] = L"GuestClass";
    (void)pRegDeleteTreeW(G_HKEY_CURRENT_USER, kRoot);

    /* 1. RegCreateKeyExU with unaligned inputs, class, and outputs. */
    BYTE leaf_str_raw[128];
    BYTE class_str_raw[64];
    BYTE h_raw[sizeof(HKEY) + 2];
    BYTE d_raw[6];
    memset(leaf_str_raw, 0x11, sizeof(leaf_str_raw));
    memset(class_str_raw, 0x22, sizeof(class_str_raw));
    memset(h_raw, 0x33, sizeof(h_raw));
    memset(d_raw, 0x44, sizeof(d_raw));
    copy_wide_unaligned(leaf_str_raw + 1, kLeaf);
    copy_wide_unaligned(class_str_raw + 1, kClass);

    CHECK(pRegCreateKeyExU(
        G_HKEY_CURRENT_USER,
        (LPCWSTR)(const void *)(leaf_str_raw + 1),
        0u,
        (LPWSTR)(void *)(class_str_raw + 1),
        G_REG_OPTION_VOLATILE,
        G_KEY_ALL_ACCESS,
        NULL,
        (HKEY *)(void *)(h_raw + 1),
        (DWORD *)(void *)(d_raw + 1)
    ) == (LONG)G_ERROR_SUCCESS);
    HKEY h_leaf = NULL;
    DWORD disp = 0u;
    memcpy(&h_leaf, h_raw + 1, sizeof(HKEY));
    memcpy(&disp, d_raw + 1, 4u);
    CHECK(h_leaf != NULL && disp == G_REG_CREATED_NEW_KEY);
    CHECK(h_raw[0] == 0x33u && h_raw[sizeof(HKEY) + 1] == 0x33u);
    CHECK(d_raw[0] == 0x44u && d_raw[5] == 0x44u);

    /* Reopen via RegCreateKeyExU reports REG_OPENED_EXISTING_KEY. */
    HKEY h_reopen = NULL;
    DWORD disp2 = 0u;
    CHECK(pRegCreateKeyExU(
        G_HKEY_CURRENT_USER, kLeaf, 0u, NULL, G_REG_OPTION_VOLATILE,
        G_KEY_ALL_ACCESS, NULL, &h_reopen, &disp2
    ) == (LONG)G_ERROR_SUCCESS);
    CHECK(h_reopen != NULL && disp2 == G_REG_OPENED_EXISTING_KEY);
    CHECK(pRegCloseKey(h_reopen) == (LONG)G_ERROR_SUCCESS);

    /* Reserved != 0 -> ERROR_INVALID_PARAMETER. */
    HKEY h_bad = NULL;
    CHECK(pRegCreateKeyExU(
        G_HKEY_CURRENT_USER, kLeaf, 1u, NULL, G_REG_OPTION_VOLATILE,
        G_KEY_ALL_ACCESS, NULL, &h_bad, NULL
    ) == (LONG)G_ERROR_INVALID_PARAMETER);

    /* 2. RegSetValueExU (DWORD, SZ, BINARY, empty) with unaligned data. */
    BYTE dw_raw[6];
    memset(dw_raw, 0x99, sizeof(dw_raw));
    DWORD dw_val = 0xCAFEBABEu;
    memcpy(dw_raw + 1, &dw_val, 4u);
    CHECK(pRegSetValueExU(h_leaf, L"AlphaDword", 0u, G_REG_DWORD, dw_raw + 1, 4u) == (LONG)G_ERROR_SUCCESS);

    static const WCHAR kText[] = L"guest-value-102";
    DWORD text_bytes = (DWORD)((wcslen(kText) + 1u) * sizeof(WCHAR));
    CHECK(pRegSetValueExU(h_leaf, L"BetaText", 0u, G_REG_SZ, (const BYTE *)kText, text_bytes) == (LONG)G_ERROR_SUCCESS);

    static const BYTE kBin[5] = { 0x10u, 0x20u, 0x30u, 0x40u, 0x50u };
    CHECK(pRegSetValueExU(h_leaf, L"GammaBin", 0u, G_REG_BINARY, kBin, 5u) == (LONG)G_ERROR_SUCCESS);
    CHECK(pRegSetValueExU(h_leaf, L"DeltaEmpty", 0u, G_REG_BINARY, NULL, 0u) == (LONG)G_ERROR_SUCCESS);

    /* 3. RegOpenKeyExU + RegQueryValueExU (size probe, ERROR_MORE_DATA, unaligned reads). */
    BYTE open_raw[sizeof(HKEY) + 2];
    memset(open_raw, 0x55, sizeof(open_raw));
    CHECK(pRegOpenKeyExU(
        G_HKEY_CURRENT_USER, (LPCWSTR)(const void *)(leaf_str_raw + 1),
        0u, G_KEY_READ, (HKEY *)(void *)(open_raw + 1)
    ) == (LONG)G_ERROR_SUCCESS);
    HKEY h_open = NULL;
    memcpy(&h_open, open_raw + 1, sizeof(HKEY));
    CHECK(h_open != NULL && open_raw[0] == 0x55u && open_raw[sizeof(HKEY) + 1] == 0x55u);

    BYTE ty_raw[6];
    BYTE cb_raw[6];
    memset(ty_raw, 0x66, sizeof(ty_raw));
    memset(cb_raw, 0x77, sizeof(cb_raw));
    CHECK(pRegQueryValueExU(
        h_open, L"BetaText", NULL, (DWORD *)(void *)(ty_raw + 1), NULL, (DWORD *)(void *)(cb_raw + 1)
    ) == (LONG)G_ERROR_SUCCESS);
    DWORD q_ty = 0u, q_cb = 0u;
    memcpy(&q_ty, ty_raw + 1, 4u);
    memcpy(&q_cb, cb_raw + 1, 4u);
    CHECK(q_ty == G_REG_SZ && q_cb == text_bytes);

    BYTE small_buf[4];
    DWORD small_cb = 4u;
    CHECK(pRegQueryValueExU(h_open, L"BetaText", NULL, &q_ty, small_buf, &small_cb) == (LONG)G_ERROR_MORE_DATA);
    CHECK(small_cb == text_bytes);

    BYTE val_raw[128];
    memset(val_raw, 0x88, sizeof(val_raw));
    DWORD got_cb = text_bytes;
    CHECK(pRegQueryValueExU(h_open, L"BetaText", NULL, &q_ty, val_raw + 1, &got_cb) == (LONG)G_ERROR_SUCCESS);
    CHECK(got_cb == text_bytes && memcmp(val_raw + 1, kText, text_bytes) == 0);
    CHECK(val_raw[0] == 0x88u && val_raw[1u + text_bytes] == 0x88u);

    /* Query 0-byte value. */
    DWORD empty_ty = 0u, empty_cb = 8u;
    BYTE empty_buf[8];
    CHECK(pRegQueryValueExU(h_open, L"DeltaEmpty", NULL, &empty_ty, empty_buf, &empty_cb) == (LONG)G_ERROR_SUCCESS);
    CHECK(empty_ty == G_REG_BINARY && empty_cb == 0u);

    /* 4. RegQueryInfoKeyU with unaligned outputs + short-class ERROR_MORE_DATA. */
    BYTE cls_out_raw[64];
    memset(cls_out_raw, 0xAA, sizeof(cls_out_raw));
    DWORD cch_cls = 30u;
    DWORD n_sub = 99u, n_vals = 0u, max_vn = 0u, max_vl = 0u;
    BYTE ft_raw[sizeof(FILETIME) + 2];
    memset(ft_raw, 0xBB, sizeof(ft_raw));
    CHECK(pRegQueryInfoKeyU(
        h_open,
        (LPWSTR)(void *)(cls_out_raw + 1),
        &cch_cls,
        NULL,
        &n_sub,
        NULL,
        NULL,
        &n_vals,
        &max_vn,
        &max_vl,
        NULL,
        (FILETIME *)(void *)(ft_raw + 1)
    ) == (LONG)G_ERROR_SUCCESS);
    CHECK(cch_cls == (DWORD)wcslen(kClass));
    CHECK(memcmp(cls_out_raw + 1, kClass, (wcslen(kClass) + 1u) * sizeof(WCHAR)) == 0);
    CHECK(n_sub == 0u && n_vals == 4u && max_vn == 10u && max_vl == text_bytes);
    CHECK(ft_raw[0] == 0xBBu && ft_raw[sizeof(FILETIME) + 1] == 0xBBu);

    WCHAR short_cls[2];
    DWORD short_cls_cch = 2u;
    CHECK(pRegQueryInfoKeyU(
        h_open, short_cls, &short_cls_cch, NULL,
        NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL
    ) == (LONG)G_ERROR_MORE_DATA);
    CHECK(short_cls_cch == (DWORD)wcslen(kClass));

    DWORD bad_res = 0u;
    CHECK(pRegQueryInfoKeyU(
        h_open, NULL, NULL, &bad_res,
        NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL
    ) == (LONG)G_ERROR_INVALID_PARAMETER);

    /* 5. RegEnumValueU across all 4 values + ERROR_MORE_DATA + ERROR_NO_MORE_ITEMS. */
    DWORD seen_mask = 0u;
    DWORD idx = 0u;
    for (;;) {
        BYTE vn_raw[66];
        BYTE vd_raw[66];
        memset(vn_raw, 0xCC, sizeof(vn_raw));
        memset(vd_raw, 0xDD, sizeof(vd_raw));
        DWORD vn_cch = 32u;
        DWORD v_ty = 0u;
        DWORD vd_cb = 64u;
        LONG rc = pRegEnumValueU(
            h_open, idx,
            (LPWSTR)(void *)(vn_raw + 1), &vn_cch, NULL, &v_ty, vd_raw + 1, &vd_cb
        );
        if (rc == (LONG)G_ERROR_NO_MORE_ITEMS) {
            break;
        }
        CHECK(rc == (LONG)G_ERROR_SUCCESS);
        WCHAR nm[32];
        memset(nm, 0, sizeof(nm));
        memcpy(nm, vn_raw + 1, (vn_cch + 1u) * sizeof(WCHAR));
        if (wcscmp(nm, L"AlphaDword") == 0) {
            DWORD got_dw = 0u;
            memcpy(&got_dw, vd_raw + 1, 4u);
            CHECK(v_ty == G_REG_DWORD && vd_cb == 4u && got_dw == dw_val);
            seen_mask |= 1u;
        } else if (wcscmp(nm, L"BetaText") == 0) {
            CHECK(v_ty == G_REG_SZ && vd_cb == text_bytes);
            seen_mask |= 2u;
        } else if (wcscmp(nm, L"GammaBin") == 0) {
            CHECK(v_ty == G_REG_BINARY && vd_cb == 5u && memcmp(vd_raw + 1, kBin, 5u) == 0);
            seen_mask |= 4u;
        } else if (wcscmp(nm, L"DeltaEmpty") == 0) {
            CHECK(v_ty == G_REG_BINARY && vd_cb == 0u);
            seen_mask |= 8u;
        }
        idx++;
    }
    CHECK(idx == 4u && seen_mask == 0x0Fu);

    WCHAR tiny_vn[2];
    DWORD tiny_vn_cch = 2u;
    CHECK(pRegEnumValueU(h_open, 0u, tiny_vn, &tiny_vn_cch, NULL, NULL, NULL, NULL) == (LONG)G_ERROR_MORE_DATA);
    WCHAR ok_vn[32];
    DWORD ok_vn_cch = 32u;
    BYTE tiny_vd[1];
    DWORD tiny_vd_cb = 1u;
    CHECK(pRegEnumValueU(h_open, 0u, ok_vn, &ok_vn_cch, NULL, NULL, tiny_vd, &tiny_vd_cb) == (LONG)G_ERROR_MORE_DATA);
    CHECK(tiny_vd_cb >= 4u);

    /* 6. RegDeleteValueU + repeat returns ERROR_FILE_NOT_FOUND. */
    CHECK(pRegDeleteValueU(h_leaf, L"GammaBin") == (LONG)G_ERROR_SUCCESS);
    CHECK(pRegDeleteValueU(h_leaf, L"GammaBin") == (LONG)G_ERROR_FILE_NOT_FOUND);
    CHECK(pRegQueryValueExU(h_open, L"GammaBin", NULL, NULL, NULL, NULL) == (LONG)G_ERROR_FILE_NOT_FOUND);

    CHECK(pRegCloseKey(h_open) == (LONG)G_ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_leaf) == (LONG)G_ERROR_SUCCESS);

    /* 7. RegCreateHKCUKeyExU & RegOpenHKCUKeyExU bypass RegOverridePredefKey(HKCU, ...). */
    static const WCHAR kOverrideRoot[] = L"Software\\PortFactoryGuest\\Capi102Guest\\OverrideRoot";
    static const WCHAR kRealLeaf[] = L"Software\\PortFactoryGuest\\Capi102Guest\\RealHkcuLeaf";
    static const WCHAR kOvrLeaf[] = L"Software\\PortFactoryGuest\\Capi102Guest\\OverrideLeaf";
    HKEY h_ov = NULL;
    CHECK(pRegCreateKeyExW(
        G_HKEY_CURRENT_USER, kOverrideRoot, 0u, NULL, G_REG_OPTION_VOLATILE,
        G_KEY_ALL_ACCESS, NULL, &h_ov, NULL
    ) == (LONG)G_ERROR_SUCCESS);

    CHECK(pRegOverridePredefKey(G_HKEY_CURRENT_USER, h_ov) == (LONG)G_ERROR_SUCCESS);

    HKEY h_real = NULL;
    LONG rc_real_create = pRegCreateHKCUKeyExU(
        G_HKEY_CURRENT_USER_ZEXT, kRealLeaf, 0u, NULL, G_REG_OPTION_VOLATILE,
        G_KEY_ALL_ACCESS, NULL, &h_real, NULL
    );
    HKEY h_ovr = NULL;
    LONG rc_ovr_create = pRegCreateKeyExU(
        G_HKEY_CURRENT_USER, kOvrLeaf, 0u, NULL, G_REG_OPTION_VOLATILE,
        G_KEY_ALL_ACCESS, NULL, &h_ovr, NULL
    );
    if (rc_real_create == (LONG)G_ERROR_SUCCESS && h_real) {
        DWORD v = 0x11112222u;
        (void)pRegSetValueExW(h_real, L"Origin", 0u, G_REG_DWORD, (const BYTE *)&v, 4u);
        (void)pRegCloseKey(h_real);
    }
    if (rc_ovr_create == (LONG)G_ERROR_SUCCESS && h_ovr) {
        DWORD v = 0x33334444u;
        (void)pRegSetValueExW(h_ovr, L"Origin", 0u, G_REG_DWORD, (const BYTE *)&v, 4u);
        (void)pRegCloseKey(h_ovr);
    }

    HKEY h_chk = NULL;
    LONG rc_open_hkcu_real = pRegOpenHKCUKeyExU(G_HKEY_CURRENT_USER, kRealLeaf, 0u, G_KEY_READ, &h_chk);
    DWORD got_real = 0u, got_real_cb = 4u;
    if (rc_open_hkcu_real == (LONG)G_ERROR_SUCCESS && h_chk) {
        (void)pRegQueryValueExW(h_chk, L"Origin", NULL, NULL, (BYTE *)&got_real, &got_real_cb);
        (void)pRegCloseKey(h_chk);
    }

    HKEY h_chk2 = NULL;
    LONG rc_open_reg_ovr = pRegOpenKeyExU(G_HKEY_CURRENT_USER, kOvrLeaf, 0u, G_KEY_READ, &h_chk2);
    DWORD got_ovr = 0u, got_ovr_cb = 4u;
    if (rc_open_reg_ovr == (LONG)G_ERROR_SUCCESS && h_chk2) {
        (void)pRegQueryValueExW(h_chk2, L"Origin", NULL, NULL, (BYTE *)&got_ovr, &got_ovr_cb);
        (void)pRegCloseKey(h_chk2);
    }

    HKEY h_miss = NULL;
    LONG rc_open_hkcu_ovr = pRegOpenHKCUKeyExU(G_HKEY_CURRENT_USER, kOvrLeaf, 0u, G_KEY_READ, &h_miss);
    LONG rc_open_reg_real = pRegOpenKeyExU(G_HKEY_CURRENT_USER, kRealLeaf, 0u, G_KEY_READ, &h_miss);

    /* Always clear HKCU override before asserting. */
    CHECK(pRegOverridePredefKey(G_HKEY_CURRENT_USER, NULL) == (LONG)G_ERROR_SUCCESS);
    CHECK(rc_real_create == (LONG)G_ERROR_SUCCESS);
    CHECK(rc_ovr_create == (LONG)G_ERROR_SUCCESS);
    CHECK(rc_open_hkcu_real == (LONG)G_ERROR_SUCCESS && got_real == 0x11112222u);
    CHECK(rc_open_reg_ovr == (LONG)G_ERROR_SUCCESS && got_ovr == 0x33334444u);
    CHECK(rc_open_hkcu_ovr == (LONG)G_ERROR_FILE_NOT_FOUND);
    CHECK(rc_open_reg_real == (LONG)G_ERROR_FILE_NOT_FOUND);

    /* Non-HKCU handle passthrough on RegCreateHKCUKeyExU & RegOpenHKCUKeyExU. */
    HKEY h_child = NULL;
    CHECK(pRegCreateHKCUKeyExU(
        h_ov, L"DirectChild", 0u, NULL, G_REG_OPTION_VOLATILE,
        G_KEY_ALL_ACCESS, NULL, &h_child, NULL
    ) == (LONG)G_ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_child) == (LONG)G_ERROR_SUCCESS);
    HKEY h_child_open = NULL;
    CHECK(pRegOpenHKCUKeyExU(h_ov, L"DirectChild", 0u, G_KEY_READ, &h_child_open) == (LONG)G_ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_child_open) == (LONG)G_ERROR_SUCCESS);

    /* 8. Guard-page checks (0x4000 stride) across all 9 Reg*U exports. */
    memset(boundary - 4, 'R', 4u);
    HKEY h_g = NULL;
    CHECK(pRegCreateKeyExU(
        G_HKEY_CURRENT_USER, (LPCWSTR)(const void *)(boundary - 4), 0u, NULL,
        G_REG_OPTION_VOLATILE, G_KEY_ALL_ACCESS, NULL, &h_g, NULL
    ) == (LONG)G_ERROR_NOACCESS);
    CHECK(pRegCreateHKCUKeyExU(
        G_HKEY_CURRENT_USER, kLeaf, 0u, NULL, G_REG_OPTION_VOLATILE,
        G_KEY_ALL_ACCESS, NULL, (HKEY *)(void *)(boundary - 4), NULL
    ) == (LONG)G_ERROR_NOACCESS);
    CHECK(pRegOpenKeyExU(
        G_HKEY_CURRENT_USER, (LPCWSTR)(const void *)(boundary - 4), 0u, G_KEY_READ, &h_g
    ) == (LONG)G_ERROR_NOACCESS);
    CHECK(pRegOpenHKCUKeyExU(
        G_HKEY_CURRENT_USER, kLeaf, 0u, G_KEY_READ, (HKEY *)(void *)(boundary - 4)
    ) == (LONG)G_ERROR_NOACCESS);
    CHECK(pRegSetValueExU(h_ov, L"BadData", 0u, G_REG_BINARY, boundary - 2, 16u) == (LONG)G_ERROR_NOACCESS);
    CHECK(pRegDeleteValueU(h_ov, (LPCWSTR)(const void *)(boundary - 4)) == (LONG)G_ERROR_NOACCESS);

    DWORD g_cb = 16u;
    CHECK(pRegQueryValueExU(
        h_ov, (LPCWSTR)(const void *)(boundary - 4), NULL, NULL, NULL, &g_cb
    ) == (LONG)G_ERROR_NOACCESS);
    CHECK(pRegSetValueExU(h_ov, L"GuardVal", 0u, G_REG_BINARY, kBin, 5u) == (LONG)G_ERROR_SUCCESS);
    DWORD g_cch = 32u;
    CHECK(pRegEnumValueU(
        h_ov, 0u, (LPWSTR)(void *)(boundary - 4), &g_cch, NULL, NULL, NULL, NULL
    ) == (LONG)G_ERROR_NOACCESS);
    CHECK(pRegQueryInfoKeyU(
        h_ov, NULL, NULL, NULL, (DWORD *)(void *)(boundary - 2),
        NULL, NULL, NULL, NULL, NULL, NULL, NULL
    ) == (LONG)G_ERROR_NOACCESS);

    CHECK(pRegCloseKey(h_ov) == (LONG)G_ERROR_SUCCESS);
    CHECK(pRegDeleteTreeW(G_HKEY_CURRENT_USER, kRoot) == (LONG)G_ERROR_SUCCESS);
    return 0;
}

int main(void) {
    HMODULE c32 = LoadLibraryW(L"crypt32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(c32 != NULL && adv != NULL);

    /* Two-page guard allocation at 0x4000 stride: page 0 RW, page 1 NOACCESS. */
    BYTE *guard_pages = (BYTE *)VirtualAlloc(
        NULL, G_GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(guard_pages != NULL);
    DWORD old_prot = 0u;
    BYTE *boundary = guard_pages + G_GUARD_STRIDE;
    CHECK(VirtualProtect(boundary, G_GUARD_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    if (test_capi_providers_u(c32, adv, boundary) != 0) return 1;
    if (test_capi_sign_verify_u(c32, adv, boundary) != 0) return 1;
    if (test_reg_u_and_hkcu_u(c32, adv, boundary) != 0) return 1;

    CHECK(VirtualFree(guard_pages, 0u, MEM_RELEASE) == TRUE);
    CHECK(FreeLibrary(adv) == TRUE);
    CHECK(FreeLibrary(c32) == TRUE);
    puts("PASS zero_capi102");
    return 0;
}
