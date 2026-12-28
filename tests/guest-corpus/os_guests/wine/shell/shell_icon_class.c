// A temporary file association in the isolated guest registry. No host
// settings, files, or shell extensions are opened.
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#define BIND(m, t, n, ...)                                     \
    t(WINAPI *n)(__VA_ARGS__) = (void *)GetProcAddress(m, #n); \
    CHECK(n)
#define NAME L"PortProbe.ShellIcon.c4e20da1"
#define EXT L".probe-c4e20da1"
#define DLL L"C:\\Windows\\System32\\shell32.dll"

// A literal registry path preserves the registrant's spelling. The shell's
// fallback path uses the system directory returned by this Windows guest.
static int system_icon_path(PCWSTR actual) {
    WCHAR expected[MAX_PATH];
    static const WCHAR leaf[] = L"\\shell32.dll";
    UINT n = GetSystemDirectoryW(expected, MAX_PATH);
    if (!n || n + sizeof(leaf) / 2 > MAX_PATH)
        return 0;
    memcpy(expected + n, leaf, sizeof(leaf));
    return wcscmp(actual, expected) == 0;
}

#define SAMPLE L"C:\\NoSuchIconProbe" EXT
#define FLAGS (SHGFI_USEFILEATTRIBUTES | SHGFI_ICONLOCATION)
static LONG(WINAPI *setvalue)(HKEY, PCWSTR, DWORD, DWORD, const BYTE *, DWORD);

static int icon_source(HKEY key, PCWSTR value) {
    return setvalue(key, L"", 0, REG_SZ, (const BYTE *)value, (DWORD)(wcslen(value) + 1) * 2) ==
           ERROR_SUCCESS;
}

static int exercise(HMODULE shell, HKEY key) {
    HMODULE common = LoadLibraryW(L"comctl32.dll"), user = LoadLibraryW(L"user32.dll");
    CHECK(common && user);
    BIND(shell, HICON, ExtractAssociatedIconExW, HINSTANCE, PWSTR, WORD *, WORD *);
    BIND(shell, HICON, ExtractAssociatedIconA, HINSTANCE, PSTR, WORD *);
    BIND(shell, DWORD_PTR, SHGetFileInfoW, PCWSTR, DWORD, SHFILEINFOW *, UINT, UINT);
    BIND(shell, DWORD_PTR, SHGetFileInfoA, PCSTR, DWORD, SHFILEINFOA *, UINT, UINT);
    BIND(shell, int, Shell_GetCachedImageIndexW, PCWSTR, int, UINT);
    BIND(shell, void, SHChangeNotify, LONG, UINT, const void *, const void *);
    BIND(shell, BOOL, Shell_GetImageLists, HIMAGELIST *, HIMAGELIST *);
    BIND(common, int, ImageList_GetImageCount, HIMAGELIST);
    BIND(user, BOOL, DestroyIcon, HICON);
    HIMAGELIST list = NULL, after = NULL;
    CHECK(Shell_GetImageLists(&list, NULL) && list);
    int baseline = ImageList_GetImageCount(list);
    CHECK(baseline >= 2);
    CHECK(icon_source(key, L"\"" DLL L"\", -8240"));
    WCHAR path[MAX_PATH] = SAMPLE;
    WORD group = 0, id = 0;
    HICON icon = ExtractAssociatedIconExW(NULL, path, &group, &id);
    CHECK(icon && id == 8240 && group > 0 && !wcscmp(path, DLL));
    CHECK(DestroyIcon(icon));
    char patha[MAX_PATH] = "C:\\NoSuchIconProbe.probe-c4e20da1";
    WORD ansi_index = 0;
    icon = ExtractAssociatedIconA(NULL, patha, &ansi_index);
    CHECK(icon && ansi_index == group && !strcmp(patha, "C:\\Windows\\System32\\shell32.dll"));
    CHECK(DestroyIcon(icon));

    SHFILEINFOW details = {0};
    CHECK(SHGetFileInfoW(SAMPLE, FILE_ATTRIBUTE_NORMAL, &details, sizeof(details), FLAGS) == 1);
    CHECK(details.iIcon == -8240 && !wcscmp(details.szDisplayName, DLL));
    SHFILEINFOA ansi = {0};
    CHECK(SHGetFileInfoA("C:\\NoSuchIconProbe.probe-c4e20da1", FILE_ATTRIBUTE_NORMAL, &ansi, sizeof(ansi),
                         FLAGS) == 1);
    CHECK(ansi.iIcon == -8240 && !strcmp(ansi.szDisplayName, patha));
    UINT flags = SHGFI_USEFILEATTRIBUTES | SHGFI_SYSICONINDEX | SHGFI_ICON;
    IUnknown *ref =
        (IUnknown *)SHGetFileInfoW(SAMPLE, FILE_ATTRIBUTE_NORMAL, &details, sizeof(details), flags);
    CHECK(ref == (IUnknown *)list && details.hIcon);
    CHECK(details.iIcon == Shell_GetCachedImageIndexW(DLL, -8240, 0));
    CHECK(details.iIcon >= baseline && ImageList_GetImageCount(list) > baseline);
    CHECK(DestroyIcon(details.hIcon));

    CHECK(icon_source(key, L"\"" DLL L"\", -4"));
    SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, NULL, NULL);
    CHECK(Shell_GetImageLists(&after, NULL) && after == list);
    CHECK(ImageList_GetImageCount(list) == baseline);
    CHECK(ref->lpVtbl->Release(ref) >= 1);
    CHECK(SHGetFileInfoW(SAMPLE, FILE_ATTRIBUTE_NORMAL, &details, sizeof(details), FLAGS) == 1);
    CHECK(details.iIcon == -4 && !wcscmp(details.szDisplayName, DLL));

    // A virtual file query must not open the target to resolve its own %1.
    CHECK(icon_source(key, L"\"%1\""));
    CHECK(SHGetFileInfoW(SAMPLE, FILE_ATTRIBUTE_NORMAL, &details, sizeof(details), FLAGS) == 1);
    CHECK(details.iIcon == 0);
    CHECK(system_icon_path(details.szDisplayName));
    CHECK(FreeLibrary(common) && FreeLibrary(user));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE s = LoadLibraryW(L"shell32.dll"), a = LoadLibraryW(L"advapi32.dll");
    CHECK(s && a);
    BIND(a, LONG, RegCreateKeyExW, HKEY, PCWSTR, DWORD, PWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
    BIND(a, LONG, RegDeleteKeyW, HKEY, PCWSTR);
    BIND(a, LONG, RegCloseKey, HKEY);
    setvalue = (void *)GetProcAddress(a, "RegSetValueExW");
    CHECK(setvalue);
    const WCHAR *keys[] = {EXT, NAME, NAME L"\\DefaultIcon"};
    HKEY handles[3] = {0, 0, 0};
    DWORD disposition[3] = {0, 0, 0};
    int failure = 0;
    for (int i = 0; i < 3; i++) {
        if (RegCreateKeyExW(HKEY_CLASSES_ROOT, keys[i], 0, NULL, REG_OPTION_VOLATILE, KEY_READ | KEY_WRITE,
                            NULL, &handles[i], &disposition[i]) ||
            disposition[i] != REG_CREATED_NEW_KEY) {
            failure = 2;
            break;
        }
    }
    if (!failure && !icon_source(handles[0], NAME))
        failure = 3;
    if (!failure)
        failure = exercise(s, handles[2]);
    for (int i = 2; i >= 0; i--) {
        if (handles[i] && RegCloseKey(handles[i]))
            failure = 4;
        if (disposition[i] == REG_CREATED_NEW_KEY && RegDeleteKeyW(HKEY_CLASSES_ROOT, keys[i]))
            failure = 5;
    }
    if (failure)
        fprintf(stderr, "association setup/test/cleanup failure %d\n", failure);
    CHECK(!failure);
    puts("shell_icon_class ok");
    puts("PASS shell_icon_class");
    return 0;
}
