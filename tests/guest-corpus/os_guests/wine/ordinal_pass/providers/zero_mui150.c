// Dynamic Win64 guest test for verified Windows 7 SP1 / Windows 11 x64
// kernelbase.dll MUI redirected-string cache notification export:
//   NotifyRedirectedStringChange (Win7 ord #451 RVA 0x418b0; Win11 ord #1124 RVA 0xe7030)
// Strictly guest-local registry operations under HKLM StringCacheSettings and
// HKCU Software\Classes\Local Settings\{MuiCache,ImmutableMuiCache}.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type)                                   \
    type p##name = (type)(void *)GetProcAddress((mod), #name);  \
    CHECK(p##name != NULL)

#ifndef ERROR_REGISTRY_CORRUPT
#define ERROR_REGISTRY_CORRUPT 1015u
#endif

typedef BOOL (WINAPI *NotifyRedirectedStringChangeFn)(DWORD);

typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LSTATUS (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *RegDeleteTreeWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

static const wchar_t kSettingsKey[] =
    L"SYSTEM\\CurrentControlSet\\Control\\MUI\\StringCacheSettings";
static const wchar_t kGenValue[] = L"StringCacheGeneration";
static const wchar_t kMuiCacheKey[] = L"Software\\Classes\\Local Settings\\MuiCache";
static const wchar_t kImmCacheKey[] = L"Software\\Classes\\Local Settings\\ImmutableMuiCache";

static int key_exists(
    RegOpenKeyExWFn pRegOpenKeyExW,
    RegCloseKeyFn pRegCloseKey,
    HKEY root,
    const wchar_t *subkey
) {
    HKEY h = NULL;
    if (pRegOpenKeyExW(root, subkey, 0, KEY_READ, &h) == ERROR_SUCCESS) {
        pRegCloseKey(h);
        return 1;
    }
    return 0;
}

static int create_key(
    RegCreateKeyExWFn pRegCreateKeyExW,
    RegCloseKeyFn pRegCloseKey,
    HKEY root,
    const wchar_t *subkey
) {
    HKEY h = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
        root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, &disp
    ) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h) == ERROR_SUCCESS);
    return 0;
}

static int write_gen_raw(
    RegCreateKeyExWFn pRegCreateKeyExW,
    RegSetValueExWFn pRegSetValueExW,
    RegCloseKeyFn pRegCloseKey,
    DWORD type,
    const void *data,
    DWORD size
) {
    HKEY h = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE, kSettingsKey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, &disp
    ) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(
        h, kGenValue, 0, type, (const BYTE *)data, size
    ) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h) == ERROR_SUCCESS);
    return 0;
}

static int read_gen_dword(
    RegOpenKeyExWFn pRegOpenKeyExW,
    RegQueryValueExWFn pRegQueryValueExW,
    RegCloseKeyFn pRegCloseKey,
    DWORD *out_val
) {
    HKEY h = NULL;
    CHECK(pRegOpenKeyExW(
        HKEY_LOCAL_MACHINE, kSettingsKey, 0, KEY_READ, &h
    ) == ERROR_SUCCESS);
    DWORD type = 0;
    DWORD val = 0;
    DWORD size = sizeof(val);
    CHECK(pRegQueryValueExW(
        h, kGenValue, NULL, &type, (LPBYTE)&val, &size
    ) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h) == ERROR_SUCCESS);
    CHECK(type == REG_DWORD && size == sizeof(val));
    *out_val = val;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb  = LoadLibraryW(L"kernelbase.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && kb != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(kb) && is_port_builtin(adv));

    /* Direct candidate probe first. */
    BIND(kb, NotifyRedirectedStringChange, NotifyRedirectedStringChangeFn);
    SetLastError(0);
    CHECK(pNotifyRedirectedStringChange(3u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    /* Supporting guest registry imports. */
    BIND(adv, RegCreateKeyExW, RegCreateKeyExWFn);
    BIND(adv, RegOpenKeyExW,   RegOpenKeyExWFn);
    BIND(adv, RegQueryValueExW, RegQueryValueExWFn);
    BIND(adv, RegSetValueExW,  RegSetValueExWFn);
    BIND(adv, RegDeleteTreeW,  RegDeleteTreeWFn);
    BIND(adv, RegCloseKey,     RegCloseKeyFn);

    /* Ensure clean starting state in guest registry. */
    (void)pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kSettingsKey);
    (void)pRegDeleteTreeW(HKEY_CURRENT_USER, kMuiCacheKey);
    (void)pRegDeleteTreeW(HKEY_CURRENT_USER, kImmCacheKey);

    /* 1. Invalid flags fail with ERROR_INVALID_PARAMETER. */
    static const DWORD bad_flags[] = { 3u, 5u, 6u, 7u, 8u, 0x10u, 0x80000000u, 0xFFFFFFFFu };
    for (size_t i = 0; i < sizeof(bad_flags) / sizeof(bad_flags[0]); ++i) {
        SetLastError(0);
        CHECK(pNotifyRedirectedStringChange(bad_flags[i]) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    /* 2. Missing StringCacheSettings key fails honestly for all valid flags. */
    static const DWORD valid_flags[] = { 0u, 1u, 2u, 4u };
    for (size_t i = 0; i < sizeof(valid_flags) / sizeof(valid_flags[0]); ++i) {
        SetLastError(0);
        CHECK(pNotifyRedirectedStringChange(valid_flags[i]) == FALSE);
        DWORD err = GetLastError();
        CHECK(err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND);
    }

    /* 3. Missing, wrong-type, or truncated StringCacheGeneration -> ERROR_REGISTRY_CORRUPT. */
    CHECK(create_key(pRegCreateKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kSettingsKey) == 0);
    SetLastError(0);
    CHECK(pNotifyRedirectedStringChange(0u) == FALSE);
    CHECK(GetLastError() == ERROR_REGISTRY_CORRUPT);

    static const wchar_t bad_sz[] = L"42";
    CHECK(write_gen_raw(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, REG_SZ, bad_sz, (DWORD)sizeof(bad_sz)
    ) == 0);
    SetLastError(0);
    CHECK(pNotifyRedirectedStringChange(2u) == FALSE);
    CHECK(GetLastError() == ERROR_REGISTRY_CORRUPT);

    static const BYTE short_dword[2] = { 0x11u, 0x22u };
    CHECK(write_gen_raw(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, REG_DWORD, short_dword, 2u
    ) == 0);
    SetLastError(0);
    CHECK(pNotifyRedirectedStringChange(1u) == FALSE);
    CHECK(GetLastError() == ERROR_REGISTRY_CORRUPT);

    DWORD bin_val = 7u;
    CHECK(write_gen_raw(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, REG_BINARY, &bin_val, sizeof(bin_val)
    ) == 0);
    SetLastError(0);
    CHECK(pNotifyRedirectedStringChange(4u) == FALSE);
    CHECK(GetLastError() == ERROR_REGISTRY_CORRUPT);

    /* 4. dwFlags == 0: increment generation 0x29 -> 0x2a, wipe stale 2-level MuiCache, create 2a. */
    DWORD gen = 0x29u;
    CHECK(write_gen_raw(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, REG_DWORD, &gen, sizeof(gen)
    ) == 0);
    CHECK(create_key(
        pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\29\\0409"
    ) == 0);
    CHECK(create_key(
        pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\stale\\en-US"
    ) == 0);

    SetLastError(0x5A5Au);
    CHECK(pNotifyRedirectedStringChange(0u) == TRUE);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(read_gen_dword(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, &gen) == 0);
    CHECK(gen == 0x2Au);
    CHECK(!key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\29"));
    CHECK(!key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\stale"));
    CHECK(key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\2a"));

    /* 5. dwFlags == 1: increment generation 0x2a -> 0x2b and replace MuiCache\2a with MuiCache\2b. */
    CHECK(create_key(
        pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\2a\\0407"
    ) == 0);
    SetLastError(0x6B6Bu);
    CHECK(pNotifyRedirectedStringChange(1u) == TRUE);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(read_gen_dword(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, &gen) == 0);
    CHECK(gen == 0x2Bu);
    CHECK(!key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\2a"));
    CHECK(key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\2b"));

    /* 6. dwFlags == 2: preserve generation 0x2b, clear stale entries, recreate MuiCache\2b. */
    CHECK(create_key(
        pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\2b\\0411"
    ) == 0);
    CHECK(create_key(
        pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\old"
    ) == 0);
    SetLastError(0x7C7Cu);
    CHECK(pNotifyRedirectedStringChange(2u) == TRUE);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(read_gen_dword(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, &gen) == 0);
    CHECK(gen == 0x2Bu);
    CHECK(!key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\old"));
    CHECK(!key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\2b\\0411"));
    CHECK(key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\2b"));

    /* 7. dwFlags == 4 (Win10/11): refresh ImmutableMuiCache\Strings, preserve generation and MuiCache. */
    CHECK(create_key(
        pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\ImmutableMuiCache\\Strings\\0409"
    ) == 0);
    CHECK(create_key(
        pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\ImmutableMuiCache\\legacy\\en-US"
    ) == 0);
    SetLastError(0x8D8Du);
    CHECK(pNotifyRedirectedStringChange(4u) == TRUE);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(read_gen_dword(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, &gen) == 0);
    CHECK(gen == 0x2Bu);
    CHECK(key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\2b"));
    CHECK(!key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\ImmutableMuiCache\\legacy"));
    CHECK(!key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\ImmutableMuiCache\\Strings\\0409"));
    CHECK(key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\ImmutableMuiCache\\Strings"));

    /* 8. Wrap-around 0xFFFFFFFF -> 0 ("0") and 3-level subtree resilience. */
    gen = 0xFFFFFFFFu;
    CHECK(write_gen_raw(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, REG_DWORD, &gen, sizeof(gen)
    ) == 0);
    CHECK(create_key(
        pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\deep\\lvl2\\lvl3"
    ) == 0);
    CHECK(create_key(
        pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\normal\\0409"
    ) == 0);
    CHECK(pNotifyRedirectedStringChange(0u) == TRUE);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(read_gen_dword(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, &gen) == 0);
    CHECK(gen == 0u);
    CHECK(key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\0"));
    CHECK(!key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\normal"));
    CHECK(key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_CURRENT_USER,
        L"Software\\Classes\\Local Settings\\MuiCache\\deep\\lvl2\\lvl3"));

    /* Cleanup guest test keys. */
    (void)pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kSettingsKey);
    (void)pRegDeleteTreeW(HKEY_CURRENT_USER, kMuiCacheKey);
    (void)pRegDeleteTreeW(HKEY_CURRENT_USER, kImmCacheKey);

    puts("PASS zero_mui150");
    return 0;
}
