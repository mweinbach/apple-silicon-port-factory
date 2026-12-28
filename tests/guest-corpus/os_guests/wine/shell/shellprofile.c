// Guest-only TEMP folder. Kernel32 and CRT default link libraries suffice.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#include <stddef.h>

_Static_assert(sizeof(SHFOLDERCUSTOMSETTINGS) == 104, "Win64 settings size");
_Static_assert(offsetof(SHFOLDERCUSTOMSETTINGS, iIconIndex) == 84, "signed icon index");
_Static_assert(offsetof(SHFILEINFOW, szDisplayName) == 16, "icon location offset");

static int exercise(HMODULE shell, PCWSTR dir, PCWSTR ini) {
    HRESULT(WINAPI * custom)(LPSHFOLDERCUSTOMSETTINGS, PCWSTR, DWORD) =
        (void *)GetProcAddress(shell, MAKEINTRESOURCEA(709));
    DWORD_PTR(WINAPI * fileinfo)(PCWSTR, DWORD, SHFILEINFOW *, UINT, UINT) =
        (void *)GetProcAddress(shell, "SHGetFileInfoW");
    CHECK(custom && fileinfo);
    CHECK((void *)custom == (void *)GetProcAddress(shell, "SHGetSetFolderCustomSettings"));

    WCHAR dll[] = L"C:\\Windows\\System32\\shell32.dll";
    SHFOLDERCUSTOMSETTINGS cfg = {0};
    cfg.dwSize = sizeof(cfg);
    cfg.dwMask = FCSM_ICONFILE;
    cfg.pszIconFile = dll;
    cfg.cchIconFile = ARRAYSIZE(dll);
    cfg.iIconIndex = -4;
    CHECK(custom(&cfg, dir, FCS_FORCEWRITE) == S_OK);
    DWORD attrs = GetFileAttributesW(ini);
    DWORD want = FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_HIDDEN;
    CHECK(attrs != INVALID_FILE_ATTRIBUTES && (attrs & want) == want);
    attrs = GetFileAttributesW(dir);
    want = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_SYSTEM;
    CHECK(attrs != INVALID_FILE_ATTRIBUTES && (attrs & want) == want);

    // Conditional write preserves the existing resource, including the sign.
    cfg.iIconIndex = -7;
    CHECK(custom(&cfg, dir, FCS_WRITE) == S_OK);
    WCHAR buf[MAX_PATH] = {0};
    CHECK(GetPrivateProfileStringW(L".ShellClassInfo", L"IconResource", L"", buf, ARRAYSIZE(buf), ini) > 0);
    CHECK(!_wcsicmp(buf, L"C:\\Windows\\System32\\shell32.dll,-4"));
    buf[0] = 0;
    cfg.pszIconFile = buf;
    cfg.cchIconFile = ARRAYSIZE(buf);
    BYTE odd[sizeof(cfg) + 2];
    memset(odd, 0xa5, sizeof(odd));
    memcpy(odd + 1, &cfg, sizeof(cfg));
    CHECK(custom((void *)(odd + 1), dir, FCS_READ) == S_OK);
    memcpy(&cfg, odd + 1, sizeof(cfg));
    CHECK(odd[0] == 0xa5 && odd[sizeof(odd) - 1] == 0xa5);
    CHECK(!_wcsicmp(buf, dll) && cfg.iIconIndex == -4);

    SHFILEINFOW info = {0};
    CHECK(fileinfo(dir, 0, &info, sizeof(info), SHGFI_ICONLOCATION) != 0);
    CHECK(info.iIcon == -4 && !_wcsicmp(info.szDisplayName, dll));

    // -4 is also the stock folder icon. A distinct signed resource must
    // survive lookup, while an attribute-only query should still return -4.
    cfg.pszIconFile = dll;
    cfg.cchIconFile = ARRAYSIZE(dll);
    cfg.iIconIndex = -8240;
    CHECK(custom(&cfg, dir, FCS_FORCEWRITE) == S_OK);
    CHECK(fileinfo(dir, 0, &info, sizeof(info), SHGFI_ICONLOCATION) != 0);
    CHECK(info.iIcon == -8240 && !_wcsicmp(info.szDisplayName, dll));
    CHECK(fileinfo(dir, FILE_ATTRIBUTE_DIRECTORY, &info, sizeof(info),
                   SHGFI_USEFILEATTRIBUTES | SHGFI_ICONLOCATION) != 0);
    CHECK(info.iIcon == -4 && !_wcsicmp(info.szDisplayName, dll));
    cfg.iIconIndex = -4;
    CHECK(custom(&cfg, dir, FCS_FORCEWRITE) == S_OK);
    return 0;
}

static int bytes(PCWSTR name, BYTE *buf, DWORD cap, DWORD *used) {
    HANDLE file =
        CreateFileW(name, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    BOOL read = ReadFile(file, buf, cap, used, NULL);
    CHECK(CloseHandle(file));
    CHECK(read && *used > 0 && *used < cap);
    return 0;
}

// Copy back into the same owned directory. The real source file, including its
// icon setting, must survive intact. The returned name map owns both strings.
static int collision(HMODULE shell, PCWSTR dir, PCWSTR ini, PCWSTR output, BOOL *copied) {
    HMODULE controls = LoadLibraryA("comctl32.dll");
    CHECK(controls != NULL);
    int(WINAPI * operate)(SHFILEOPSTRUCTW *) = (void *)GetProcAddress(shell, "SHFileOperationW");
    void(WINAPI * release)(HANDLE) = (void *)GetProcAddress(shell, "SHFreeNameMappings");
    BOOL(WINAPI * row)(HANDLE, int, void *) = (void *)GetProcAddress(controls, "DSA_GetItem");
    CHECK(operate && release && row);
    CHECK(GetFileAttributesW(output) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND);
    BYTE original[1024], data[1024];
    DWORD count = 0, n = 0;
    CHECK(!bytes(ini, original, sizeof(original), &count));
    WCHAR from[MAX_PATH + 1] = {0}, to[MAX_PATH + 1] = {0};
    wcscpy(from, ini);
    wcscpy(to, dir);
    SHFILEOPSTRUCTW op = {0};
    op.wFunc = FO_COPY;
    op.pFrom = from;
    op.pTo = to;
    op.fFlags =
        FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_RENAMEONCOLLISION | FOF_WANTMAPPINGHANDLE;
    op.fAnyOperationsAborted = TRUE;
    int code = operate(&op);
    *copied = !code;
    SHNAMEMAPPINGW names = {0};
    BOOL valid = op.hNameMappings && row(op.hNameMappings, 0, &names) && names.pszOldPath &&
                 names.pszNewPath && names.cchOldPath == (int)wcslen(ini) &&
                 names.cchNewPath == (int)wcslen(output) && !_wcsicmp(names.pszOldPath, ini) &&
                 !_wcsicmp(names.pszNewPath, output) && !row(op.hNameMappings, 1, &names);
    if (op.hNameMappings)
        release(op.hNameMappings);
    CHECK(!code && !op.fAnyOperationsAborted);
    CHECK(valid);
    CHECK(!bytes(ini, data, sizeof(data), &n));
    CHECK(n == count && !memcmp(data, original, n));
    CHECK(!bytes(output, data, sizeof(data), &n));
    CHECK(n == count && !memcmp(data, original, n));
    return 0;
}

static int local_names(HMODULE shell, PCWSTR dir, PCWSTR ini, PCWSTR file) {
    HMODULE storage = LoadLibraryA("windows.storage.dll");
    CHECK(storage != NULL);
    HRESULT(WINAPI * set_folder)(PCWSTR, PCWSTR, int) = (void *)GetProcAddress(storage, "SHSetLocalizedName");
    HRESULT(WINAPI * set_file)(PCWSTR, PCWSTR, int) = (void *)GetProcAddress(shell, "SHSetLocalizedName");
    HRESULT(WINAPI * get_name)(PCWSTR, PWSTR, UINT, int *) =
        (void *)GetProcAddress(shell, "SHGetLocalizedName");
    HRESULT(WINAPI * remove_name)(PCWSTR) = (void *)GetProcAddress(shell, "SHRemoveLocalizedName");
    CHECK(set_folder && set_file && get_name && remove_name);
    const WCHAR module[] = L"folder-locale.dll";
    CHECK(set_folder(dir, module, 305) == S_OK);
    CHECK(set_file(file, L"item-locale.dll", 104) == S_OK);

    BYTE text[2 * MAX_PATH + 2], id[sizeof(int) + 2];
    memset(text, 0xa5, sizeof(text));
    memset(id, 0xa5, sizeof(id));
    CHECK(get_name(dir, (void *)(text + 1), ARRAYSIZE(module) - 1, (void *)(id + 1)) ==
          HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    CHECK(text[1] == 0xa5 && id[1] == 0xa5);
    CHECK(get_name(dir, (void *)(text + 1), ARRAYSIZE(module), (void *)(id + 1)) == S_OK);
    int number = 0;
    memcpy(&number, id + 1, sizeof(number));
    CHECK(number == 305 && !memcmp(text + 1, module, sizeof(module)));
    CHECK(id[0] == 0xa5 && id[sizeof(id) - 1] == 0xa5);
    CHECK(text[0] == 0xa5 && text[sizeof(module) + 1] == 0xa5);
    WCHAR readback[MAX_PATH];
    CHECK(get_name(file, readback, MAX_PATH, &number) == S_OK);
    CHECK(number == 104 && !wcscmp(readback, L"item-locale.dll"));
    CHECK(remove_name(file) == S_OK);
    CHECK(get_name(file, readback, MAX_PATH, &number) == HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
    CHECK(get_name(dir, readback, MAX_PATH, &number) == S_OK && number == 305);
    CHECK(remove_name(dir) == S_OK);
    CHECK(GetPrivateProfileStringW(L".ShellClassInfo", L"IconResource", L"", readback, MAX_PATH, ini) > 0);
    CHECK(!_wcsicmp(readback, L"C:\\Windows\\System32\\shell32.dll,-4"));
    return 0;
}

static int folder_marks(PCWSTR dir) {
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    CHECK(shlwapi != NULL);
    BOOL(WINAPI * make_w)(PCWSTR) = (void *)GetProcAddress(shlwapi, "PathMakeSystemFolderW");
    BOOL(WINAPI * make_a)(PCSTR) = (void *)GetProcAddress(shlwapi, "PathMakeSystemFolderA");
    BOOL(WINAPI * undo_w)(PCWSTR) = (void *)GetProcAddress(shlwapi, "PathUnmakeSystemFolderW");
    BOOL(WINAPI * undo_a)(PCSTR) = (void *)GetProcAddress(shlwapi, "PathUnmakeSystemFolderA");
    CHECK(make_w && make_a && undo_w && undo_a);
    char name[MAX_PATH + 1];
    CHECK(WideCharToMultiByte(CP_ACP, 0, dir, -1, name + 1, MAX_PATH, NULL, NULL) > 0);
    CHECK(undo_w(dir));
    DWORD attrs = GetFileAttributesW(dir);
    DWORD cleared = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
    CHECK(attrs != INVALID_FILE_ATTRIBUTES && !(attrs & cleared));
    CHECK(make_a(name + 1));
    DWORD marked = GetFileAttributesW(dir);
    CHECK(marked != INVALID_FILE_ATTRIBUTES && (marked & FILE_ATTRIBUTE_DIRECTORY));
    CHECK(marked & (FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_READONLY));
    CHECK(undo_a(name + 1));
    CHECK(GetFileAttributesW(dir) == (marked & ~cleared));
    CHECK(make_w(dir));
    CHECK(GetFileAttributesW(dir) == marked);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE shell = LoadLibraryA("shell32.dll");
    CHECK(shell != NULL);
    WCHAR temp[MAX_PATH], dir[MAX_PATH], ini[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n > 2 && n < MAX_PATH - 30);
    CHECK((temp[0] == 'C' || temp[0] == 'c') && temp[1] == ':' && temp[2] == '\\');
    DWORD seed = GetCurrentProcessId() ^ GetTickCount();
    BOOL created = FALSE;
    for (unsigned i = 0; i < 16 && !created; ++i) {
        // A nonzero suffix only generates a name. CreateDirectoryW claims it.
        UINT suffix = 1 + ((seed + i) & 0x7fffu);
        CHECK(GetTempFileNameW(temp, L"spc", suffix, dir) == suffix);
        created = CreateDirectoryW(dir, NULL);
        if (!created)
            CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
    }
    CHECK(created);
    wcscpy(ini, dir);
    wcscat(ini, L"\\desktop.ini");
    WCHAR output[MAX_PATH];
    wcscpy(output, dir);
    wcscat(output, L"\\desktop (2).ini");
    BOOL copied = FALSE;
    int result = exercise(shell, dir, ini);
    if (!result)
        result = collision(shell, dir, ini, output, &copied);
    if (!result)
        result = local_names(shell, dir, ini, output);
    if (!result)
        result = folder_marks(dir);
    DWORD attrs = GetFileAttributesW(dir);
    BOOL reset = attrs != INVALID_FILE_ATTRIBUTES &&
                 (!(attrs & FILE_ATTRIBUTE_READONLY) || SetFileAttributesW(dir, FILE_ATTRIBUTE_NORMAL));
    BOOL tidied = !copied || DeleteFileW(output);
    BOOL removed = DeleteFileW(ini) || GetLastError() == ERROR_FILE_NOT_FOUND;
    BOOL cleared = RemoveDirectoryW(dir);
    CHECK(reset && tidied && removed && cleared);
    CHECK(!result);
    puts("PASS shellprofile");
    return 0;
}
