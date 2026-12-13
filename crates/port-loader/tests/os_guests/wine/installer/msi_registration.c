/* x64 guest only. Use an isolated, volatile key and a process-local HKLM
 * override. No package, patch, source or component file is ever opened. */
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msi.h>

#define PRODUCT L"{AF108F34-7E61-439D-A70D-367C9C73D50D}"
#define CODE L"43F801FA16E7D9347AD063C7C9375DD0"
#define PATCH L"{B91A458E-E80C-4661-B71E-88395125AA80}"
#define PATCHKEY L"E854A19BC08E16647BE188931552AA08"
#define UPGRADE L"{C49D5C29-65FA-45BB-ABA9-68D597EDC539}"
#define UPGRADEKEY L"92C5D94CAF56BB54BA9A865D79DE5C93"
#define INSTALLER L"Software\\Classes\\Installer\\"
#define ROOT INSTALLER L"Products\\" CODE
#define DATA L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\"
#define PROD DATA L"Products\\" CODE
#define PROPS PROD L"\\InstallProperties"
/* The local MinGW header lacks the two Installer 5 enumeration pairs. */
typedef UINT(WINAPI *ComponentsA)(LPCSTR, DWORD, DWORD, LPSTR, MSIINSTALLCONTEXT *, LPSTR, LPDWORD);
typedef UINT(WINAPI *ComponentsW)(LPCWSTR, DWORD, DWORD, LPWSTR, MSIINSTALLCONTEXT *, LPWSTR, LPDWORD);
typedef UINT(WINAPI *ClientsA)(LPCSTR, LPCSTR, DWORD, DWORD, LPSTR, MSIINSTALLCONTEXT *, LPSTR, LPDWORD);
typedef UINT(WINAPI *ClientsW)(LPCWSTR, LPCWSTR, DWORD, DWORD, LPWSTR, MSIINSTALLCONTEXT *, LPWSTR, LPDWORD);
/* Wine 12 dlls/msi/msipriv.h declares this private, DWORD-only export. */
typedef UINT(WINAPI *InstallerDirectory)(DWORD);
#define BIND(name, slot) BIND_AS(name, slot, __typeof__(&name))
#define BIND_AS(name, slot, type)                         \
    type p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name && (uintptr_t)p##name == (uintptr_t)GetProcAddress(module, MAKEINTRESOURCEA(slot)))

static int write_value(HKEY sandbox, const WCHAR *path, const WCHAR *key, DWORD kind, const void *value,
                       DWORD size) {
    HKEY reg;
    CHECK(RegCreateKeyExW(sandbox, path, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &reg, NULL) ==
          ERROR_SUCCESS);
    LSTATUS rc = RegSetValueExW(reg, key, 0, kind, value, size);
    CHECK(RegCloseKey(reg) == ERROR_SUCCESS && rc == ERROR_SUCCESS);
    return 0;
}
#define PUT(path, key, type, value) CHECK(write_value(root, path, key, type, value, sizeof(value)) == 0)
#define TEXT_VALUE(path, key, value) PUT(path, key, REG_SZ, value)

static int exercise(HMODULE module, HKEY root) {
    BIND(MsiEnumClientsA, 36);
    BIND(MsiEnumClientsW, 37);
    BIND(MsiEnumComponentsA, 40);
    BIND(MsiEnumComponentsW, 41);
    BIND_AS(MsiEnumComponentsExA, 289, ComponentsA);
    BIND_AS(MsiEnumComponentsExW, 290, ComponentsW);
    BIND_AS(MsiEnumClientsExA, 291, ClientsA);
    BIND_AS(MsiEnumClientsExW, 292, ClientsW);
    BIND(MsiEnumComponentQualifiersA, 38);
    BIND(MsiEnumComponentQualifiersW, 39);
    BIND(MsiGetFeatureUsageA, 59);
    BIND(MsiGetFeatureUsageW, 60);
    BIND(MsiGetUserInfoA, 81);
    BIND(MsiGetUserInfoW, 82);
    BIND(MsiUseFeatureA, 154);
    BIND(MsiUseFeatureW, 155);
    BIND(MsiGetPatchInfoA, 178);
    BIND(MsiGetPatchInfoW, 179);
    BIND(MsiEnumPatchesA, 180);
    BIND(MsiEnumPatchesW, 181);
    BIND(MsiUseFeatureExA, 192);
    BIND(MsiUseFeatureExW, 193);
    BIND(MsiSourceListClearAllA, 208);
    BIND(MsiSourceListClearAllW, 209);
    BIND(MsiSourceListAddSourceA, 210);
    BIND(MsiSourceListAddSourceW, 211);
    BIND(MsiSourceListForceResolutionA, 212);
    BIND(MsiSourceListForceResolutionW, 213);
    BIND(MsiIsProductElevatedA, 214);
    BIND(MsiIsProductElevatedW, 215);
    BIND_AS(MsiCreateAndVerifyInstallerDirectory, 222, InstallerDirectory);
    /* Invalid parameters stop before any drive access. */
    CHECK(pMsiCreateAndVerifyInstallerDirectory(1) == ERROR_INVALID_PARAMETER);
    BIND(MsiGetPatchInfoExA, 243);
    BIND(MsiGetPatchInfoExW, 244);
    BIND(MsiSourceListAddSourceExW, 256);
    BIND(MsiSourceListClearSourceW, 258);
    BIND(MsiSourceListClearAllExA, 259);
    BIND(MsiSourceListClearAllExW, 260);
    BIND(MsiEnumPatchesExA, 269);
    BIND(MsiEnumPatchesExW, 270);
    BIND(MsiGetPatchFileListA, 282);
    BIND(MsiGetPatchFileListW, 283);
    BIND(MsiEnumProductsExA, 245);
    BIND(MsiEnumProductsExW, 246);
    BIND(MsiGetProductInfoExA, 247);
    BIND(MsiGetProductInfoExW, 248);
    BIND(MsiEnumRelatedProductsA, 204);
    BIND(MsiEnumRelatedProductsW, 205);
    BIND(MsiSourceListEnumSourcesW, 264);
    DWORD file_count = 0x12345678;
    MSIHANDLE *file_records = (MSIHANDLE *)(uintptr_t)0x76543210;
    CHECK(pMsiGetPatchFileListA("bad", "relative.msp", &file_count, &file_records) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pMsiGetPatchFileListW(PRODUCT, L"C:\\Probe\\absent.msp", &file_count, &file_records) ==
          ERROR_FUNCTION_FAILED);
    CHECK(file_count == 0x12345678 && (uintptr_t)file_records == 0x76543210);
    BOOL elevated = 91;
    CHECK(pMsiIsProductElevatedW(PRODUCT, &elevated) == ERROR_UNKNOWN_PRODUCT && elevated == 91);
    CHECK(pMsiIsProductElevatedA("invalid", &elevated) == ERROR_INVALID_PARAMETER && elevated == 91);
    TEXT_VALUE(ROOT, L"ProductName", L"Probe");
    TEXT_VALUE(ROOT L"\\SourceList", L"PackageName", L"fixture.msi");
    TEXT_VALUE(PROPS, L"RegOwner", L"Guest");
    TEXT_VALUE(PROPS, L"RegCompany", L"Example");
    TEXT_VALUE(PROPS, L"ProductID", L"42");
    CHECK(pMsiIsProductElevatedW(PRODUCT, &elevated) == ERROR_SUCCESS && elevated == TRUE);

    WCHAR a[64], b[64], c[64];
    DWORD na = 64, nb = 64;
    unsigned char odd[6] = {0xa5, 64, 0, 0, 0, 0x5a};
    CHECK(pMsiGetUserInfoW(PRODUCT, a, &na, b, &nb, c, (DWORD *)(odd + 1)) == USERINFOSTATE_PRESENT);
    CHECK(!wcscmp(a, L"Guest") && !wcscmp(b, L"Example") && !wcscmp(c, L"42"));
    CHECK(na == 5 && nb == 7 && odd[1] == 2 && odd[0] == 0xa5 && odd[5] == 0x5a);

    TEXT_VALUE(PROPS, L"LocalPackage", L"C:\\Cache\\test.msi");
    TEXT_VALUE(PROPS, L"DisplayName", L"Installed Probe");
    TEXT_VALUE(INSTALLER L"UpgradeCodes\\" UPGRADEKEY, CODE, L"");
    MSIINSTALLCONTEXT product_context = MSIINSTALLCONTEXT_NONE;
    odd[1] = 64;
    b[0] = '#';
    CHECK(pMsiEnumProductsExW(PRODUCT, NULL, MSIINSTALLCONTEXT_MACHINE, 0, a, &product_context, b,
                              (DWORD *)(odd + 1)) == ERROR_SUCCESS);
    CHECK(!wcscmp(a, PRODUCT) && !b[0] && product_context == MSIINSTALLCONTEXT_MACHINE);
    CHECK(!odd[1] && odd[0] == 0xa5 && odd[5] == 0x5a);
    na = 64;
    CHECK(pMsiGetProductInfoExW(PRODUCT, NULL, product_context, L"InstalledProductName", a, &na) ==
          ERROR_SUCCESS);
    CHECK(!wcscmp(a, L"Installed Probe") && na == 15);
    CHECK(pMsiGetProductInfoExW(PRODUCT, NULL, product_context, L"Unsupported", a, &na) ==
          ERROR_UNKNOWN_PROPERTY);
    CHECK(pMsiEnumRelatedProductsW(UPGRADE, 0, 0, a) == ERROR_SUCCESS && !wcscmp(a, PRODUCT));
    CHECK(pMsiEnumRelatedProductsW(UPGRADE, 0, 1, a) == ERROR_NO_MORE_ITEMS);

    CHECK(pMsiSourceListAddSourceW(PRODUCT, NULL, 1, L"C:\\Sandbox") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSourceListAddSourceW(PRODUCT, NULL, 0, L"C:\\Sandbox") == ERROR_SUCCESS);
    na = 64;
    CHECK(pMsiSourceListEnumSourcesW(PRODUCT, NULL, MSIINSTALLCONTEXT_MACHINE, MSISOURCETYPE_NETWORK, 0, a,
                                     &na) == ERROR_SUCCESS);
    CHECK(na == 11 && !wcscmp(a, L"C:\\Sandbox\\"));
    CHECK(pMsiSourceListForceResolutionW(PRODUCT, NULL, 0) == ERROR_SUCCESS);
    CHECK(pMsiSourceListClearAllExW(PRODUCT, NULL, MSIINSTALLCONTEXT_MACHINE, MSISOURCETYPE_NETWORK) ==
          ERROR_SUCCESS);
    na = 64;
    CHECK(pMsiSourceListEnumSourcesW(PRODUCT, NULL, MSIINSTALLCONTEXT_MACHINE, MSISOURCETYPE_NETWORK, 0, a,
                                     &na) == ERROR_NO_MORE_ITEMS);

    /* A patch-only source list must not create an installed product. */
    DWORD patch_source = MSICODE_PATCH | MSISOURCETYPE_NETWORK;
    CHECK(pMsiSourceListAddSourceExW(PATCH, NULL, MSIINSTALLCONTEXT_MACHINE, patch_source, L"D:\\Media", 0) ==
          ERROR_SUCCESS);
    na = 64;
    CHECK(pMsiSourceListEnumSourcesW(PATCH, NULL, MSIINSTALLCONTEXT_MACHINE, patch_source, 0, a, &na) ==
          ERROR_SUCCESS);
    CHECK(na == 9 && !wcscmp(a, L"D:\\Media\\"));
    CHECK(pMsiSourceListClearSourceW(PATCH, NULL, MSIINSTALLCONTEXT_MACHINE, patch_source, L"D:\\Media") ==
          ERROR_SUCCESS);
    CHECK(pMsiSourceListEnumSourcesW(PATCH, NULL, MSIINSTALLCONTEXT_MACHINE, patch_source, 0, a, &na) ==
          ERROR_UNKNOWN_PATCH);
    CHECK(pMsiIsProductElevatedW(PATCH, &elevated) == ERROR_UNKNOWN_PRODUCT);

    TEXT_VALUE(INSTALLER L"Features\\" CODE, L"Core", L"");
    TEXT_VALUE(PROD L"\\Features", L"Core", L"{vlQdpRj]=khdQ6uv{EQ");
    TEXT_VALUE(DATA L"Components\\" PATCHKEY, CODE, L"01bin\\fixture.dll");
    MSIINSTALLCONTEXT component_context = MSIINSTALLCONTEXT_NONE;
    odd[1] = 64;
    b[0] = '#';
    CHECK(pMsiEnumComponentsExW(NULL, MSIINSTALLCONTEXT_MACHINE, 0, a, &component_context, b,
                                (DWORD *)(odd + 1)) == ERROR_SUCCESS);
    CHECK(!wcscmp(a, PATCH) && !b[0] && !odd[1] && component_context == MSIINSTALLCONTEXT_MACHINE);
    CHECK(pMsiEnumClientsW(PATCH, 0, a) == ERROR_SUCCESS && !wcscmp(a, PRODUCT));
    CHECK(pMsiEnumClientsW(PATCH, 1, a) == ERROR_NO_MORE_ITEMS);
    odd[1] = 64;
    b[0] = '#';
    component_context = MSIINSTALLCONTEXT_NONE;
    CHECK(pMsiEnumClientsExW(PATCH, NULL, MSIINSTALLCONTEXT_MACHINE, 0, a, &component_context, b,
                             (DWORD *)(odd + 1)) == ERROR_SUCCESS);
    CHECK(!wcscmp(a, PRODUCT) && !b[0] && !odd[1] && component_context == MSIINSTALLCONTEXT_MACHINE);
    CHECK(odd[0] == 0xa5 && odd[5] == 0x5a);
    CHECK(pMsiEnumClientsExW(PATCH, NULL, 0, 0, a, NULL, NULL, NULL) == ERROR_INVALID_PARAMETER);
    WORD day = 0;
    DWORD count = 99;
    CHECK(pMsiGetFeatureUsageW(PRODUCT, L"Core", &count, &day) == ERROR_INSTALL_FAILURE);
    CHECK(count == 99 && day == 0 && pMsiUseFeatureW(PRODUCT, L"Core") == INSTALLSTATE_SOURCE);
    CHECK(pMsiGetFeatureUsageW(PRODUCT, L"Core", &count, &day) == ERROR_SUCCESS);
    CHECK(count == 1 && (day & 31) != 0);

    PUT(INSTALLER L"Components\\" PATCHKEY, L"entry", REG_MULTI_SZ,
        L"ViX=a=c2g96NBwOqUwM'Core>{vlQdpRj]=khdQ6uv{EQpayload\0");
    na = nb = 64;
    CHECK(pMsiEnumComponentQualifiersW(PATCH, 0, a, &na, b, &nb) == ERROR_SUCCESS);
    CHECK(na == 5 && nb == 7 && !wcscmp(a, L"entry") && !wcscmp(b, L"payload"));

    PUT(ROOT L"\\Patches", L"Patches", REG_MULTI_SZ, PATCHKEY L"\0");
    TEXT_VALUE(ROOT L"\\Patches", PATCHKEY, L":transform");
    DWORD applied = MSIPATCHSTATE_APPLIED;
    CHECK(!write_value(root, PROD L"\\Patches\\" PATCHKEY, L"State", REG_DWORD, &applied, 4));
    TEXT_VALUE(DATA L"Patches\\" PATCHKEY, L"LocalPackage", L"C:\\Cache\\test.msp");
    MSIINSTALLCONTEXT context = MSIINSTALLCONTEXT_NONE;
    odd[1] = 64;
    c[0] = '#';
    CHECK(pMsiEnumPatchesExW(PRODUCT, NULL, MSIINSTALLCONTEXT_MACHINE, MSIPATCHSTATE_APPLIED, 0, a, b,
                             &context, c, (DWORD *)(odd + 1)) == ERROR_SUCCESS);
    CHECK(!wcscmp(a, PATCH) && !wcscmp(b, PRODUCT) && context == MSIINSTALLCONTEXT_MACHINE);
    CHECK(!c[0] && !odd[1] && odd[0] == 0xa5 && odd[5] == 0x5a);
    na = 3;
    CHECK(pMsiGetPatchInfoExW(PATCH, PRODUCT, NULL, MSIINSTALLCONTEXT_MACHINE, L"LocalPackage", a, &na) ==
          ERROR_MORE_DATA);
    CHECK(na == 17 && !wcscmp(a, L"C:"));
    na = 64;
    CHECK(pMsiGetPatchInfoExW(PATCH, PRODUCT, NULL, MSIINSTALLCONTEXT_MACHINE, L"LocalPackage", a, &na) ==
          ERROR_SUCCESS);
    CHECK(na == 17 && !wcscmp(a, L"C:\\Cache\\test.msp"));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE module = LoadLibraryW(L"msi.dll");
    CHECK(module);
    const WCHAR scratch[] = L"Software\\MsiGuestProbe_2A339538B6AD";
    HKEY root;
    DWORD disposition;
    CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, scratch, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                          &root, &disposition) == ERROR_SUCCESS);
    CHECK(disposition == REG_CREATED_NEW_KEY);
    LSTATUS overridden = RegOverridePredefKey(HKEY_LOCAL_MACHINE, root);
    int failed = overridden != ERROR_SUCCESS || exercise(module, root);
    LSTATUS reset = RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL);
    LSTATUS closed = RegCloseKey(root);
    LSTATUS deleted = RegDeleteTreeW(HKEY_CURRENT_USER, scratch);
    CHECK(FreeLibrary(module) && !reset && !closed && !deleted && !failed);
    puts("PASS msi_registration");
    return 0;
}
