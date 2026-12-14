// Dynamic Win64 guest test for retail-verified guest-local identity provider
// registry exports in sechost.dll (crates/win32-rt/src/misc/sechost/id71.rs):
//   EnumerateIdentityProviders         (retail ord #1100, RVA 0x1f310)
//   GetDefaultIdentityProvider         (retail ord #1109, RVA 0x2cc10)
//   GetIdentityProviderInfoByGUID      (retail ord #1113, RVA 0x1f1e0)
//   GetIdentityProviderInfoByName      (retail ord #1114, RVA 0x25de0)
//   ReleaseIdentityProviderEnumContext (retail ord #1223, RVA 0x24200)
//
// Exercises missing/empty registry root contracts, malformed subkey skipping,
// dwFlags bitmask filtering, mid-enumeration registry mutation snapshot
// isolation, context release lifetime, retail DefaultProvider fallback rules,
// IDENTITY_PROVIDER_INFO layout + self-contained pwszName lifetime, unaligned
// guest pointers, and PAGE_NOACCESS / PAGE_READONLY guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define Z_ERROR_SUCCESS             0u
#define Z_ERROR_NOT_SUPPORTED       50u
#define Z_ERROR_INVALID_PARAMETER   87u
#define Z_ERROR_INSUFFICIENT_BUFFER 122u
#define Z_ERROR_NO_MORE_ITEMS       259u
#define Z_ERROR_NOACCESS            998u
#define Z_ERROR_NOT_FOUND           1168u
#define Z_ERROR_NO_MATCH            1169u

typedef DWORD (WINAPI *fn_EnumerateIdentityProviders)(PVOID *, DWORD, GUID *);
typedef DWORD (WINAPI *fn_GetDefaultIdentityProvider)(GUID *);
typedef DWORD (WINAPI *fn_GetIdentityProviderInfoByGUID)(const GUID *, PVOID, DWORD *);
typedef DWORD (WINAPI *fn_GetIdentityProviderInfoByName)(LPCWSTR, PVOID, DWORD *);
typedef VOID  (WINAPI *fn_ReleaseIdentityProviderEnumContext)(PVOID);

typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM,
    const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);

static const WCHAR kProvidersPath[] = L"Software\\Microsoft\\IdentityStore\\Providers";

static const WCHAR kGuid1Str[] = L"{11111111-2222-3333-4444-555555555555}";
static const WCHAR kGuid2Str[] = L"{22222222-3333-4444-5555-666666666666}";
static const WCHAR kGuid3Str[] = L"{33333333-4444-5555-6666-777777777777}";
static const WCHAR kGuidMissingStr[] = L"{99999999-aaaa-bbbb-cccc-dddddddddddd}";

static const GUID kGuid1 = {
    0x11111111u, 0x2222u, 0x3333u,
    { 0x44u, 0x44u, 0x55u, 0x55u, 0x55u, 0x55u, 0x55u, 0x55u }
};
static const GUID kGuid2 = {
    0x22222222u, 0x3333u, 0x4444u,
    { 0x55u, 0x55u, 0x66u, 0x66u, 0x66u, 0x66u, 0x66u, 0x66u }
};
static const GUID kGuid3 = {
    0x33333333u, 0x4444u, 0x5555u,
    { 0x66u, 0x66u, 0x77u, 0x77u, 0x77u, 0x77u, 0x77u, 0x77u }
};
static const GUID kGuidMissing = {
    0x99999999u, 0xaaaau, 0xbbbbu,
    { 0xccu, 0xccu, 0xddu, 0xddu, 0xddu, 0xddu, 0xddu, 0xddu }
};

static int guid_bytes_eq(const BYTE *raw, const GUID *expected) {
    return memcmp(raw, expected, sizeof(GUID)) == 0;
}

static DWORD read_u32_unaligned(const BYTE *p) {
    DWORD v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uintptr_t read_ptr_unaligned(const BYTE *p) {
    uintptr_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static int wide_bytes_eq(const BYTE *raw, const WCHAR *expected) {
    size_t n = wcslen(expected);
    for (size_t i = 0; i <= n; ++i) {
        uint16_t u = 0;
        memcpy(&u, raw + i * 2u, 2u);
        if (u != (uint16_t)expected[i]) {
            return 0;
        }
    }
    return 1;
}

static int set_reg_sz(
    fn_RegSetValueExW reg_set,
    HKEY key,
    LPCWSTR name,
    LPCWSTR val
) {
    DWORD cb = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    return reg_set(key, name, 0u, REG_SZ, (const BYTE *)val, cb) == (LSTATUS)Z_ERROR_SUCCESS;
}

static int set_reg_dword(
    fn_RegSetValueExW reg_set,
    HKEY key,
    LPCWSTR name,
    DWORD val
) {
    return reg_set(key, name, 0u, REG_DWORD, (const BYTE *)&val, sizeof(val)) == (LSTATUS)Z_ERROR_SUCCESS;
}

static int add_provider(
    fn_RegCreateKeyExW reg_create,
    fn_RegSetValueExW reg_set,
    fn_RegCloseKey reg_close,
    HKEY root,
    LPCWSTR guid_str,
    LPCWSTR name,
    int has_connected,
    DWORD connected
) {
    HKEY sub = NULL;
    if (reg_create(root, guid_str, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &sub, NULL) != (LSTATUS)Z_ERROR_SUCCESS) {
        return 0;
    }
    int ok = set_reg_sz(reg_set, sub, L"Name", name);
    if (ok && has_connected) {
        ok = set_reg_dword(reg_set, sub, L"Connected", connected);
    }
    if (reg_close(sub) != (LSTATUS)Z_ERROR_SUCCESS) {
        return 0;
    }
    return ok;
}

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE sec = LoadLibraryW(L"sechost.dll");
    CHECK(adv != NULL && sec != NULL);
    CHECK(is_port_builtin(adv) && is_port_builtin(sec));

    GET(sec, fn_EnumerateIdentityProviders, EnumerateIdentityProviders);
    GET(sec, fn_GetDefaultIdentityProvider, GetDefaultIdentityProvider);
    GET(sec, fn_GetIdentityProviderInfoByGUID, GetIdentityProviderInfoByGUID);
    GET(sec, fn_GetIdentityProviderInfoByName, GetIdentityProviderInfoByName);
    GET(sec, fn_ReleaseIdentityProviderEnumContext, ReleaseIdentityProviderEnumContext);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    BYTE *noaccess_page = (BYTE *)VirtualAlloc(NULL, 0x4000u, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, 0x4000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noaccess_page != NULL && ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x4000u, PAGE_READONLY, &old_prot));


    // 1. Missing root key: ERROR_NOT_SUPPORTED (50) for queries, ERROR_NO_MORE_ITEMS (259) for enum.
    GUID out_guid;
    memset(&out_guid, 0, sizeof(out_guid));
    DWORD cb = 0u;
    PVOID ctx = NULL;
    SetLastError(0x1357u);
    CHECK(pGetDefaultIdentityProvider(&out_guid) == Z_ERROR_NOT_SUPPORTED);
    CHECK(GetLastError() == 0x1357u);
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid1, NULL, &cb) == Z_ERROR_NOT_SUPPORTED);
    CHECK(pGetIdentityProviderInfoByName(L"MSA", NULL, &cb) == Z_ERROR_NOT_SUPPORTED);
    CHECK(pEnumerateIdentityProviders(&ctx, 0u, &out_guid) == Z_ERROR_NO_MORE_ITEMS);
    CHECK(ctx == NULL);
    CHECK(GetLastError() == 0x1357u);

    // 2. Empty root + malformed subkeys (non-GUID, missing Name, wrong Connected type,
    //    unterminated Name REG_SZ) are skipped without error.
    HKEY root = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE, kProvidersPath, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &root, NULL
    ) == (LSTATUS)Z_ERROR_SUCCESS);

    HKEY h_bad = NULL;
    CHECK(pRegCreateKeyExW(root, L"NotAGuidSubkey", 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &h_bad, NULL) == (LSTATUS)Z_ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_bad) == (LSTATUS)Z_ERROR_SUCCESS);

    CHECK(pRegCreateKeyExW(root, kGuid1Str, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &h_bad, NULL) == (LSTATUS)Z_ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_bad) == (LSTATUS)Z_ERROR_SUCCESS);

    CHECK(pRegCreateKeyExW(root, kGuid2Str, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &h_bad, NULL) == (LSTATUS)Z_ERROR_SUCCESS);
    CHECK(set_reg_sz(pRegSetValueExW, h_bad, L"Name", L"WrongConn"));
    CHECK(set_reg_sz(pRegSetValueExW, h_bad, L"Connected", L"NotADword"));
    CHECK(pRegCloseKey(h_bad) == (LSTATUS)Z_ERROR_SUCCESS);

    CHECK(pRegCreateKeyExW(root, kGuid3Str, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &h_bad, NULL) == (LSTATUS)Z_ERROR_SUCCESS);
    WCHAR unterminated[3] = { L'B', L'a', L'd' };
    CHECK(pRegSetValueExW(h_bad, L"Name", 0u, REG_SZ, (const BYTE *)unterminated, sizeof(unterminated)) == (LSTATUS)Z_ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_bad) == (LSTATUS)Z_ERROR_SUCCESS);

    CHECK(pGetDefaultIdentityProvider(&out_guid) == Z_ERROR_NOT_FOUND);
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid1, NULL, &cb) == Z_ERROR_NO_MATCH);
    CHECK(pGetIdentityProviderInfoByName(L"WrongConn", NULL, &cb) == Z_ERROR_NO_MATCH);
    CHECK(pEnumerateIdentityProviders(&ctx, 0u, &out_guid) == Z_ERROR_NO_MORE_ITEMS);
    CHECK(ctx == NULL);

    // 3. Populate 3 valid providers (P1 unconnected/absent, P2 connected, P3 connected).
    CHECK(pRegDeleteTreeW(root, kGuid1Str) == (LSTATUS)Z_ERROR_SUCCESS);
    CHECK(pRegDeleteTreeW(root, kGuid2Str) == (LSTATUS)Z_ERROR_SUCCESS);
    CHECK(pRegDeleteTreeW(root, kGuid3Str) == (LSTATUS)Z_ERROR_SUCCESS);
    CHECK(add_provider(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, root, kGuid1Str, L"MSA", 0, 0u));
    CHECK(add_provider(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, root, kGuid2Str, L"WorkAccount", 1, 1u));
    CHECK(add_provider(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, root, kGuid3Str, L"LocalId", 1, 7u));

    // Unaligned enum context + unaligned GUID output + snapshot isolation across registry deletion.
    BYTE unaligned_ctx_raw[sizeof(PVOID) + 4u];
    BYTE unaligned_guid_raw[sizeof(GUID) + 4u];
    memset(unaligned_ctx_raw, 0, sizeof(unaligned_ctx_raw));
    memset(unaligned_guid_raw, 0, sizeof(unaligned_guid_raw));
    PVOID *unaligned_ctx = (PVOID *)(void *)(unaligned_ctx_raw + 1u);
    GUID *unaligned_guid = (GUID *)(void *)(unaligned_guid_raw + 1u);

    CHECK(pEnumerateIdentityProviders(unaligned_ctx, 0u, unaligned_guid) == Z_ERROR_SUCCESS);
    uintptr_t step1_ctx = read_ptr_unaligned(unaligned_ctx_raw + 1u);
    CHECK(step1_ctx != 0u);
    CHECK(guid_bytes_eq(unaligned_guid_raw + 1u, &kGuid1));

    // Delete P2 mid-enumeration; active enumeration snapshot must still yield P2 and P3.
    CHECK(pRegDeleteTreeW(root, kGuid2Str) == (LSTATUS)Z_ERROR_SUCCESS);

    // Mismatched dwFlags on continuation returns ERROR_INVALID_PARAMETER without corrupting ctx.
    CHECK(pEnumerateIdentityProviders(unaligned_ctx, 1u, unaligned_guid) == Z_ERROR_INVALID_PARAMETER);
    CHECK(read_ptr_unaligned(unaligned_ctx_raw + 1u) == step1_ctx);

    CHECK(pEnumerateIdentityProviders(unaligned_ctx, 0u, unaligned_guid) == Z_ERROR_SUCCESS);
    uintptr_t step2_ctx = read_ptr_unaligned(unaligned_ctx_raw + 1u);
    CHECK(step2_ctx != step1_ctx);
    CHECK(guid_bytes_eq(unaligned_guid_raw + 1u, &kGuid2));

    CHECK(pEnumerateIdentityProviders(unaligned_ctx, 0u, unaligned_guid) == Z_ERROR_SUCCESS);
    uintptr_t step3_ctx = read_ptr_unaligned(unaligned_ctx_raw + 1u);
    CHECK(guid_bytes_eq(unaligned_guid_raw + 1u, &kGuid3));

    CHECK(pEnumerateIdentityProviders(unaligned_ctx, 0u, unaligned_guid) == Z_ERROR_NO_MORE_ITEMS);
    CHECK(read_ptr_unaligned(unaligned_ctx_raw + 1u) == step3_ctx);
    CHECK(pEnumerateIdentityProviders(unaligned_ctx, 0u, unaligned_guid) == Z_ERROR_NO_MORE_ITEMS);

    pReleaseIdentityProviderEnumContext((PVOID)step3_ctx);
    // Double release, NULL, low-bit-only, and unknown token are safe no-ops.
    pReleaseIdentityProviderEnumContext((PVOID)step3_ctx);
    pReleaseIdentityProviderEnumContext(NULL);
    pReleaseIdentityProviderEnumContext((PVOID)(uintptr_t)0x3u);
    pReleaseIdentityProviderEnumContext((PVOID)(uintptr_t)0x12345678u);
    CHECK(pEnumerateIdentityProviders(unaligned_ctx, 0u, unaligned_guid) == Z_ERROR_INVALID_PARAMETER);

    // Restore P2 and verify dwFlags filtering (1, 2, 3, and invalid 4).
    CHECK(add_provider(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, root, kGuid2Str, L"WorkAccount", 1, 1u));
    DWORD conn_filters[2] = { 1u, 3u };
    for (int f = 0; f < 2; ++f) {
        PVOID fctx = NULL;
        GUID g;
        CHECK(pEnumerateIdentityProviders(&fctx, conn_filters[f], &g) == Z_ERROR_SUCCESS);
        CHECK(memcmp(&g, &kGuid2, sizeof(GUID)) == 0);
        CHECK(pEnumerateIdentityProviders(&fctx, conn_filters[f], &g) == Z_ERROR_SUCCESS);
        CHECK(memcmp(&g, &kGuid3, sizeof(GUID)) == 0);
        CHECK(pEnumerateIdentityProviders(&fctx, conn_filters[f], &g) == Z_ERROR_NO_MORE_ITEMS);
        pReleaseIdentityProviderEnumContext(fctx);
    }
    ctx = NULL;
    CHECK(pEnumerateIdentityProviders(&ctx, 2u, &out_guid) == Z_ERROR_SUCCESS);
    CHECK(memcmp(&out_guid, &kGuid1, sizeof(GUID)) == 0);
    CHECK(pEnumerateIdentityProviders(&ctx, 2u, &out_guid) == Z_ERROR_SUCCESS);
    CHECK(memcmp(&out_guid, &kGuid2, sizeof(GUID)) == 0);
    CHECK(pEnumerateIdentityProviders(&ctx, 2u, &out_guid) == Z_ERROR_SUCCESS);
    CHECK(memcmp(&out_guid, &kGuid3, sizeof(GUID)) == 0);
    CHECK(pEnumerateIdentityProviders(&ctx, 2u, &out_guid) == Z_ERROR_NO_MORE_ITEMS);
    pReleaseIdentityProviderEnumContext(ctx);
    ctx = NULL;
    CHECK(pEnumerateIdentityProviders(&ctx, 4u, &out_guid) == Z_ERROR_INVALID_PARAMETER);

    // 4. DefaultProvider selection matrix (unaligned GUID output).
    // Absent DefaultProvider -> first provider (P1).
    CHECK(pGetDefaultIdentityProvider(unaligned_guid) == Z_ERROR_SUCCESS);
    CHECK(guid_bytes_eq(unaligned_guid_raw + 1u, &kGuid1));

    // Malformed DefaultProvider -> first provider (P1).
    CHECK(set_reg_sz(pRegSetValueExW, root, L"DefaultProvider", L"not-a-guid"));
    CHECK(pGetDefaultIdentityProvider(unaligned_guid) == Z_ERROR_SUCCESS);
    CHECK(guid_bytes_eq(unaligned_guid_raw + 1u, &kGuid1));

    // DefaultProvider points to unconnected P1 -> last connected (P3).
    CHECK(set_reg_sz(pRegSetValueExW, root, L"DefaultProvider", kGuid1Str));
    CHECK(pGetDefaultIdentityProvider(unaligned_guid) == Z_ERROR_SUCCESS);
    CHECK(guid_bytes_eq(unaligned_guid_raw + 1u, &kGuid3));

    // DefaultProvider points to connected P2 -> exact match (P2).
    CHECK(set_reg_sz(pRegSetValueExW, root, L"DefaultProvider", kGuid2Str));
    CHECK(pGetDefaultIdentityProvider(unaligned_guid) == Z_ERROR_SUCCESS);
    CHECK(guid_bytes_eq(unaligned_guid_raw + 1u, &kGuid2));

    // All disconnected + valid unmatched DefaultProvider -> first provider (P1).
    CHECK(add_provider(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, root, kGuid2Str, L"WorkAccount", 1, 0u));
    CHECK(add_provider(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, root, kGuid3Str, L"LocalId", 1, 0u));
    CHECK(set_reg_sz(pRegSetValueExW, root, L"DefaultProvider", kGuidMissingStr));
    CHECK(pGetDefaultIdentityProvider(unaligned_guid) == Z_ERROR_SUCCESS);
    CHECK(guid_bytes_eq(unaligned_guid_raw + 1u, &kGuid1));
    CHECK(pRegDeleteValueW(root, L"DefaultProvider") == (LSTATUS)Z_ERROR_SUCCESS);
    // Restore P2 as connected for info layout checks.
    CHECK(add_provider(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, root, kGuid2Str, L"WorkAccount", 1, 1u));

    // 5. GetIdentityProviderInfoByGUID & GetIdentityProviderInfoByName layout, sizing,
    //    unaligned buffers, case-insensitivity, and self-contained lifetime.
    // "WorkAccount" (11 chars): 0x28 + 12*2 = 0x40 (64 bytes).
    cb = 0u;
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid2, NULL, &cb) == Z_ERROR_INSUFFICIENT_BUFFER);
    CHECK(cb == 0x40u);

    // Undersized non-NULL buffer does not clobber destination bytes.
    BYTE small_buf[0x40];
    memset(small_buf, 0xA5, sizeof(small_buf));
    DWORD small_cb = 0x3Fu;
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid2, small_buf, &small_cb) == Z_ERROR_INSUFFICIENT_BUFFER);
    CHECK(small_cb == 0x40u);
    CHECK(small_buf[0] == 0xA5u && small_buf[0x3F] == 0xA5u);

    // Oversized unaligned (+1) buffer lookup via case-insensitive name.
    BYTE info_raw[0x80];
    memset(info_raw, 0xCC, sizeof(info_raw));
    BYTE *info_unaligned = info_raw + 1u;
    DWORD cap = 0x60u;
    CHECK(pGetIdentityProviderInfoByName(L"wOrKaCcOuNt", info_unaligned, &cap) == Z_ERROR_SUCCESS);
    CHECK(cap == 0x60u); // retail leaves *pcbBuffer unchanged on success
    CHECK(read_u32_unaligned(info_unaligned + 0x00u) == 0x28u);
    CHECK(read_u32_unaligned(info_unaligned + 0x04u) == 0u);
    uintptr_t name_ptr = read_ptr_unaligned(info_unaligned + 0x08u);
    CHECK(name_ptr == (uintptr_t)(info_unaligned + 0x28u));
    CHECK(guid_bytes_eq(info_unaligned + 0x10u, &kGuid2));
    CHECK(read_u32_unaligned(info_unaligned + 0x20u) == 3u);
    CHECK(read_u32_unaligned(info_unaligned + 0x24u) == 0u);
    CHECK(wide_bytes_eq((const BYTE *)name_ptr, L"WorkAccount"));

    // "MSA" (3 chars): 0x28 + 4*2 = 0x30 (48 bytes), dwFlags == 2.
    DWORD cb1 = 0u;
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid1, NULL, &cb1) == Z_ERROR_INSUFFICIENT_BUFFER);
    CHECK(cb1 == 0x30u);
    BYTE msa_buf[0x30];
    memset(msa_buf, 0xEE, sizeof(msa_buf));
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid1, msa_buf, &cb1) == Z_ERROR_SUCCESS);
    CHECK(read_u32_unaligned(msa_buf + 0x00u) == 0x28u);
    CHECK(read_ptr_unaligned(msa_buf + 0x08u) == (uintptr_t)(msa_buf + 0x28u));
    CHECK(guid_bytes_eq(msa_buf + 0x10u, &kGuid1));
    CHECK(read_u32_unaligned(msa_buf + 0x20u) == 2u);
    CHECK(wide_bytes_eq(msa_buf + 0x28u, L"MSA"));

    // 127-char name passes validation (ERROR_NO_MATCH); 128-char name fails (ERROR_INVALID_PARAMETER).
    WCHAR name127[128];
    WCHAR name128[129];
    for (int i = 0; i < 127; ++i) {
        name127[i] = L'x';
        name128[i] = L'x';
    }
    name127[127] = L'\0';
    name128[127] = L'x';
    name128[128] = L'\0';
    DWORD zero_cb = 0u;
    CHECK(pGetIdentityProviderInfoByName(name127, NULL, &zero_cb) == Z_ERROR_NO_MATCH);
    CHECK(pGetIdentityProviderInfoByName(name128, NULL, &zero_cb) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pGetIdentityProviderInfoByGUID(&kGuidMissing, NULL, &zero_cb) == Z_ERROR_NO_MATCH);

    // NULL and guard-page validation.
    DWORD nonzero_cb = 16u;
    CHECK(pEnumerateIdentityProviders(NULL, 0u, &out_guid) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pEnumerateIdentityProviders(&ctx, 0u, NULL) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pEnumerateIdentityProviders((PVOID *)(void *)noaccess_page, 0u, &out_guid) == Z_ERROR_NOACCESS);
    CHECK(pEnumerateIdentityProviders(&ctx, 0u, (GUID *)(void *)ro_page) == Z_ERROR_NOACCESS);
    CHECK(pGetDefaultIdentityProvider(NULL) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pGetDefaultIdentityProvider((GUID *)(void *)ro_page) == Z_ERROR_NOACCESS);
    CHECK(pGetDefaultIdentityProvider((GUID *)(void *)noaccess_page) == Z_ERROR_NOACCESS);
    CHECK(pGetIdentityProviderInfoByGUID(NULL, NULL, &zero_cb) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid2, NULL, NULL) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid2, NULL, &nonzero_cb) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pGetIdentityProviderInfoByGUID((const GUID *)(void *)noaccess_page, NULL, &zero_cb) == Z_ERROR_NOACCESS);
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid2, NULL, (DWORD *)(void *)ro_page) == Z_ERROR_NOACCESS);
    DWORD ro_cap = 0x40u;
    CHECK(pGetIdentityProviderInfoByGUID(&kGuid2, ro_page, &ro_cap) == Z_ERROR_NOACCESS);
    CHECK(pGetIdentityProviderInfoByName(NULL, NULL, &zero_cb) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pGetIdentityProviderInfoByName(L"WorkAccount", NULL, NULL) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pGetIdentityProviderInfoByName(L"WorkAccount", NULL, &nonzero_cb) == Z_ERROR_INVALID_PARAMETER);
    CHECK(pGetIdentityProviderInfoByName((LPCWSTR)(void *)noaccess_page, NULL, &zero_cb) == Z_ERROR_NOACCESS);
    CHECK(pGetIdentityProviderInfoByName(L"WorkAccount", ro_page, &ro_cap) == Z_ERROR_NOACCESS);

    // Delete the registry tree and verify previously copied caller buffer pwszName stays valid.
    CHECK(pRegCloseKey(root) == (LSTATUS)Z_ERROR_SUCCESS);
    CHECK(pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kProvidersPath) == (LSTATUS)Z_ERROR_SUCCESS);
    CHECK(wide_bytes_eq((const BYTE *)name_ptr, L"WorkAccount"));
    CHECK(pGetDefaultIdentityProvider(&out_guid) == Z_ERROR_NOT_SUPPORTED);

    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(noaccess_page, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(sec));
    CHECK(FreeLibrary(adv));

    puts("PASS zero_id71");
    return 0;
}
