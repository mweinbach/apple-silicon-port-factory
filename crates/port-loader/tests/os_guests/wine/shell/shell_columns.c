// Check only local, synthetic PIDLs. No filesystem or UI changes.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <shlobj.h>
#include <shlwapi.h>
#include <oleauto.h>
#include <stddef.h>

_Static_assert(sizeof(PERSIST_FOLDER_TARGET_INFO) == 1056, "Win64 target");
_Static_assert(offsetof(PERSIST_FOLDER_TARGET_INFO, szNetworkProvider) == 528, "provider");
_Static_assert(offsetof(PERSIST_FOLDER_TARGET_INFO, csidl) == 1052, "CSIDL");
static const GUID persist3 = {0xcef04fdf, 0xfe72, 0x11d2, {0x87, 0xa5, 0, 0xc0, 0x4f, 0x68, 0x37, 0xcf}};

static const GUID folder2 = {0x93f2f68c, 0x1d1b, 0x11d3, {0xa3, 0x0e, 0, 0xc0, 0x4f, 0x79, 0xab, 0xd1}};
static const GUID info_iid = {0x00021500, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

// The C view of IQueryInfo in some headers omits IUnknown. Use a complete
// vtable so all COM calls, including Release, run through the guest bridge.
struct Info;
struct InfoVtbl {
    void *qi, *add;
    ULONG(WINAPI *release)(struct Info *);
    void *tip;
    HRESULT(WINAPI *flags)(struct Info *, DWORD *);
};
struct Info {
    const struct InfoVtbl *vt;
    ULONG refs;
    DWORD flags;
};
static ULONG WINAPI drop_info(struct Info *info) {
    return --info->refs;
}
static HRESULT WINAPI read_flags(struct Info *info, DWORD *out) {
    *out = info->flags;
    return S_OK;
}
static const struct InfoVtbl info_vt = {NULL, NULL, drop_info, NULL, read_flags};
static struct Info info = {&info_vt, 1, 2};
static PCUITEMID_CHILD expected;
static HRESULT WINAPI get_info(IShellFolder *self, HWND owner, UINT count, PCUITEMID_CHILD_ARRAY items,
                               REFIID iid, UINT *reserved, void **out) {
    if (!self || owner || count != 1 || !items || items[0] != expected || !iid ||
        memcmp(iid, &info_iid, sizeof(*iid)) || reserved || !out)
        return E_INVALIDARG;
    ++info.refs;
    *out = &info;
    return S_OK;
}
static IShellFolderVtbl info_folder_vt = {.GetUIObjectOf = get_info};

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE shl = LoadLibraryW(L"shlwapi.dll");
    HMODULE oleaut = LoadLibraryW(L"oleaut32.dll");
    CHECK(shell && shl && oleaut);
    PIDLIST_ABSOLUTE(WINAPI * simple)(LPCWSTR) = (void *)GetProcAddress(shell, "SHSimpleIDListFromPath");
    __typeof__(&SHBindToParent) bind = (void *)GetProcAddress(shell, "SHBindToParent");
    __typeof__(&ILFree) free_id = (void *)GetProcAddress(shell, "ILFree");
    __typeof__(&StrRetToBufW) strbuf = (void *)GetProcAddress(shl, "StrRetToBufW");
    __typeof__(&VariantClear) clear = (void *)GetProcAddress(oleaut, "VariantClear");
    BOOL(WINAPI * name)(PCIDLIST_ABSOLUTE, LPWSTR) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(15));
    BOOL(WINAPI * name_ex)(IShellFolder *, PCIDLIST_ABSOLUTE, LPWSTR, DWORD) =
        (void *)GetProcAddress(shell, MAKEINTRESOURCEA(186));
    HRESULT(WINAPI * expandable)(IShellFolder *, PCUITEMID_CHILD) =
        (void *)GetProcAddress(shl, MAKEINTRESOURCEA(195));
    CHECK(simple && bind && free_id && strbuf && clear && name && name_ex && expandable);
    CHECK(!GetProcAddress(shell, "ILGetDisplayName") && !GetProcAddress(shell, "ILGetDisplayNameEx"));
    CHECK(!GetProcAddress(shl, "SHIsExpandableFolder") && !GetProcAddress(shl, "#195"));
    PIDLIST_ABSOLUTE list = simple(L"C:\\columns\\selection.txt");
    WCHAR text[MAX_PATH];
    CHECK(list && name(list, text) && !wcscmp(text, L"C:\\columns\\selection.txt"));
    CHECK(name_ex(NULL, list, text, 2) && !wcscmp(text, L"selection.txt"));
    IShellFolder2 *folder = NULL;
    CHECK(bind(list, &folder2, (void **)&folder, &expected) == S_OK && folder && expected);
    ULONG sort = 42, display = 42;
    CHECK(IShellFolder2_GetDefaultColumn(folder, 0, &sort, &display) == S_OK);
    CHECK(sort == 0 && display == 0);
    SHCOLSTATEF state;
    CHECK(IShellFolder2_GetDefaultColumnState(folder, 3, &state) == S_OK && state == 0x13);
    CHECK(IShellFolder2_GetDefaultColumnState(folder, 5, &state) == E_INVALIDARG);
    BYTE guarded[sizeof(SHELLDETAILS) + 2];
    memset(guarded, 0xe5, sizeof(guarded));
    CHECK(IShellFolder2_GetDetailsOf(folder, expected, 0, (SHELLDETAILS *)(guarded + 1)) == S_OK);
    SHELLDETAILS details;
    memcpy(&details, guarded + 1, sizeof(details));
    CHECK(details.fmt == 1 && details.cxChar == 15);
    CHECK(guarded[0] == 0xe5 && guarded[sizeof(guarded) - 1] == 0xe5);
    CHECK(strbuf(&details.str, expected, text, MAX_PATH) == S_OK && !wcscmp(text, L"selection.txt"));
    SHCOLUMNID key;
    CHECK(IShellFolder2_MapColumnToSCID(folder, 0, &key) == S_OK && key.pid == 10);
    VARIANT value;
    CHECK(IShellFolder2_GetDetailsEx(folder, expected, &key, &value) == S_OK);
    CHECK(V_VT(&value) == VT_BSTR && !wcscmp(V_BSTR(&value), L"selection.txt"));
    CHECK(clear(&value) == S_OK);
    IShellFolder guest = {&info_folder_vt};
    CHECK(expandable(&guest, expected) == S_OK && info.refs == 1);
    info.flags = 0;
    CHECK(expandable(&guest, expected) == S_FALSE && info.refs == 1);
    CHECK(expandable((IShellFolder *)folder, expected) == S_FALSE);
    IPersistFolder3 *persist = NULL;
    CHECK(IShellFolder2_QueryInterface(folder, &persist3, (void **)&persist) == S_OK && persist);
    PIDLIST_ABSOLUTE location = NULL;
    CHECK(IPersistFolder3_GetCurFolder(persist, &location) == S_OK && location);
    PERSIST_FOLDER_TARGET_INFO target = {.szTargetParsingName = L"C:\\Redirected\\Target",
                                         .dwAttributes = FILE_ATTRIBUTE_DIRECTORY,
                                         .csidl = -1};
    CHECK(IPersistFolder3_InitializeEx(persist, NULL, location, &target) == S_OK);
    target.szNetworkProvider[0] = 'X';
    CHECK(IPersistFolder3_InitializeEx(persist, NULL, location, &target) ==
          HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED));
    BYTE bytes[sizeof(target) + 2];
    memset(bytes, 0x5b, sizeof(bytes));
    CHECK(IPersistFolder3_GetFolderTargetInfo(persist, (PERSIST_FOLDER_TARGET_INFO *)(bytes + 1)) == S_OK);
    CHECK(bytes[0] == 0x5b && bytes[sizeof(bytes) - 1] == 0x5b);
    memcpy(&target, bytes + 1, sizeof(target));
    CHECK(target.pidlTargetFolder && target.csidl == -1 && target.dwAttributes == FILE_ATTRIBUTE_DIRECTORY);
    CHECK(!target.szNetworkProvider[0] && !wcscmp(target.szTargetParsingName, L"C:\\Redirected\\Target"));
    CHECK(name(target.pidlTargetFolder, text) && !wcscmp(text, L"C:\\Redirected\\Target"));
    free_id(target.pidlTargetFolder);
    STRRET redirected;
    CHECK(IShellFolder2_GetDisplayNameOf(folder, expected, SHGDN_FORPARSING, &redirected) == S_OK);
    CHECK(strbuf(&redirected, expected, text, MAX_PATH) == S_OK &&
          !wcscmp(text, L"C:\\Redirected\\Target\\selection.txt"));
    PIDLIST_ABSOLUTE unchanged = NULL;
    CHECK(IPersistFolder3_GetCurFolder(persist, &unchanged) == S_OK && unchanged);
    CHECK(name(unchanged, text) && !wcscmp(text, L"C:\\columns"));
    free_id(unchanged);
    CHECK(IPersistFolder3_InitializeEx(persist, NULL, location, NULL) == S_OK);
    CHECK(IPersistFolder3_GetFolderTargetInfo(persist, &target) == E_FAIL && !target.pidlTargetFolder);
    free_id(location);
    CHECK(IPersistFolder3_Release(persist) == 1);
    CHECK(IShellFolder2_Release(folder) == 0);
    free_id(list);
    CHECK(FreeLibrary(oleaut) && FreeLibrary(shl) && FreeLibrary(shell));
    puts("shell_columns OK");
    puts("PASS shell_columns");
    return 0;
}
