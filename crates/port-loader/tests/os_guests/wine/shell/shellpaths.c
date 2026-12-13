// Standalone Win64 ABI probe. Include crates/port-loader/tests/os_guests for check.h.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#ifndef SHGNLI_NOUNIQUE
#define SHGNLI_NOUNIQUE 0x0004u
#endif
#include <stddef.h>

_Static_assert(sizeof(SHFILEOPSTRUCTW) == 56, "Win64 file operation size");
_Static_assert(offsetof(SHFILEOPSTRUCTA, hNameMappings) == 40, "Win64 mapping slot");
_Static_assert(sizeof(SHNAMEMAPPINGW) == 24, "Win64 mapping item size");
_Static_assert(sizeof(SHFOLDERCUSTOMSETTINGS) == 104, "Win64 folder settings size");
_Static_assert(offsetof(SHFOLDERCUSTOMSETTINGS, iIconIndex) == 84, "Win64 icon index offset");

#define BIND(ret, symbol, ...)                                                 \
    ret(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(shell, #symbol); \
    CHECK(symbol != NULL)
#define BY_ORD(ret, symbol, slot, ...)                                                        \
    ret(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(slot)); \
    CHECK(symbol != NULL);                                                                    \
    CHECK(GetProcAddress(shell, #symbol) == NULL)
#define ORD(symbol, slot) CHECK((void *)symbol == (void *)GetProcAddress(shell, MAKEINTRESOURCEA(slot)))

int main(void) {
    HMODULE shell = LoadLibraryA("shell32.dll");
    CHECK(shell != NULL);
    BIND(int, SHFileOperationW, LPSHFILEOPSTRUCTW);
    BIND(int, SHFileOperationA, LPSHFILEOPSTRUCTA);
    BIND(void, SHFreeNameMappings, HANDLE);
    BIND(void, PathQualify, PWSTR);
    BIND(BOOL, PathResolve, PWSTR, PCWSTR const *, UINT);
    BIND(DWORD, CheckEscapesW, PWSTR, DWORD);
    BIND(DWORD, CheckEscapesA, PSTR, DWORD);
    BIND(int, DriveType, int);
    BIND(int, RealDriveType, int, BOOL);
    BIND(int, IsNetDrive, int);
    BIND(void, PathGetShortPath, PWSTR);
    BIND(BOOL, Win32DeleteFile, PCWSTR);
    BIND(BOOL, SHValidateUNC, HWND, PWSTR, UINT);
    BIND(BOOL, SHGetNewLinkInfoA, PCSTR, PCSTR, PSTR, BOOL *, UINT);
    BIND(BOOL, SHGetNewLinkInfoW, PCWSTR, PCWSTR, PWSTR, BOOL *, UINT);
    BIND(HRESULT, SHPathPrepareForWriteW, HWND, void *, PCWSTR, DWORD);
    BIND(DWORD, SheGetDirW, DWORD, PWSTR);
    BIND(DWORD, SheGetDirA, DWORD, PSTR);
    BIND(DWORD, SheChangeDirW, PWSTR);
    BIND(DWORD, SheChangeDirA, PSTR);
    BIND(HRESULT, SHGetSetFolderCustomSettings, LPSHFOLDERCUSTOMSETTINGS, PCWSTR, DWORD);
    BIND(HINSTANCE, FindExecutableA, PCSTR, PCSTR, PSTR);
    BIND(HINSTANCE, FindExecutableW, PCWSTR, PCWSTR, PWSTR);
    BIND(HRESULT, SHEvaluateSystemCommandTemplate, PCWSTR, PWSTR *, PWSTR *, PWSTR *);
    BY_ORD(BOOL, ParseField, 58, PCWSTR, DWORD, PWSTR, DWORD);
    BY_ORD(BOOL, Win32CreateDirectory, 93, PCWSTR, void *);
    BY_ORD(BOOL, Win32RemoveDirectory, 94, PCWSTR);
    BY_ORD(LONG, PathProcessCommand, 653, PCWSTR, PWSTR, int, DWORD);
    ORD(PathQualify, 49);
    ORD(PathResolve, 51);
    ORD(DriveType, 64);
    ORD(IsNetDrive, 66);
    ORD(PathGetShortPath, 92);
    ORD(Win32DeleteFile, 164);
    ORD(SHValidateUNC, 173);
    ORD(SHGetNewLinkInfoA, 179);
    ORD(SHGetNewLinkInfoW, 180);
    ORD(RealDriveType, 524);
    ORD(SHGetSetFolderCustomSettings, 709);
    BOOL(WINAPI * link_alias)(PCSTR, PCSTR, PSTR, BOOL *, UINT) =
        (void *)GetProcAddress(shell, "SHGetNewLinkInfo");
    CHECK(link_alias != NULL);
    CHECK(link_alias == SHGetNewLinkInfoA);

    BYTE packed[2 * MAX_PATH + 2];
    memset(packed, 0x5a, sizeof(packed));
    PWSTR path = (PWSTR)(packed + 1);
    memcpy(path, L"C:\\a\\..\\b\\tool.txt", sizeof(L"C:\\a\\..\\b\\tool.txt"));
    PathQualify(path);
    CHECK(memcmp(path, L"C:\\b\\tool.txt", sizeof(L"C:\\b\\tool.txt")) == 0);
    CHECK(PathResolve(path, NULL, 0));
    CHECK(memcmp(path, L"C:\\b\\tool.txt", sizeof(L"C:\\b\\tool.txt")) == 0);
    CHECK(!SHValidateUNC(NULL, path, 2));
    memcpy(path, L"bare", sizeof(L"bare"));
    SetLastError(0);
    CHECK(!PathResolve(path, NULL, 0) && GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(memcmp(path, L"bare", sizeof(L"bare")) == 0);

    memcpy(path, L"a,b", sizeof(L"a,b"));
    CHECK(CheckEscapesW(path, 5) == 3);
    CHECK(memcmp(path, L"a,b", sizeof(L"a,b")) == 0);
    CHECK(CheckEscapesW(path, 6) == 5);
    CHECK(memcmp(path, L"\"a,b\"", sizeof(L"\"a,b\"")) == 0);
    CHECK(packed[0] == 0x5a && packed[sizeof(packed) - 1] == 0x5a);

    char text[7] = "a b";
    text[6] = 'X';
    CHECK(CheckEscapesA(text, 6) == 5);
    CHECK(strcmp(text, "\"a b\"") == 0 && text[6] == 'X');

    CHECK(DriveType(2) == DRIVE_FIXED);
    CHECK(RealDriveType(2, FALSE) == DriveType(2));
    CHECK(!IsNetDrive(2));
    CHECK(DriveType(-1) == DRIVE_NO_ROOT_DIR);
    WCHAR cwd[MAX_PATH];
    CHAR cwd_a[MAX_PATH], dir_a[MAX_PATH];
    CHECK(GetCurrentDirectoryW(MAX_PATH, cwd) > 0);
    CHECK(GetCurrentDirectoryA(MAX_PATH, cwd_a) > 0);
    CHECK(SheGetDirW(0, path) == 0);
    CHECK(memcmp(path, cwd, (wcslen(cwd) + 1) * sizeof(WCHAR)) == 0);
    CHECK(SheGetDirA(0, dir_a) == 0 && strcmp(dir_a, cwd_a) == 0);
    CHECK(SheGetDirA(27, dir_a) == ERROR_INVALID_DRIVE);
    CHECK(SheChangeDirW(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(SheChangeDirA(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(SHPathPrepareForWriteW(NULL, NULL, NULL, 1) == E_INVALIDARG);

    BOOL copy = TRUE;
    CHECK(!SHGetNewLinkInfoW(L"", cwd, path, &copy, 0));
    CHECK(!copy);
    copy = TRUE;
    CHECK(!SHGetNewLinkInfoA("", cwd_a, dir_a, &copy, 0));
    CHECK(!copy);
    CHAR exe[MAX_PATH], link_a[MAX_PATH], link_b[MAX_PATH];
    DWORD length = GetModuleFileNameA(NULL, exe, MAX_PATH);
    CHECK(length > 0 && length < MAX_PATH);
    CHECK(link_alias(exe, cwd_a, link_a, &copy, SHGNLI_NOUNIQUE));
    CHECK(!copy);
    CHECK(SHGetNewLinkInfoA(exe, cwd_a, link_b, &copy, SHGNLI_NOUNIQUE));
    CHECK(!copy && strcmp(link_a, link_b) == 0);
    CHECK(strstr(link_a, ".lnk") != NULL);
    CHECK(!Win32CreateDirectory(NULL, NULL));
    CHECK(!Win32RemoveDirectory(NULL));
    CHECK(ParseField(L" key = first, second ,third", 2, path, MAX_PATH));
    CHECK(memcmp(path, L"second", sizeof(L"second")) == 0);
    const WCHAR line[] = L"\"a b.exe\" /verb";
    CHECK(PathProcessCommand(line, NULL, 0, 0x23) == (LONG)wcslen(line) + 1);
    CHECK(PathProcessCommand(line, path, MAX_PATH, 0x23) == (LONG)wcslen(line));
    CHECK(memcmp(path, line, sizeof(line)) == 0);
    CHECK((UINT_PTR)FindExecutableW(NULL, NULL, path) == 2);
    CHECK(memcmp(path, L"", sizeof(L"")) == 0);
    CHECK((UINT_PTR)FindExecutableA(NULL, NULL, dir_a) == 2 && dir_a[0] == 0);
    PWSTR app = path, command = path, args = path;
    CHECK(FAILED(SHEvaluateSystemCommandTemplate(L"%PATH%\\absent.exe %1", &app, &command, &args)));
    CHECK(!app && !command && !args);
    CHECK(packed[0] == 0x5a && packed[sizeof(packed) - 1] == 0x5a);
    SHFOLDERCUSTOMSETTINGS folder = {0};
    CHECK(FAILED(SHGetSetFolderCustomSettings(NULL, cwd, FCS_READ)));
    CHECK(SHGetSetFolderCustomSettings(&folder, cwd, FCS_READ) == E_INVALIDARG);
    SHFILEOPSTRUCTW operation = {0};
    BYTE unaligned[sizeof operation + 2];
    memset(unaligned, 0x7a, sizeof unaligned);
    operation.wFunc = FO_COPY;
    operation.fFlags = FOF_RENAMEONCOLLISION | FOF_WANTMAPPINGHANDLE;
    operation.pFrom = L"*.invalid\0";
    operation.pTo = L"out.invalid\0";
    operation.hNameMappings = (HANDLE)(UINT_PTR)42;
    memcpy(unaligned + 1, &operation, sizeof operation);
    CHECK(SHFileOperationW((void *)(unaligned + 1)) == ERROR_NOT_SUPPORTED);
    memcpy(&operation, unaligned + 1, sizeof operation);
    CHECK(operation.fAnyOperationsAborted && operation.hNameMappings == NULL);
    CHECK(unaligned[0] == 0x7a && unaligned[sizeof operation + 1] == 0x7a);
    SHFILEOPSTRUCTA ansi_op = {0};
    ansi_op.wFunc = FO_COPY;
    ansi_op.fFlags = FOF_RENAMEONCOLLISION | FOF_WANTMAPPINGHANDLE | FOF_MULTIDESTFILES;
    ansi_op.pFrom = "alpha.invalid\0beta.invalid\0";
    ansi_op.pTo = "out.invalid\0";
    ansi_op.hNameMappings = (HANDLE)(UINT_PTR)42;
    CHECK(SHFileOperationA(&ansi_op) == 0x72); /* DE_MANYSRC1DEST */
    CHECK(ansi_op.fAnyOperationsAborted && ansi_op.hNameMappings == NULL);
    SHFreeNameMappings(NULL);
    HMODULE controls = LoadLibraryA("comctl32.dll");
    CHECK(controls != NULL);
    HANDLE(WINAPI * create_array)(int, int) = (void *)GetProcAddress(controls, "DSA_Create");
    BOOL(WINAPI * destroy_array)(HANDLE) = (void *)GetProcAddress(controls, "DSA_Destroy");
    CHECK(create_array != NULL && destroy_array != NULL);
    HANDLE other_array = create_array(sizeof(SHNAMEMAPPINGW), 1);
    CHECK(other_array != NULL);
    SHFreeNameMappings(other_array);
    CHECK(destroy_array(other_array));
    puts("shellpaths OK");
    puts("PASS shellpaths");
    return 0;
}
