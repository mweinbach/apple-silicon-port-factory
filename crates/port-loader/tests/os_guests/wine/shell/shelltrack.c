// Synthetic IPersistFolder3 targets in a volatile HKCU fixture.
// No CREATE flags, filesystem writes, real user keys or COM activation.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <shlobj.h>
#include <stddef.h>

_Static_assert(sizeof(PERSIST_FOLDER_TARGET_INFO) == 1056, "Target Win64 size");
_Static_assert(offsetof(PERSIST_FOLDER_TARGET_INFO, csidl) == 1052, "Target CSIDL offset");
static const GUID folder2 = {0x93f2f68c, 0x1d1b, 0x11d3, {0xa3, 0x0e, 0, 0xc0, 0x4f, 0x79, 0xab, 0xd1}};
static const GUID persist3 = {0xcef04fdf, 0xfe72, 0x11d2, {0x87, 0xa5, 0, 0xc0, 0x4f, 0x68, 0x37, 0xcf}};
static const WCHAR roots[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
static const WCHAR first[] = L"C:\\Windows\\ShellTrackFirst";
static const WCHAR second[] = L"C:\\Windows\\ShellTrackSecond";

#define GET(module, sym)                                            \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(module, #sym); \
    CHECK(p##sym != NULL)

static int exercise(HMODULE reg) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(shell != NULL);
    GET(reg, RegSetKeyValueW);
    GET(shell, SHBindToParent);
    GET(shell, ILFree);
    GET(shell, SHGetPathFromIDListW);
    PIDLIST_ABSOLUTE(WINAPI * simple)(LPCWSTR) = (void *)GetProcAddress(shell, "SHSimpleIDListFromPath");
    CHECK(simple != NULL);
    PIDLIST_ABSOLUTE item = simple(L"C:\\Aliases\\item.txt");
    CHECK(item != NULL);
    IShellFolder2 *folder = NULL;
    PCUITEMID_CHILD child = NULL;
    CHECK(pSHBindToParent(item, &folder2, (void **)&folder, &child) == S_OK && folder && child);
    IPersistFolder3 *persist = NULL;
    CHECK(IShellFolder2_QueryInterface(folder, &persist3, (void **)&persist) == S_OK && persist);
    PIDLIST_ABSOLUTE identity = NULL;
    CHECK(IPersistFolder3_GetCurFolder(persist, &identity) == S_OK && identity);
    WCHAR path[MAX_PATH];
    CHECK(pSHGetPathFromIDListW(identity, path) && !wcscmp(path, L"C:\\Aliases"));

    for (int tracked = 0; tracked < 2; ++tracked) {
        CHECK(pRegSetKeyValueW(HKEY_CURRENT_USER, roots, L"Personal", REG_SZ, first, sizeof first) == 0);
        int csidl = 5 | (tracked ? 0x4000 : 0);
        PERSIST_FOLDER_TARGET_INFO target = {.csidl = csidl, .dwAttributes = FILE_ATTRIBUTE_DIRECTORY};
        CHECK(IPersistFolder3_InitializeEx(persist, NULL, identity, &target) == S_OK);
        for (int changed = 0; changed < 2; ++changed) {
            if (changed)
                CHECK(pRegSetKeyValueW(HKEY_CURRENT_USER, roots, L"Personal", REG_SZ, second,
                                       sizeof second) == 0);
            const WCHAR *expected = tracked && changed ? second : first;
            BYTE bytes[sizeof(target) + 2];
            memset(bytes, 0x5b, sizeof bytes);
            CHECK(IPersistFolder3_GetFolderTargetInfo(persist, (PERSIST_FOLDER_TARGET_INFO *)(bytes + 1)) ==
                  S_OK);
            CHECK(bytes[0] == 0x5b && bytes[sizeof bytes - 1] == 0x5b);
            memcpy(&target, bytes + 1, sizeof target);
            CHECK(target.csidl == csidl && target.dwAttributes == FILE_ATTRIBUTE_DIRECTORY);
            CHECK(!wcscmp(target.szTargetParsingName, expected));
            CHECK(target.pidlTargetFolder && pSHGetPathFromIDListW(target.pidlTargetFolder, path));
            CHECK(!wcscmp(path, expected));
            pILFree(target.pidlTargetFolder);
        }
        PIDLIST_ABSOLUTE still = NULL;
        CHECK(IPersistFolder3_GetCurFolder(persist, &still) == S_OK && still);
        CHECK(pSHGetPathFromIDListW(still, path) && !wcscmp(path, L"C:\\Aliases"));
        pILFree(still);
    }
    pILFree(identity);
    pILFree(item);
    CHECK(IPersistFolder3_Release(persist) == 1);
    CHECK(IShellFolder2_Release(folder) == 0);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE reg = LoadLibraryW(L"advapi32.dll");
    CHECK(reg != NULL);
    GET(reg, RegCreateKeyExW);
    GET(reg, RegOverridePredefKey);
    GET(reg, RegDeleteTreeW);
    GET(reg, RegCloseKey);
    HKEY key = NULL;
    DWORD disposition = 0;
    const WCHAR *fixture = L"Software\\ShellTrackVolatileProbe";
    CHECK(pRegCreateKeyExW(HKEY_CURRENT_USER, fixture, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                           &key, &disposition) == 0);
    if (disposition != REG_CREATED_NEW_KEY) {
        pRegCloseKey(key);
        CHECK(disposition == REG_CREATED_NEW_KEY);
    }
    LSTATUS status = pRegOverridePredefKey(HKEY_CURRENT_USER, key);
    int result = status ? 1 : exercise(reg);
    if (!status)
        CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, NULL) == 0);
    CHECK(pRegCloseKey(key) == 0);
    CHECK(pRegDeleteTreeW(HKEY_CURRENT_USER, fixture) == 0);
    CHECK(status == 0);
    if (result)
        return result;
    puts("shelltrack OK");
    puts("PASS shelltrack");
    return 0;
}
