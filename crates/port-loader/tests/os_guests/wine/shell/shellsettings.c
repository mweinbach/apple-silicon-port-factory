// Guest-only Win64 ABI probe. Everything goes into an isolated volatile user
// hive. A preexisting key is never modified or removed.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <shlobj.h>
#include <shlwapi.h>
#include <stddef.h>
_Static_assert(sizeof(CABINETSTATE) == 12, "CABINETSTATE size");
_Static_assert(sizeof(SHELLFLAGSTATE) == 4, "SHELLFLAGSTATE size");
_Static_assert(sizeof(SHELLSTATEW) == 32, "SHELLSTATEW size");
_Static_assert(offsetof(SHELLSTATEW, lParamSort) == 12, "SHELLSTATEW sort field");
_Static_assert(offsetof(SHELLSTATEW, iSortDirection) == 16, "SHELLSTATEW sort direction");

#define GET(module, ret, sym, ...)                                        \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(module, #sym); \
    CHECK(sym != NULL)
#define BIND_ORD(module, ret, sym, slot, ...)                                               \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(module, MAKEINTRESOURCEA(slot)); \
    CHECK(sym != NULL && !GetProcAddress(module, #sym))
#define VERIFY(module, sym, slot) CHECK((void *)sym == (void *)GetProcAddress(module, MAKEINTRESOURCEA(slot)))

// The same IShellFolder must reflect changes to the virtual user hive on
// each display-name query. Parsing names keep the leaf's real extension.
static int names(HMODULE reg, HMODULE shlwapi, PCWSTR advanced, IShellFolder *folder, PCUITEMID_CHILD child) {
    GET(reg, LSTATUS, RegSetKeyValueW, HKEY, LPCWSTR, LPCWSTR, DWORD, LPCVOID, DWORD);
    GET(shlwapi, HRESULT, StrRetToBufW, STRRET *, PCUITEMID_CHILD, LPWSTR, UINT);
    for (DWORD i = 0; i < 3; ++i) {
        DWORD hide = i == 1 ? 0 : 1;
        if (i != 0)
            CHECK(!RegSetKeyValueW(HKEY_CURRENT_USER, advanced, L"HideFileExt", REG_DWORD, &hide,
                                   sizeof(hide)));
        WCHAR buf[MAX_PATH];
        STRRET ret = {0};
        CHECK(IShellFolder_GetDisplayNameOf(folder, child, SHGDN_INFOLDER, &ret) == S_OK);
        CHECK(StrRetToBufW(&ret, child, buf, MAX_PATH) == S_OK);
        CHECK(!wcscmp(buf, hide ? L"Item" : L"Item.txt"));
        CHECK(IShellFolder_GetDisplayNameOf(folder, child, SHGDN_INFOLDER | SHGDN_FORPARSING, &ret) == S_OK);
        CHECK(StrRetToBufW(&ret, child, buf, MAX_PATH) == S_OK);
        CHECK(!wcscmp(buf, L"Item.txt"));
    }
    return 0;
}

static int folder_names(HMODULE shell, HMODULE shlwapi, HMODULE reg, PCWSTR advanced) {
    const GUID folder_id = {0x000214e6, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    GET(shell, PIDLIST_ABSOLUTE, SHSimpleIDListFromPath, PCWSTR);
    GET(shell, HRESULT, SHBindToParent, PCIDLIST_ABSOLUTE, REFIID, void **, PCUITEMID_CHILD *);
    GET(shell, void, ILFree, PIDLIST_RELATIVE);
    PIDLIST_ABSOLUTE item = SHSimpleIDListFromPath(L"C:\\SettingsFixture\\Item.txt");
    CHECK(item != NULL);
    IShellFolder *folder = NULL;
    PCUITEMID_CHILD child = NULL;
    HRESULT hr = SHBindToParent(item, &folder_id, (void **)&folder, &child);
    int fail = hr != S_OK || !folder || !child || names(reg, shlwapi, advanced, folder, child);
    if (folder)
        IShellFolder_Release(folder);
    ILFree(item);
    CHECK(!fail);
    return 0;
}

static int exercise(HMODULE reg) {
    HMODULE shell = LoadLibraryA("shell32.dll");
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    HMODULE storage = LoadLibraryA("windows.storage.dll");
    CHECK(shell && shlwapi && storage);
    GET(reg, LSTATUS, RegSetKeyValueW, HKEY, LPCWSTR, LPCWSTR, DWORD, LPCVOID, DWORD);
    GET(reg, LSTATUS, RegGetValueW, HKEY, LPCWSTR, LPCWSTR, DWORD, LPDWORD, PVOID, LPDWORD);
    GET(shell, void, SHGetSetSettings, void *, DWORD, BOOL);
    GET(shell, void, SHGetSettings, void *, DWORD);
    GET(shell, DWORD, SHRestricted, DWORD);
    GET(shell, BOOL, ReadCabinetState, void *, int);
    VERIFY(shell, SHGetSetSettings, 68);
    VERIFY(shell, SHRestricted, 100);
    VERIFY(shell, ReadCabinetState, 654);
    VERIFY(shell, ReadCabinetState, 651);
    CHECK(!GetProcAddress(shell, "OldReadCabinetState"));
    BIND_ORD(shell, BOOL, WriteCabinetState, 652, const void *);
    BIND_ORD(shell, BOOL, SHInitRestricted, 244, const void *, LPCWSTR);
    BIND_ORD(shlwapi, DWORD, SHGetRestriction, 271, LPCWSTR, LPCWSTR, LPCWSTR);
    BIND_ORD(shlwapi, DWORD, SHRestrictionLookup, 266, DWORD, LPCWSTR, const void *, void *);
    void(WINAPI * get_storage)(void *, DWORD, BOOL) = (void *)GetProcAddress(storage, MAKEINTRESOURCEA(68));
    DWORD(WINAPI * policy_storage)(DWORD) = (void *)GetProcAddress(storage, MAKEINTRESOURCEA(100));
    CHECK(get_storage && policy_storage);

    BYTE cabinet[14];
    memset(cabinet, 0x33, sizeof cabinet);
    const BYTE expected[] = {12, 0, 2, 0, 10, 1, 0, 0, 96, 0, 0, 0};
    CHECK(!ReadCabinetState(cabinet + 1, 11) && cabinet[1] == 0x33);
    CHECK(!ReadCabinetState(cabinet + 1, 12));
    CHECK(memcmp(cabinet + 1, expected, sizeof expected) == 0);
    cabinet[5] |= 0x20;
    CHECK(WriteCabinetState(cabinet + 1));
    memset(cabinet + 1, 0, 12);
    CHECK(ReadCabinetState(cabinet + 1, 12));
    CHECK(cabinet[5] == 42 && cabinet[0] == 0x33 && cabinet[13] == 0x33);

    WCHAR advanced[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
    DWORD value = 2, size = 4;
    CHECK(RegSetKeyValueW(HKEY_CURRENT_USER, advanced, L"Hidden", REG_DWORD, &value, 4) == 0);
    BYTE compact[6] = {0x7c, 0, 0, 0, 0, 0x7c};
    SHGetSettings(compact + 1, SSF_SHOWALLOBJECTS | SSF_SHOWSYSFILES);
    CHECK(compact[1] == 8 && compact[0] == 0x7c && compact[5] == 0x7c);
    DWORD mask = SSF_SHOWALLOBJECTS | SSF_SHOWSYSFILES | SSF_SHOWEXTENSIONS | SSF_SHOWINFOTIP |
                 0x10u /* sort */ | 0x01000000u /* icons only */;
    BYTE state[34];
    DWORD src[8] = {0x801, 0, 0, 7, 0xffffffffu, 0, 0, 0x10};
    memset(state, 0xe1, sizeof state);
    memcpy(state + 1, src, sizeof src);
    SHGetSetSettings(state + 1, mask, TRUE);
    CHECK(memcmp(state + 1, src, sizeof src) == 0);
    CHECK(RegGetValueW(HKEY_CURRENT_USER, advanced, L"HideFileExt", RRF_RT_REG_DWORD, NULL, &value, &size) ==
          0);
    CHECK(value == 1 && size == 4);
    memset(state + 1, 0, sizeof src);
    get_storage(state + 1, mask, FALSE);
    CHECK(memcmp(state + 1, src, sizeof src) == 0);
    CHECK(state[0] == 0xe1 && state[33] == 0xe1);
    SHGetSettings(compact + 1, mask);
    memcpy(&value, compact + 1, 4);
    CHECK(value == 0x4801 && compact[0] == 0x7c && compact[5] == 0x7c);

    CHECK(folder_names(shell, shlwapi, reg, advanced) == 0);

    WCHAR policies[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer";
    CHECK(SHInitRestricted(NULL, L"Policy"));
    CHECK(!SHInitRestricted(NULL, L"invalid"));
    value = 0x404;
    CHECK(RegSetKeyValueW(HKEY_CURRENT_USER, policies, L"NoDrives", REG_DWORD, &value, 4) == 0);
    CHECK(SHRestricted(0x100) == 0x404 && policy_storage(0x100) == 0x404);
    CHECK(!SHRestricted(0x12345678));

    const WCHAR *root = L"Software\\ShellSettingsTestPolicy";
    const WCHAR *sub = L"Example";
    const WCHAR *name = L"Number";
    value = 19;
    CHECK(RegSetKeyValueW(HKEY_CURRENT_USER, L"Software\\ShellSettingsTestPolicy\\Example", name, REG_DWORD,
                          &value, 4) == 0);
    CHECK(SHGetRestriction(root, sub, name) == 19);
    BYTE table[30] = {0};
    BYTE cache[6] = {0x6a, 255, 255, 255, 255, 0x6a};
    table[1] = 3;
    memcpy(table + 9, &sub, 8);
    memcpy(table + 17, &name, 8);
    CHECK(!SHRestrictionLookup(4, root, table + 1, cache + 1));
    CHECK(SHRestrictionLookup(3, root, table + 1, cache + 1) == 19);
    CHECK(cache[1] == 19 && cache[0] == 0x6a && cache[5] == 0x6a);
    cache[1] = 42;
    CHECK(SHRestrictionLookup(3, root, table + 1, cache + 1) == 42);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE reg = LoadLibraryA("advapi32.dll");
    CHECK(reg != NULL);
    GET(reg, LSTATUS, RegCreateKeyExW, HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES,
        PHKEY, LPDWORD);
    GET(reg, LSTATUS, RegOverridePredefKey, HKEY, HKEY);
    GET(reg, LSTATUS, RegDeleteTreeW, HKEY, LPCWSTR);
    GET(reg, LSTATUS, RegCloseKey, HKEY);
    HKEY test = NULL;
    DWORD disposition = 0;
    const WCHAR *key = L"Software\\ShellSettingsVolatileProbe";
    CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, key, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &test,
                          &disposition) == 0);
    if (disposition != REG_CREATED_NEW_KEY) {
        RegCloseKey(test);
        CHECK(disposition == REG_CREATED_NEW_KEY);
    }
    LSTATUS rc = RegOverridePredefKey(HKEY_CURRENT_USER, test);
    int fail = rc ? 1 : exercise(reg);
    if (!rc)
        CHECK(RegOverridePredefKey(HKEY_CURRENT_USER, NULL) == 0);
    CHECK(RegCloseKey(test) == 0);
    CHECK(RegDeleteTreeW(HKEY_CURRENT_USER, key) == 0);
    CHECK(rc == 0);
    if (fail)
        return fail;
    puts("shellsettings OK");
    puts("PASS shellsettings");
    return 0;
}
