/* Redirect the guest's HKLM view to one temporary volatile HKCU subtree.
 * Exercise the private shell formatting and hardware-profile ordinals. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define SLOT(ret, name, ordinal, ...)                                                             \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(ordinal)); \
    CHECK(p##name && !GetProcAddress(shell, #name))

static __typeof__(&RegCreateKeyExW) make;
static __typeof__(&RegSetValueExW) put;
static __typeof__(&RegCloseKey) close_key;
static int set(HKEY root, LPCWSTR sub, LPCWSTR value, DWORD type, const void *data, DWORD size) {
    HKEY key = NULL;
    CHECK(!make(root, sub, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &key, NULL));
    LSTATUS status = put(key, value, 0, type, data, size);
    CHECK(!close_key(key));
    CHECK(status == ERROR_SUCCESS);
    return 0;
}
#define STRING(subkey, key, text) CHECK(!set(root, (subkey), (key), REG_SZ, (text), sizeof(text)))
#define NUMBER(subkey, key, n) CHECK(!set(root, (subkey), (key), REG_DWORD, &(DWORD){(n)}, sizeof(DWORD)))
#define NT L"Software\\Microsoft\\Windows NT\\CurrentVersion"
#define LEGACY L"Software\\Microsoft\\Windows\\CurrentVersion"
#define IE L"Software\\Microsoft\\Internet Explorer"
#define DB L"System\\CurrentControlSet\\Control\\IDConfigDB"
#define PROFILE DB L"\\Hardware Profiles\\0007"

static int verify(HMODULE shell, HKEY root) {
    SLOT(BOOL, SHAboutInfoA, 160, LPSTR, DWORD);
    SLOT(BOOL, SHAboutInfoW, 161, LPWSTR, DWORD);
    SLOT(DWORD, SHGetMachineInfo, 413, DWORD);
    char ansi[128];
    BYTE bytes[256];
    memset(bytes, 0xdd, sizeof(bytes));
    WCHAR *odd = (WCHAR *)(void *)(bytes + 1);
    CHECK(!pSHAboutInfoW(odd, 0) && bytes[1] == 0xdd);
    CHECK(!pSHAboutInfoW(odd, 0xffffffffu) && bytes[1] == 0xdd);
    CHECK(!pSHAboutInfoA((LPSTR)(UINT_PTR)1, 128));
    CHECK(!pSHAboutInfoW(odd, 125) && !bytes[1] && !bytes[2]);
    CHECK(!pSHAboutInfoA(NULL, 128));
    STRING(LEGACY L"\\RegisteredOwner", NULL, L"Legacy");
    CHECK(pSHAboutInfoA(ansi, sizeof(ansi)) && !strcmp(ansi, "~Legacy~~0~~~"));
    STRING(NT L"\\RegisteredOwner", NULL, L"Guest");
    STRING(NT L"\\RegisteredOrganization", NULL, L"Example");
    STRING(NT L"\\IEAKHelpString", NULL, L"Help");
    STRING(IE, L"Version", L"1.2");
    STRING(IE, L"CustomizedVersion", L"-test");
    STRING(IE L"\\Registration", L"ProductId", L"Probe");
    STRING(LEGACY, L"IEAKUpdateUrl", L"update");
    const WCHAR expected[] = L"1.2-test~Guest~Example~0~Probe~update~Help";
    CHECK(pSHAboutInfoW(odd, 125));
    CHECK(!memcmp(bytes + 1, expected, sizeof(expected)));
    CHECK(bytes[0] == 0xdd && bytes[1 + sizeof(expected)] == 0xdd);
    CHECK(pSHAboutInfoA(ansi, sizeof(ansi)) && !strcmp(ansi, "1.2-test~Guest~Example~0~Probe~update~Help"));
    CHECK(pSHAboutInfoA(ansi, 4) && !strcmp(ansi, "1.2"));
    CHECK(pSHGetMachineInfo(123) == 0);
    NUMBER(DB, L"CurrentConfig", 7);
    STRING(PROFILE, L"FriendlyName", L"Shell profile");
    STRING(PROFILE, L"HwProfileGuid", L"{b3f3b973-7aae-4b7a-ac22-30c76ad342ef}");
    for (DWORD i = 0; i < 8; ++i) {
        NUMBER(PROFILE, L"DockState", i);
        DWORD expected_dock = ((i & 3) == 3) ? 0 : (i & 3);
        CHECK(pSHGetMachineInfo(0) == expected_dock);
        CHECK(pSHGetMachineInfo(0xffffffffu) == expected_dock);
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    HMODULE registry = LoadLibraryW(L"advapi32.dll");
    CHECK(shell && registry);
    make = (void *)GetProcAddress(registry, "RegCreateKeyExW");
    put = (void *)GetProcAddress(registry, "RegSetValueExW");
    close_key = (void *)GetProcAddress(registry, "RegCloseKey");
    __typeof__(&RegOverridePredefKey) redirect = (void *)GetProcAddress(registry, "RegOverridePredefKey");
    __typeof__(&RegDeleteTreeW) remove_tree = (void *)GetProcAddress(registry, "RegDeleteTreeW");
    CHECK(make && put && close_key && redirect && remove_tree);
    HKEY root = NULL;
    DWORD disposition = 0;
    const WCHAR branch[] = L"Software\\{b0fa437d-734f-4a05-b8fb-1c3205f9ebf7}";
    CHECK(!make(HKEY_CURRENT_USER, branch, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &root,
                &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(!redirect(HKEY_LOCAL_MACHINE, root));
    int result = verify(shell, root);
    CHECK(!redirect(HKEY_LOCAL_MACHINE, NULL));
    CHECK(!close_key(root));
    CHECK(!remove_tree(HKEY_CURRENT_USER, branch));
    CHECK(FreeLibrary(registry) && FreeLibrary(shell));
    CHECK(!result);
    puts("PASS shlwapi_about");
    return 0;
}
