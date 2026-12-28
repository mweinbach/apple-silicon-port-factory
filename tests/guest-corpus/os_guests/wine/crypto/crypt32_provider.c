// Guest-local provider metadata and volatile HKCU fixture with an HKLM remap.
// Only the synthetic redirected registry subtree is populated and removed.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#define API(mod, name)                                               \
    __typeof__(&name) f_##name = (void *)GetProcAddress(mod, #name); \
    CHECK(f_##name)
typedef HCRYPTPROV(WINAPI *acquire_fn)(ALG_ID);
typedef BOOL(WINAPI *read_fn)(LPCWSTR, DWORD *);
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE crypt = LoadLibraryW(L"crypt32.dll"), adv = LoadLibraryW(L"advapi32.dll");
    CHECK(crypt && adv);
    acquire_fn acquire = (void *)GetProcAddress(crypt, "I_CryptGetDefaultCryptProv");
    read_fn read_dword = (void *)GetProcAddress(crypt, "I_CryptReadTrustedPublisherDWORDValueFromRegistry");
    CHECK(acquire && read_dword);
    API(adv, CryptGetProvParam);
    API(adv, CryptReleaseContext);
    API(adv, RegCreateKeyExW);
    API(adv, RegOverridePredefKey);
    API(adv, RegSetValueExW);
    API(adv, RegOpenKeyExW);
    API(adv, RegCloseKey);
    API(adv, RegDeleteTreeW);
    CHECK(!acquire(0xdeadbeef) && GetLastError() == (DWORD)E_INVALIDARG);
    CHECK(!acquire(PROV_RSA_FULL) && GetLastError() == (DWORD)E_INVALIDARG);
    const ALG_ID ids[] = {0, CALG_MD5, CALG_SHA1, CALG_SHA_256, CALG_RSA_SIGN, CALG_RSA_KEYX};
    for (DWORD i = 0; i < sizeof(ids) / sizeof(ids[0]); i++) {
        HCRYPTPROV h = acquire(ids[i]);
        CHECK(h);
        BYTE buf[128];
        DWORD bytes = sizeof buf;
        CHECK(f_CryptGetProvParam(h, PP_NAME, buf, &bytes, 0));
        CHECK(bytes == sizeof(MS_ENH_RSA_AES_PROV_A) && !memcmp(buf, MS_ENH_RSA_AES_PROV_A, bytes));
        bytes = sizeof buf;
        CHECK(f_CryptGetProvParam(h, PP_CONTAINER, buf, &bytes, 0));
        CHECK(bytes == 1 && !buf[0]);
        bytes = sizeof buf;
        CHECK(f_CryptGetProvParam(h, PP_PROVTYPE, buf, &bytes, 0));
        DWORD provider;
        memcpy(&provider, buf, 4);
        CHECK(bytes == 4 && provider == PROV_RSA_AES);
        CHECK(f_CryptReleaseContext(h, 0));
    }
    LPCWSTR subtree = L"Crypt32LocalProviderProbe";
    HKEY root = NULL, child = NULL;
    DWORD disposition = 0;
    CHECK(!f_RegCreateKeyExW(HKEY_CURRENT_USER, subtree, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                             &root, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(!f_RegCreateKeyExW(root,
                             L"Software\\Policies\\Microsoft\\SystemCertificates\\TrustedPublisher\\Safer", 0,
                             NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &child, NULL));
    const DWORD marker = 0xaa135768;
    const DWORD zero = 0;
    CHECK(!f_RegSetValueExW(child, L"LocalProbe", 0, REG_DWORD, (const BYTE *)&marker, 4));
    CHECK(!f_RegSetValueExW(child, NULL, 0, REG_DWORD, (const BYTE *)&zero, 4));
    CHECK(!f_RegSetValueExW(child, L"NotNumeric", 0, REG_BINARY, (const BYTE *)&marker, 4));
    CHECK(!f_RegCloseKey(child));
    CHECK(!f_RegOverridePredefKey(HKEY_LOCAL_MACHINE, root));
    CHECK(!f_RegCloseKey(root));
    BYTE name[24], output[6];
    memcpy(name + 1, L"LOCALprobe", 22);
    memset(output, 0x69, sizeof output);
    BOOL ok = read_dword((const WCHAR *)(name + 1), (DWORD *)(output + 1));
    DWORD default_out = 99, absent = 99, wrong = 99, denied = 99;
    BOOL got_default = read_dword(NULL, &default_out);
    BOOL got_missing = read_dword(L"Missing", &absent);
    BOOL got_wrong = read_dword(L"NotNumeric", &wrong);
    DWORD wrong_error = GetLastError();
    HKEY limited = NULL;
    CHECK(!f_RegOpenKeyExW(HKEY_CURRENT_USER, subtree, 0, KEY_ENUMERATE_SUB_KEYS, &limited));
    CHECK(!f_RegOverridePredefKey(HKEY_LOCAL_MACHINE, limited));
    CHECK(!f_RegCloseKey(limited));
    BOOL got_denied = read_dword(L"LocalProbe", &denied);
    DWORD denied_error = GetLastError();
    CHECK(!f_RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL));
    CHECK(!f_RegDeleteTreeW(HKEY_CURRENT_USER, subtree));
    CHECK(ok && !memcmp(output + 1, &marker, 4) && output[0] == 0x69 && output[5] == 0x69);
    CHECK(got_default && !default_out && !got_missing && !absent);
    CHECK(!got_wrong && wrong_error == ERROR_INVALID_DATA && !wrong);
    CHECK(!got_denied && denied_error == ERROR_ACCESS_DENIED && !denied);
    puts("PASS crypt32_provider");
    return 0;
}
