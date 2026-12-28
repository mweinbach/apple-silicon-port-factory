/* Runtime-only guest hive remap. All OID names and modules are synthetic. */
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#include <wintrust.h>
#include <softpub.h>
#define API(dll, name)                                               \
    __typeof__(&name) f_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(f_##name)
typedef BOOL(WINAPI *decode_fn)(DWORD, LPCSTR, const BYTE *, DWORD, DWORD, void *, DWORD *);
typedef DWORD(WINAPI *probe_fn)(DWORD);
static DWORD WINAPI plus_one(DWORD n) {
    return n + 1;
}
static DWORD WINAPI times_two(DWORD n) {
    return 2 * n;
}
static DWORD WINAPI skip(DWORD n) {
    return n * 4;
}
_Static_assert(sizeof(CRYPT_OID_FUNC_ENTRY) == 16, "Win64 ABI");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE crypt = LoadLibraryW(L"crypt32.dll"), adv = LoadLibraryW(L"advapi32.dll");
    CHECK(crypt && adv);
    API(crypt, CryptInitOIDFunctionSet);
    API(crypt, CryptGetDefaultOIDDllList);
    API(crypt, CryptInstallOIDFunctionAddress);
    API(crypt, CryptGetDefaultOIDFunctionAddress);
    API(crypt, CryptFreeOIDFunctionAddress);
    API(adv, RegCreateKeyExW);
    API(adv, RegOverridePredefKey);
    API(adv, RegSetValueExW);
    API(adv, RegOpenKeyExW);
    API(adv, RegCloseKey);
    API(adv, RegDeleteTreeW);
    LPCSTR group = "TestDefaultEntry";
    HCRYPTOIDFUNCSET set = f_CryptInitOIDFunctionSet(group, 0);
    CHECK(set);
    DWORD n = 0;
    CHECK(f_CryptGetDefaultOIDDllList(set, 1, NULL, &n) && n == 1);
    HKEY root = NULL, child = NULL;
    LPCWSTR subtree = L"Crypt32DefaultOIDProbe";
    DWORD disposition = 0;
    CHECK(!f_RegCreateKeyExW(HKEY_CURRENT_USER, subtree, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                             &root, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(f_RegCreateKeyExW(root, L"Software", 0, NULL, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS,
                            NULL, &child, NULL) == ERROR_CHILD_MUST_BE_VOLATILE);
    CHECK(!f_RegCreateKeyExW(
        root, L"Software\\Microsoft\\Cryptography\\OID\\EncodingType 1\\TestDefaultEntry\\DEFAULT", 0, NULL,
        REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &child, NULL));
    static const WCHAR list[] = L"alpha.dll\0m\u00fcnchen.dll\0";
    const DWORD units = sizeof(list) / 2;
    CHECK(!f_RegSetValueExW(child, L"Dll", 0, REG_MULTI_SZ, (const BYTE *)list, sizeof(list)));
    CHECK(!f_RegCloseKey(child));
    CHECK(!f_RegOverridePredefKey(HKEY_LOCAL_MACHINE, root));
    CHECK(!f_RegCloseKey(root));
    n = 0;
    BYTE raw[sizeof(list) + 2];
    memset(raw, 0x79, sizeof(raw));
    BOOL queried = f_CryptGetDefaultOIDDllList(set, 0x10001, NULL, &n);
    DWORD needed = n;
    n = units - 1;
    BOOL short_ok = f_CryptGetDefaultOIDDllList(set, 1, (WCHAR *)(raw + 1), &n);
    DWORD short_err = GetLastError(), short_n = n;
    BYTE guard = raw[1];
    n = units;
    BOOL fetched = f_CryptGetDefaultOIDDllList(set, 1, (WCHAR *)(raw + 1), &n);
    HKEY limited = NULL;
    CHECK(!f_RegOpenKeyExW(HKEY_CURRENT_USER, subtree, 0, KEY_ENUMERATE_SUB_KEYS, &limited));
    CHECK(!f_RegOverridePredefKey(HKEY_LOCAL_MACHINE, limited));
    CHECK(!f_RegCloseKey(limited));
    DWORD denied_n = 123;
    BOOL denied = f_CryptGetDefaultOIDDllList(set, 1, NULL, &denied_n);
    DWORD denied_error = GetLastError();
    CHECK(!f_RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL));
    CHECK(!f_RegDeleteTreeW(HKEY_CURRENT_USER, subtree));
    CHECK(!denied && denied_error == ERROR_ACCESS_DENIED && denied_n == 123);
    CHECK(queried && needed == units);
    CHECK(!short_ok && short_err == ERROR_MORE_DATA && short_n == units && guard == 0x79);
    CHECK(fetched && n == units && !memcmp(raw + 1, list, sizeof(list)));
    CHECK(raw[0] == 0x79 && raw[sizeof(list) + 1] == 0x79);

    CRYPT_OID_FUNC_ENTRY entries[] = {
        {CRYPT_DEFAULT_OID, plus_one}, {"1.2.3.4", skip}, {CRYPT_DEFAULT_OID, times_two}};
    CHECK(f_CryptInstallOIDFunctionAddress(NULL, 1, group, 3, entries, 0));
    HCRYPTOIDFUNCADDR ref = NULL;
    void *fn = NULL;
    CHECK(f_CryptGetDefaultOIDFunctionAddress(set, 1, NULL, 0, &fn, &ref) && ref && fn == plus_one);
    CHECK(((probe_fn)fn)(9) == 10);
    HCRYPTOIDFUNCADDR stale = ref;
    CHECK(f_CryptGetDefaultOIDFunctionAddress(set, 1, NULL, 0, &fn, &ref) && ref && fn == times_two);
    CHECK(((probe_fn)fn)(9) == 18);
    CHECK(!f_CryptFreeOIDFunctionAddress(stale, 0) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!f_CryptGetDefaultOIDFunctionAddress(set, 1, NULL, 0, &fn, &ref));
    CHECK(!ref && !fn && GetLastError() == ERROR_FILE_NOT_FOUND);
    set = f_CryptInitOIDFunctionSet("WVTAsn1SpcLinkDecode", 0);
    CHECK(set && f_CryptGetDefaultOIDFunctionAddress(set, 1, L"wintrust.dll", 0, &fn, &ref));
    CHECK(fn && ref);
    const BYTE link[] = {0x80, 0};
    n = 0;
    CHECK(((decode_fn)fn)(1, SPC_LINK_STRUCT, link, sizeof(link), 0, NULL, &n) && n == 42);
    CHECK(f_CryptFreeOIDFunctionAddress(ref, 0));
    CHECK(!f_CryptGetDefaultOIDFunctionAddress(set, 1, L"C:\\wintrust.dll", 0, &fn, &ref));
    CHECK(!ref && !fn && GetLastError() == ERROR_FILE_NOT_FOUND);
    puts("PASS crypt32_defaults");
    return 0;
}
