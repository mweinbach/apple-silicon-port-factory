// DbgHelp path calls exercised through the Win64 guest bridge. Only private
// fixture files beneath the process's virtual temp folder are created.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, symbol, ...)                                               \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dbg, #symbol); \
    CHECK(symbol != NULL)

typedef BOOL(CALLBACK *NAMECB)(LPCSTR, PVOID);
typedef BOOL(CALLBACK *FILECB)(HANDLE, LPCSTR, PVOID);
struct search {
    int count, bad;
    const char *expected[2];
    HANDLE rejected;
};

static BOOL CALLBACK tree_cb(LPCSTR name, PVOID opaque) {
    struct search *s = opaque;
    if (!s || !name || s->count >= 2)
        return TRUE;
    if (strcmp(name, s->expected[s->count]))
        s->bad = 1;
    return ++s->count == 2;
}

static BOOL CALLBACK symbol_cb(LPCSTR name, PVOID opaque) {
    return !tree_cb(name, opaque);
}

static BOOL CALLBACK debug_cb(HANDLE h, LPCSTR name, PVOID opaque) {
    struct search *s = opaque;
    if (!s || !h)
        return FALSE;
    if (!s->count)
        s->rejected = h;
    if (GetFileSize(h, NULL) != 1)
        s->bad = 1;
    return tree_cb(name, opaque);
}

int main(void) {
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(dbg);
    BIND(BOOL, MakeSureDirectoryPathExists, LPCSTR);
    BIND(BOOL, SearchTreeForFileW, LPCWSTR, LPCWSTR, LPWSTR);
    BIND(BOOL, EnumDirTree, HANDLE, LPCSTR, LPCSTR, LPSTR, NAMECB, PVOID);
    BIND(BOOL, SymInitialize, HANDLE, LPCSTR, BOOL);
    BIND(BOOL, SymCleanup, HANDLE);
    BIND(BOOL, SymFindFileInPath, HANDLE, LPCSTR, LPCSTR, PVOID, DWORD, DWORD, DWORD, LPSTR, NAMECB, PVOID);
    BIND(HANDLE, FindDebugInfoFileEx, LPCSTR, LPCSTR, LPSTR, FILECB, PVOID);
    BIND(HANDLE, FindExecutableImage, LPCSTR, LPCSTR, LPSTR);
    BIND(HANDLE, FindDebugInfoFile, LPCSTR, LPCSTR, LPSTR);
    BIND(BOOL, FindFileInPath, HANDLE, LPCSTR, LPCSTR, PVOID, DWORD, DWORD, DWORD, LPSTR);
    BIND(BOOL, FindFileInSearchPath, HANDLE, LPCSTR, LPCSTR, DWORD, DWORD, DWORD, LPSTR);

    char temp[MAX_PATH], root[MAX_PATH], dirs[2][MAX_PATH], files[2][MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "dhp", 0, root));
    CHECK(DeleteFileA(root) && strlen(root) + 24 < MAX_PATH);
    for (int i = 0; i != 2; ++i) {
        sprintf(dirs[i], "%s\\%c", root, 'A' + i);
        sprintf(files[i], "%s\\sample.dbg", dirs[i]);
        CHECK(MakeSureDirectoryPathExists(files[i]));
        CHECK(MakeSureDirectoryPathExists(files[i]));
        CHECK(GetFileAttributesA(files[i]) == INVALID_FILE_ATTRIBUTES);
        HANDLE h = CreateFileA(files[i], GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        DWORD n = 0;
        CHECK(h != INVALID_HANDLE_VALUE && WriteFile(h, &"ab"[i], 1, &n, NULL) && n == 1 && CloseHandle(h));
    }

    WCHAR rootW[MAX_PATH], want[MAX_PATH];
    BYTE odd[2 * MAX_PATH + 2];
    CHECK(MultiByteToWideChar(CP_ACP, 0, root, -1, rootW, MAX_PATH));
    int units = MultiByteToWideChar(CP_ACP, 0, files[1], -1, want, MAX_PATH);
    memset(odd, 0x65, sizeof(odd));
    CHECK(units && SearchTreeForFileW(rootW, L"B/SAMPLE.DBG", (LPWSTR)(odd + 1)));
    CHECK(!memcmp(odd + 1, want, 2 * units) && odd[0] == 0x65 && odd[1 + 2 * units] == 0x65);
    CHECK(!SearchTreeForFileW(rootW, L"absent.pdb", (LPWSTR)(odd + 1)));
    CHECK(!memcmp(odd + 1, want, 2 * units));

    struct search s = {0, 0, {files[0], files[1]}, NULL};
    CHECK(EnumDirTree(NULL, root, "sample.dbg", NULL, tree_cb, &s));
    CHECK(!s.bad && s.count == 2);
    char paths[2 * MAX_PATH + 2], out[MAX_PATH + 1];
    sprintf(paths, "%s;%s", dirs[1], dirs[0]);
    s.count = 0;
    s.expected[0] = files[1];
    s.expected[1] = files[0];
    HANDLE process = (HANDLE)&s;
    CHECK(SymInitialize(process, paths, FALSE));
    CHECK(FindFileInPath(process, paths, "sample.dbg", NULL, 0, 0, 0, out) && !strcmp(out, files[1]));
    CHECK(FindFileInSearchPath(process, dirs[0], "sample.dbg", 0, 0, 0, out) && !strcmp(out, files[0]));
    CHECK(SymFindFileInPath(process, NULL, "X:\\other\\sample.dbg", NULL, 0, 0, 0, out, symbol_cb, &s));
    CHECK(!s.bad && s.count == 2 && !strcmp(out, files[0]));
    CHECK(!SymFindFileInPath(process, root, "sample.dbg", NULL, 0, 0, 0, out, NULL, NULL));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND && SymCleanup(process));
    CHECK(!SymFindFileInPath(process, paths, "sample.dbg", NULL, 0, 0, 0, out, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    s.count = 0;
    HANDLE chosen = FindDebugInfoFileEx("sample.dbg", paths, out, debug_cb, &s);
    CHECK(chosen && s.count == 2 && !s.bad && !strcmp(out, files[0]));
    CHECK(s.rejected && GetFileSize(s.rejected, NULL) == INVALID_FILE_SIZE);
    BYTE byte = 0;
    DWORD n = 0;
    CHECK(ReadFile(chosen, &byte, 1, &n, NULL) && n == 1 && byte == 'a' && CloseHandle(chosen));
    static char old_path[32768];
    SetLastError(ERROR_SUCCESS);
    DWORD old_size = GetEnvironmentVariableA("PATH", old_path, sizeof(old_path));
    BOOL missing = old_size == 0 && GetLastError() == ERROR_ENVVAR_NOT_FOUND;
    CHECK(old_size < sizeof(old_path) && SetEnvironmentVariableA("PATH", paths));
    HANDLE img = FindExecutableImage("sample.dbg", NULL, out);
    CHECK(img && !strcmp(out, files[1]) && CloseHandle(img));
    HANDLE debug = FindDebugInfoFile("sample.dbg", "", out);
    CHECK(debug && !strcmp(out, files[1]) && CloseHandle(debug));
    CHECK(SetEnvironmentVariableA("PATH", missing ? NULL : old_path));
    for (int i = 0; i != 2; ++i)
        CHECK(DeleteFileA(files[i]) && RemoveDirectoryA(dirs[i]));
    CHECK(RemoveDirectoryA(root) && FreeLibrary(dbg));
    puts("PASS dbg_paths");
    return 0;
}
