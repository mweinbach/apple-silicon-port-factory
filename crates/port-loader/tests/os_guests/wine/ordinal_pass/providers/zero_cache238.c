// Dynamic Win64 guest test for verified retail msi.dll feature-state cache
// invalidation (MSI 2.0 g_FeatureCache + MSI 3.1/4.5/5.0 VOID ABI) and
// genuine MSI feature-state consumers:
//   MsiInvalidateFeatureCache           (retail ord #191)
//   MsiQueryFeatureState{A,W}           (consumer: feature-state lookup)
//   MsiQueryFeatureStateEx{A,W}         (consumer: context/SID feature lookup)
//   MsiQueryFeatureStateFromDescriptor{A,W} (consumer: descriptor lookup)
//   MsiUseFeature{,Ex}W / MsiGetFeatureUsageW (consumer: usage tracking)
// Verifies name+ordinal #191 binding, LastError preservation, state
// transitions (ADVERTISED -> LOCAL -> SOURCE -> ABSENT), bounded ring-buffer
// wrap-around (>64 entries / >4096 bytes), RegOverridePredefKey coherence,
// unaligned inputs/outputs, and 0x4000-stride PAGE_NOACCESS guard boundaries.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define PAGE_STRIDE 0x4000u

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define GET_ORD(lib, type, name, ord) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL); \
    CHECK((void *)p##name == (void *)GetProcAddress((lib), MAKEINTRESOURCEA(ord)))

typedef int INSTALLSTATE;

_Static_assert(sizeof(INSTALLSTATE) == 4, "INSTALLSTATE size");

#ifndef ERROR_UNKNOWN_PRODUCT
#define ERROR_UNKNOWN_PRODUCT 1605u
#endif
#ifndef ERROR_UNKNOWN_FEATURE
#define ERROR_UNKNOWN_FEATURE 1606u
#endif

#define MSI_STATE_INVALIDARG  ((INSTALLSTATE)-2)
#define MSI_STATE_UNKNOWN     ((INSTALLSTATE)-1)
#define MSI_STATE_ADVERTISED  ((INSTALLSTATE)1)
#define MSI_STATE_ABSENT      ((INSTALLSTATE)2)
#define MSI_STATE_LOCAL       ((INSTALLSTATE)3)
#define MSI_STATE_SOURCE      ((INSTALLSTATE)4)

typedef VOID         (WINAPI *fn_MsiInvalidateFeatureCache)(VOID);
typedef INSTALLSTATE (WINAPI *fn_MsiQueryFeatureStateA)(LPCSTR, LPCSTR);
typedef INSTALLSTATE (WINAPI *fn_MsiQueryFeatureStateW)(LPCWSTR, LPCWSTR);
typedef UINT         (WINAPI *fn_MsiQueryFeatureStateExA)(LPCSTR, LPCSTR, DWORD, LPCSTR, INSTALLSTATE *);
typedef UINT         (WINAPI *fn_MsiQueryFeatureStateExW)(LPCWSTR, LPCWSTR, DWORD, LPCWSTR, INSTALLSTATE *);
typedef INSTALLSTATE (WINAPI *fn_MsiQueryFeatureStateFromDescriptorA)(LPCSTR);
typedef INSTALLSTATE (WINAPI *fn_MsiQueryFeatureStateFromDescriptorW)(LPCWSTR);
typedef INSTALLSTATE (WINAPI *fn_MsiUseFeatureW)(LPCWSTR, LPCWSTR);
typedef INSTALLSTATE (WINAPI *fn_MsiUseFeatureExW)(LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef UINT         (WINAPI *fn_MsiGetFeatureUsageW)(LPCWSTR, LPCWSTR, DWORD *, WORD *);

typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);
typedef LSTATUS (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);

static const char kMsiB85[] =
    "!$%&'()*+,-.0123456789=?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_`abcdefghijklmnopqrstuvwxyz{}~";
_Static_assert(sizeof(kMsiB85) == 86, "MSI base-85 alphabet");

static void encode_guid_b85(const GUID *g, char out[21]) {
    uint8_t bytes[16];
    memcpy(bytes, g, 16);
    for (int chunk = 0; chunk < 4; chunk++) {
        uint32_t v = ((uint32_t)bytes[chunk * 4 + 0])
                   | ((uint32_t)bytes[chunk * 4 + 1] << 8)
                   | ((uint32_t)bytes[chunk * 4 + 2] << 16)
                   | ((uint32_t)bytes[chunk * 4 + 3] << 24);
        for (int k = 0; k < 5; k++) {
            out[chunk * 5 + k] = kMsiB85[v % 85u];
            v /= 85u;
        }
    }
    out[20] = '\0';
}

static void reverse_slice(char *buf, size_t n) {
    for (size_t i = 0; i < n / 2; i++) {
        char tmp = buf[i];
        buf[i] = buf[n - 1 - i];
        buf[n - 1 - i] = tmp;
    }
}

static void pack_guid_ascii(const char *guid, char out[33]) {
    size_t n = 0;
    for (const char *p = guid; *p != '\0' && n < 32; p++) {
        char c = *p;
        if ((c >= '0' && c <= '9') || (c >= 'A' && c <= 'F') || (c >= 'a' && c <= 'f')) {
            if (c >= 'a' && c <= 'f') c = (char)(c - 'a' + 'A');
            out[n++] = c;
        }
    }
    out[n] = '\0';
    reverse_slice(out + 0, 8);
    reverse_slice(out + 8, 4);
    reverse_slice(out + 12, 4);
    for (size_t i = 16; i + 1 < 32; i += 2) {
        char tmp = out[i];
        out[i] = out[i + 1];
        out[i + 1] = tmp;
    }
}

static void ascii_to_wide(const char *src, WCHAR *dst, size_t cap) {
    size_t i = 0;
    while (src[i] != '\0' && i + 1 < cap) {
        dst[i] = (WCHAR)(unsigned char)src[i];
        i++;
    }
    dst[i] = L'\0';
}

static int write_sz(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR subkey,
    LPCWSTR value_name,
    LPCWSTR value_data
) {
    HKEY hk = NULL;
    DWORD disp = 0;
    CHECK(pCreate(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk, &disp) == ERROR_SUCCESS);
    DWORD cb = (DWORD)((wcslen(value_data) + 1u) * sizeof(WCHAR));
    LSTATUS status = pSet(hk, value_name, 0, REG_SZ, (const BYTE *)value_data, cb);
    CHECK(pClose(hk) == ERROR_SUCCESS);
    CHECK(status == ERROR_SUCCESS);
    return 0;
}
#define reg_set_sz(...) CHECK(write_sz(__VA_ARGS__) == 0)

int main(void) {
    HMODULE msi = LoadLibraryA("msi.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(msi != NULL && adv != NULL);
    CHECK(is_port_builtin(msi) && is_port_builtin(adv));

    GET_ORD(msi, fn_MsiInvalidateFeatureCache, MsiInvalidateFeatureCache, 191);
    GET(msi, fn_MsiQueryFeatureStateA,               MsiQueryFeatureStateA);
    GET(msi, fn_MsiQueryFeatureStateW,               MsiQueryFeatureStateW);
    GET(msi, fn_MsiQueryFeatureStateExA,             MsiQueryFeatureStateExA);
    GET(msi, fn_MsiQueryFeatureStateExW,             MsiQueryFeatureStateExW);
    GET(msi, fn_MsiQueryFeatureStateFromDescriptorA, MsiQueryFeatureStateFromDescriptorA);
    GET(msi, fn_MsiQueryFeatureStateFromDescriptorW, MsiQueryFeatureStateFromDescriptorW);
    GET(msi, fn_MsiUseFeatureW,                      MsiUseFeatureW);
    GET(msi, fn_MsiUseFeatureExW,                    MsiUseFeatureExW);
    GET(msi, fn_MsiGetFeatureUsageW,                 MsiGetFeatureUsageW);

    CHECK((void *)pMsiInvalidateFeatureCache != (void *)pMsiQueryFeatureStateW);
    CHECK((void *)pMsiInvalidateFeatureCache != (void *)pMsiQueryFeatureStateExW);
    CHECK((void *)pMsiInvalidateFeatureCache != (void *)pMsiUseFeatureW);
    CHECK((void *)pMsiInvalidateFeatureCache != (void *)pMsiQueryFeatureStateFromDescriptorW);

    GET(adv, fn_RegCreateKeyExW,      RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW,       RegSetValueExW);
    GET(adv, fn_RegDeleteTreeW,       RegDeleteTreeW);
    GET(adv, fn_RegCloseKey,          RegCloseKey);
    GET(adv, fn_RegOverridePredefKey, RegOverridePredefKey);

    /* 1. Cold/empty and repeated MsiInvalidateFeatureCache preserve LastError. */
    SetLastError(0x13572468u);
    pMsiInvalidateFeatureCache();
    CHECK(GetLastError() == 0x13572468u);
    pMsiInvalidateFeatureCache();
    CHECK(GetLastError() == 0x13572468u);

    /* 2. Register a guest-local machine product + feature + component. */
    static const GUID kProdGuid = {
        0xF3A4B5C6u, 0xD7E8u, 0x4901u,
        { 0xA2, 0xB3, 0xC4, 0xD5, 0xE6, 0xF7, 0x08, 0x19 }
    };
    static const GUID kCompGuid = {
        0xC1D2E3F4u, 0xA5B6u, 0x4789u,
        { 0x89, 0xAB, 0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67 }
    };
    static const char kProdA[] = "{F3A4B5C6-D7E8-4901-A2B3-C4D5E6F70819}";
    static const WCHAR kProdW[] = L"{F3A4B5C6-D7E8-4901-A2B3-C4D5E6F70819}";
    static const char kCompA[] = "{C1D2E3F4-A5B6-4789-89AB-CDEF01234567}";

    char prod_packed_a[33], comp_packed_a[33];
    WCHAR prod_packed_w[33];
    pack_guid_ascii(kProdA, prod_packed_a);
    pack_guid_ascii(kCompA, comp_packed_a);
    ascii_to_wide(prod_packed_a, prod_packed_w, 33);

    char prod_b85[21], comp_b85[21];
    encode_guid_b85(&kProdGuid, prod_b85);
    encode_guid_b85(&kCompGuid, comp_b85);

    WCHAR comp_b85_w[21];
    ascii_to_wide(comp_b85, comp_b85_w, 21);

    char desc_a[96];
    WCHAR desc_w[96];
    snprintf(desc_a, sizeof(desc_a), "%sCore>%s", prod_b85, comp_b85);
    ascii_to_wide(desc_a, desc_w, 96);

    char tmp_a[256];
    WCHAR key_cls_feat[256], key_cls_prod[256], key_ud_prod[256], key_ud_feat[256], key_ud_comp[256];
    snprintf(tmp_a, sizeof(tmp_a), "Software\\Classes\\Installer\\Features\\%s", prod_packed_a);
    ascii_to_wide(tmp_a, key_cls_feat, 256);
    snprintf(tmp_a, sizeof(tmp_a), "Software\\Classes\\Installer\\Products\\%s", prod_packed_a);
    ascii_to_wide(tmp_a, key_cls_prod, 256);
    snprintf(tmp_a, sizeof(tmp_a), "Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\Products\\%s", prod_packed_a);
    ascii_to_wide(tmp_a, key_ud_prod, 256);
    snprintf(tmp_a, sizeof(tmp_a), "Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\Products\\%s\\Features", prod_packed_a);
    ascii_to_wide(tmp_a, key_ud_feat, 256);
    snprintf(tmp_a, sizeof(tmp_a), "Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\Components\\%s", comp_packed_a);
    ascii_to_wide(tmp_a, key_ud_comp, 256);

    /* Phase A: ADVERTISED */
    reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_LOCAL_MACHINE, key_cls_prod, L"ProductName", L"ZeroCache238");
    reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_LOCAL_MACHINE, key_cls_feat, L"Core", L"");

    CHECK(pMsiQueryFeatureStateW(kProdW, L"Core") == MSI_STATE_ADVERTISED);
    CHECK(pMsiQueryFeatureStateA(kProdA, "Core")  == MSI_STATE_ADVERTISED);
    CHECK(pMsiQueryFeatureStateFromDescriptorA(desc_a) == MSI_STATE_ADVERTISED);
    CHECK(pMsiQueryFeatureStateFromDescriptorW(desc_w) == MSI_STATE_ADVERTISED);

    /* Invalidate cache mid-session while preserving LastError. */
    SetLastError(0x23801910u);
    pMsiInvalidateFeatureCache();
    CHECK(GetLastError() == 0x23801910u);
    CHECK(pMsiQueryFeatureStateW(kProdW, L"Core") == MSI_STATE_ADVERTISED);

    /* Phase B: LOCAL (UserData Features + local component path). */
    reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_LOCAL_MACHINE, key_ud_feat, L"Core", comp_b85_w);
    reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_LOCAL_MACHINE, key_ud_comp, prod_packed_w, L"C:\\Cache238\\core.dll");

    CHECK(pMsiQueryFeatureStateW(kProdW, L"Core") == MSI_STATE_LOCAL);
    CHECK(pMsiQueryFeatureStateA(kProdA, "core")  == MSI_STATE_LOCAL);
    CHECK(pMsiQueryFeatureStateFromDescriptorW(desc_w) == MSI_STATE_LOCAL);

    /* Unaligned INSTALLSTATE* output with surrounding sentinel bytes. */
    uint8_t unaligned_buf[8];
    memset(unaligned_buf, 0xCC, sizeof(unaligned_buf));
    INSTALLSTATE *odd_out = (INSTALLSTATE *)(void *)(unaligned_buf + 1);
    CHECK(pMsiQueryFeatureStateExW(kProdW, NULL, 4u, L"Core", odd_out) == ERROR_SUCCESS);
    INSTALLSTATE ex_val = 0;
    memcpy(&ex_val, unaligned_buf + 1, sizeof(ex_val));
    CHECK(ex_val == MSI_STATE_LOCAL);
    CHECK(unaligned_buf[0] == 0xCC && unaligned_buf[5] == 0xCC);

    INSTALLSTATE ex_a = 0;
    CHECK(pMsiQueryFeatureStateExA(kProdA, NULL, 4u, "Core", &ex_a) == ERROR_SUCCESS);
    CHECK(ex_a == MSI_STATE_LOCAL);

    /* Consumer: MsiUseFeatureW / MsiUseFeatureExW / MsiGetFeatureUsageW. */
    CHECK(pMsiUseFeatureW(kProdW, L"Core") == MSI_STATE_LOCAL);
    CHECK(pMsiUseFeatureExW(kProdW, L"Core", 0u, 0u) == MSI_STATE_LOCAL);
    DWORD usage_count = 0;
    WORD usage_date = 0;
    CHECK(pMsiGetFeatureUsageW(kProdW, L"Core", &usage_count, &usage_date) == ERROR_SUCCESS);
    CHECK(usage_count >= 2u);

    /* Phase C: SOURCE (run-from-source component path). */
    reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_LOCAL_MACHINE, key_ud_comp, prod_packed_w, L"01bin\\core.dll");
    CHECK(pMsiQueryFeatureStateW(kProdW, L"Core") == MSI_STATE_SOURCE);
    pMsiInvalidateFeatureCache();
    CHECK(pMsiQueryFeatureStateW(kProdW, L"Core") == MSI_STATE_SOURCE);

    /* Phase D: ABSENT (leading \x0006 marker in Features key). */
    static const WCHAR kAbsentMarker[] = { 0x0006, 0x0000 };
    reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_LOCAL_MACHINE, key_cls_feat, L"Core", kAbsentMarker);
    CHECK(pMsiQueryFeatureStateW(kProdW, L"Core") == MSI_STATE_ABSENT);
    SetLastError(0x00C0FFEEu);
    pMsiInvalidateFeatureCache();
    CHECK(GetLastError() == 0x00C0FFEEu);
    CHECK(pMsiQueryFeatureStateW(kProdW, L"Core") == MSI_STATE_ABSENT);

    /* 3. Bounded ring-buffer wrap-around (>64 entries / >4096 bytes). */
    for (int i = 0; i < 72; i++) {
        char fname_a[40];
        WCHAR fname[40];
        snprintf(fname_a, sizeof(fname_a), "RingFeat_%02d_Cache238", i);
        ascii_to_wide(fname_a, fname, 40);
        reg_set_sz(
            pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
            HKEY_LOCAL_MACHINE, key_cls_feat, fname,
            (i & 1) ? kAbsentMarker : L""
        );
    }
    for (int i = 0; i < 72; i++) {
        char fname_a[40];
        WCHAR fname[40];
        snprintf(fname_a, sizeof(fname_a), "RingFeat_%02d_Cache238", i);
        ascii_to_wide(fname_a, fname, 40);
        INSTALLSTATE want = (i & 1) ? MSI_STATE_ABSENT : MSI_STATE_ADVERTISED;
        CHECK(pMsiQueryFeatureStateW(kProdW, fname) == want);
    }
    /* Re-query oldest (evicted) and newest (warm), then invalidate & re-query. */
    CHECK(pMsiQueryFeatureStateW(kProdW, L"RingFeat_00_Cache238") == MSI_STATE_ADVERTISED);
    CHECK(pMsiQueryFeatureStateW(kProdW, L"RingFeat_71_Cache238") == MSI_STATE_ABSENT);
    pMsiInvalidateFeatureCache();
    CHECK(pMsiQueryFeatureStateW(kProdW, L"RingFeat_00_Cache238") == MSI_STATE_ADVERTISED);
    CHECK(pMsiQueryFeatureStateW(kProdW, L"RingFeat_71_Cache238") == MSI_STATE_ABSENT);

    /* 4. Unaligned inputs/outputs flush against a 0x4000-stride PAGE_NOACCESS guard page. */
    uint8_t *region = (uint8_t *)VirtualAlloc(
        NULL, 2u * PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(region != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    size_t prod_bytes = (wcslen(kProdW) + 1u) * sizeof(WCHAR);
    size_t feat_bytes = (wcslen(L"Core") + 1u) * sizeof(WCHAR);
    size_t desc_bytes = (wcslen(desc_w) + 1u) * sizeof(WCHAR);

    /* Odd-offset UTF-16 strings right before the guard page (valid bytes, unaligned). */
    uint8_t *tail_prod = region + PAGE_STRIDE - prod_bytes;
    uint8_t *tail_feat = region + PAGE_STRIDE - prod_bytes - feat_bytes - 1u;
    uint8_t *tail_desc = region + PAGE_STRIDE - desc_bytes - 1u;
    uint8_t *tail_out  = region + PAGE_STRIDE - sizeof(INSTALLSTATE);

    memcpy(tail_prod, kProdW, prod_bytes);
    memcpy(tail_feat, L"Core", feat_bytes);
    CHECK(pMsiQueryFeatureStateW((LPCWSTR)(const void *)tail_prod, (LPCWSTR)(const void *)tail_feat) == MSI_STATE_ABSENT);

    memcpy(tail_desc, desc_w, desc_bytes);
    CHECK(pMsiQueryFeatureStateFromDescriptorW((LPCWSTR)(const void *)tail_desc) == MSI_STATE_ABSENT);

    /* Unaligned output flush at end of RW page (3 bytes before guard page if shifted, or exact 4 bytes). */
    uint8_t *odd_tail_out = region + PAGE_STRIDE - sizeof(INSTALLSTATE) - 1u;
    odd_tail_out[sizeof(INSTALLSTATE)] = 0x5Au;
    CHECK(pMsiQueryFeatureStateExW(
        kProdW, NULL, 4u, L"Core", (INSTALLSTATE *)(void *)odd_tail_out
    ) == ERROR_SUCCESS);
    INSTALLSTATE guard_val = 0;
    memcpy(&guard_val, odd_tail_out, sizeof(guard_val));
    CHECK(guard_val == MSI_STATE_ABSENT);
    CHECK(odd_tail_out[sizeof(INSTALLSTATE)] == 0x5Au);

    CHECK(pMsiQueryFeatureStateExW(
        kProdW, NULL, 4u, L"Core", (INSTALLSTATE *)(void *)tail_out
    ) == ERROR_SUCCESS);
    memcpy(&guard_val, tail_out, sizeof(guard_val));
    CHECK(guard_val == MSI_STATE_ABSENT);

    CHECK(VirtualFree(region, 0, MEM_RELEASE));

    /* 5. RegOverridePredefKey(HKCU) live generation invalidation. */
    static const char kUserProdA[] = "{E1F2A3B4-C5D6-4789-A0B1-C2D3E4F50617}";
    static const WCHAR kUserProdW[] = L"{E1F2A3B4-C5D6-4789-A0B1-C2D3E4F50617}";
    char user_packed_a[33];
    pack_guid_ascii(kUserProdA, user_packed_a);

    static const WCHAR kAltRoot[] = L"Software\\PortFactoryTest\\ZeroCache238Override";
    WCHAR key_alt_feat[256];
    snprintf(
        tmp_a, sizeof(tmp_a),
        "Software\\PortFactoryTest\\ZeroCache238Override\\Software\\Microsoft\\Installer\\Features\\%s",
        user_packed_a
    );
    ascii_to_wide(tmp_a, key_alt_feat, 256);
    reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_CURRENT_USER, key_alt_feat, L"OverrideFeat", L"");

    HKEY h_alt = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(HKEY_CURRENT_USER, kAltRoot, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_alt, &disp) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, h_alt) == ERROR_SUCCESS);
    CHECK(pMsiQueryFeatureStateW(kUserProdW, L"OverrideFeat") == MSI_STATE_ADVERTISED);
    CHECK(pRegDeleteTreeW(h_alt, L"Software\\Microsoft") == ERROR_SUCCESS);
    CHECK(pMsiQueryFeatureStateW(kUserProdW, L"OverrideFeat") == MSI_STATE_UNKNOWN);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, NULL) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_alt) == ERROR_SUCCESS);
    /* Must immediately see UNKNOWN without stale cache hit from overridden HKCU. */
    CHECK(pMsiQueryFeatureStateW(kUserProdW, L"OverrideFeat") == MSI_STATE_UNKNOWN);
    pMsiInvalidateFeatureCache();
    CHECK(pMsiQueryFeatureStateW(kUserProdW, L"OverrideFeat") == MSI_STATE_UNKNOWN);

    /* 6. Negative / invalid inputs never poison cached entries. */
    CHECK(pMsiQueryFeatureStateW(NULL, L"Core") == MSI_STATE_INVALIDARG);
    CHECK(pMsiQueryFeatureStateW(kProdW, NULL) == MSI_STATE_INVALIDARG);
    CHECK(pMsiQueryFeatureStateW(L"not-a-guid", L"Core") == MSI_STATE_INVALIDARG);
    CHECK(pMsiQueryFeatureStateW(kProdW, L"NoSuchFeature238") == MSI_STATE_UNKNOWN);
    INSTALLSTATE dummy = 0;
    CHECK(pMsiQueryFeatureStateExW(kProdW, NULL, 4u, L"NoSuchFeature238", &dummy) == ERROR_UNKNOWN_FEATURE);
    CHECK(pMsiQueryFeatureStateExW(kProdW, NULL, 4u, L"Core", NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiQueryFeatureStateW(kProdW, L"Core") == MSI_STATE_ABSENT);

    /* Cleanup all guest registry fixtures. */
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, key_cls_feat);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, key_cls_prod);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, key_ud_prod);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, key_ud_comp);
    pRegDeleteTreeW(HKEY_CURRENT_USER, kAltRoot);
    pMsiInvalidateFeatureCache();

    puts("PASS zero_cache238");
    return 0;
}
