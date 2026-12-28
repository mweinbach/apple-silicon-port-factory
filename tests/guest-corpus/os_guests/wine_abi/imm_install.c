/* Runtime-only, private guest registry and System32. imefixture.dll is the
 * original versionless IME. imeinstall.dll also links ime_install.res. */
#undef _WIN32_WINNT
#include "check.h"
#include <imm.h>
#define USE(module, name)                                                         \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
static void layout_key(WCHAR *key, DWORD hkl) {
    static const WCHAR prefix[] = L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\";
    static const WCHAR hex[] = L"0123456789abcdef";
    memcpy(key, prefix, sizeof(prefix) - 2);
    key += sizeof(prefix) / sizeof(*key) - 1;
    for (UINT j = 0; j < 8; j++) {
        key[7 - j] = hex[hkl & 15];
        hkl >>= 4;
    }
    key[8] = 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE r = LoadLibraryW(L"advapi32.dll"), i = LoadLibraryW(L"imm32.dll"),
            u = LoadLibraryW(L"user32.dll");
    CHECK(r && i && u);
    USE(r, RegOpenKeyExW);
    USE(r, RegCloseKey);
    USE(r, RegDeleteKeyW);
    USE(i, ImmInstallIMEW);
    USE(i, ImmInstallIMEA);
    USE(i, ImmIsIME);
    USE(i, ImmGetDescriptionW);
    USE(i, ImmGetDescriptionA);
    USE(i, ImmGetIMEFileNameW);
    USE(i, ImmGetProperty);
    USE(u, GetKeyboardLayout);
    BOOL(WINAPI * load_ime)(HKL) = (void *)GetProcAddress(i, "ImmLoadIME");
    BOOL(WINAPI * free_layout)(HKL) = (void *)GetProcAddress(i, "ImmFreeLayout");
    CHECK(load_ime && free_layout);
    CHECK(!GetModuleHandleW(L"imeinstall.dll"));
    HKL original = pGetKeyboardLayout(0);
    CHECK(original);
    DWORD expected[2] = {0, 0}, n = 0;
    WCHAR key[96];
    for (DWORD slot = 0xe020; slot < 0xefff && n != 2; slot++) {
        DWORD candidate = (slot << 16) | 0x411;
        layout_key(key, candidate);
        HKEY handle = NULL;
        LSTATUS status = pRegOpenKeyExW(HKEY_LOCAL_MACHINE, key, 0, KEY_READ, &handle);
        if (status == ERROR_FILE_NOT_FOUND)
            expected[n++] = candidate;
        else
            CHECK(!status && handle && !pRegCloseKey(handle));
    }
    CHECK(n == 2);
    CHECK(!pImmInstallIMEW(NULL, L"label") && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pImmInstallIMEA("imeinstall.dll", NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pImmInstallIMEA("..\\imeinstall.dll", "label") && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!pImmInstallIMEW(L"C:\\Windows\\system32\\imefixture.dll", L"missing version") &&
          GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pImmInstallIMEA("absent.ime", "missing file") && GetLastError() == ERROR_INVALID_PARAMETER);
    static const WCHAR name[] = L"Japanese \x8a9e";
    HKL first = pImmInstallIMEW(L"C:\\Windows\\System32\\imeinstall.dll", name);
    CHECK((ULONG_PTR)first == expected[0] && pImmIsIME(first));
    HKL second = pImmInstallIMEA("imeinstall.dll", "second");
    CHECK((ULONG_PTR)second == expected[1] && pImmIsIME(second));
    CHECK(!GetModuleHandleW(L"imeinstall.dll") && pGetKeyboardLayout(0) == original);
    WCHAR text[48];
    char ansi[16];
    CHECK(pImmGetDescriptionA(second, ansi, 16) == 6 && !strcmp(ansi, "second"));
    CHECK(pImmGetDescriptionW(first, text, 48) == 10 && !wcscmp(text, name));
    CHECK(pImmGetIMEFileNameW(first, text, 48) == 14 && !wcscmp(text, L"IMEINSTALL.DLL"));
    CHECK(load_ime(first) && load_ime(first) && pImmGetProperty(first, IGP_CONVERSION) == 0x1d);
    CHECK(free_layout(first) && free_layout(first) && pGetKeyboardLayout(0) == original);
    for (n = 0; n < 2; n++) {
        layout_key(key, expected[n]);
        CHECK(!pRegDeleteKeyW(HKEY_LOCAL_MACHINE, key));
        CHECK(!pImmIsIME((HKL)(ULONG_PTR)expected[n]));
    }
    puts("IME_INSTALL_OK");
    return 0;
}
