// Win64 DbgHelp home and symbol-file lookup in a private guest directory.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, symbol, ...)                                               \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dbg, #symbol); \
    CHECK(symbol != NULL)

static void dword(BYTE *p, DWORD n) {
    memcpy(p, &n, sizeof(n));
}
static BOOL store(const char *path, const void *bytes, DWORD size) {
    HANDLE h = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE)
        return FALSE;
    DWORD n = 0;
    BOOL written = WriteFile(h, bytes, size, &n, NULL);
    return CloseHandle(h) && written && n == size;
}

static int files(const char *image, const char *symbols) {
    const BYTE name[] = "X:\\build\\target.pdb";
    BYTE data[128] = {0};
    memcpy(data, "DI", 2);
    dword(data + 4, 0x8664);
    dword(data + 8, 0x12345678);
    dword(data + 20, 0x2000);
    dword(data + 32, 28);
    dword(data + 60, 2);
    dword(data + 64, 24 + sizeof(name));
    dword(data + 72, 76);
    memcpy(data + 76, "RSDS", 4);
    memset(data + 80, 0x51, 16);
    dword(data + 96, 7);
    memcpy(data + 100, name, sizeof(name));
    CHECK(store(image, data, sizeof(data)));

    // The symbol index is obtained from MSF streams 1 (GUID) and 3 (age).
    BYTE pdb[5 * 512] = {0};
    const DWORD dir[] = {4, 0, 28, 0, 64, 3, 4};
    memcpy(pdb,
           "Microsoft C/C++ MSF 7.00\r\n\x1a"
           "DS\0\0\0",
           32);
    dword(pdb + 32, 512);
    dword(pdb + 40, 5);
    dword(pdb + 44, sizeof(dir));
    dword(pdb + 52, 1);
    dword(pdb + 512, 2);
    memcpy(pdb + 1024, dir, sizeof(dir));
    dword(pdb + 1536, 20000404);
    dword(pdb + 1544, 7);
    memset(pdb + 1548, 0x51, 16);
    dword(pdb + 2048, UINT32_MAX);
    dword(pdb + 2052, 19990903);
    dword(pdb + 2056, 7);
    CHECK(store(symbols, pdb, sizeof(pdb)));
    return 0;
}

int main(void) {
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(dbg);
    BIND(BOOL, SymInitialize, HANDLE, LPCSTR, BOOL);
    BIND(BOOL, SymCleanup, HANDLE);
    BIND(LPSTR, SymGetHomeDirectory, DWORD, LPSTR, size_t);
    BIND(LPWSTR, SymGetHomeDirectoryW, DWORD, LPWSTR, size_t);
    BIND(LPSTR, SymSetHomeDirectory, HANDLE, LPCSTR);
    BIND(LPWSTR, SymSetHomeDirectoryW, HANDLE, LPCWSTR);
    BIND(BOOL, SymSrvIsStore, HANDLE, LPCSTR);
    BIND(BOOL, SymSrvIsStoreW, HANDLE, LPCWSTR);
    BIND(BOOL, SymGetSymbolFile, HANDLE, LPCSTR, LPCSTR, DWORD, LPSTR, size_t, LPSTR, size_t);
    BIND(BOOL, SymGetSymbolFileW, HANDLE, LPCWSTR, LPCWSTR, DWORD, LPWSTR, size_t, LPWSTR, size_t);
    char temp[MAX_PATH], root[MAX_PATH], image[MAX_PATH], symbols[MAX_PATH], home[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "dhh", 0, root));
    CHECK(strlen(root) + 12 < MAX_PATH && DeleteFileA(root) && CreateDirectoryA(root, NULL));
    sprintf(image, "%s\\target.dbg", root);
    sprintf(symbols, "%s\\target.pdb", root);
    CHECK(!files(image, symbols));

    HANDLE session = (HANDLE)&home;
    CHECK(!SymSetHomeDirectory(session, root) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(SymInitialize(session, root, FALSE));
    CHECK(SymSetHomeDirectory(session, root) == root);
    CHECK(GetEnvironmentVariableA("DBGHELP_HOMEDIR", home, MAX_PATH) && !strcmp(home, root));
    WCHAR rootW[MAX_PATH], imageW[MAX_PATH], symbolsW[MAX_PATH], out[MAX_PATH], name[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_ACP, 0, root, -1, rootW, MAX_PATH));
    CHECK(MultiByteToWideChar(CP_ACP, 0, image, -1, imageW, MAX_PATH));
    CHECK(MultiByteToWideChar(CP_ACP, 0, symbols, -1, symbolsW, MAX_PATH));
    CHECK(SymSetHomeDirectoryW(session, rootW) == rootW);
    CHECK(SymGetHomeDirectoryW(0, out, MAX_PATH) == out && !wcscmp(out, rootW));
    char expected[MAX_PATH];
    CHECK(!SymSrvIsStore(NULL, root));
    CHECK(SymSrvIsStoreW(session, L"SRV*"));
    CHECK(SymSrvIsStore(NULL, "srv**https://symbols.invalid/symbols"));
    CHECK(!SymSrvIsStore(NULL, "https:///"));
    sprintf(expected, "%s\\pingme.txt", root);
    CHECK(store(expected, "", 1));
    CHECK(SymSrvIsStore(NULL, root) && SymSrvIsStoreW(session, rootW));
    CHECK(DeleteFileA(expected) && !SymSrvIsStoreW(session, rootW));
    sprintf(expected, "%s\\sym", root);
    CHECK(SymGetHomeDirectory(1, home, MAX_PATH) == home && !strcmp(home, expected));
    CHECK(GetFileAttributesA(home) == INVALID_FILE_ATTRIBUTES);
    CHECK(!SymGetHomeDirectory(2, home, 2) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(!strcmp(home, expected));
    char file[MAX_PATH], full[MAX_PATH];
    CHECK(SymGetSymbolFile(NULL, root, image, 1, file, MAX_PATH, full, MAX_PATH));
    CHECK(!strcmp(file, "target.dbg") && !strcmp(full, image));
    CHECK(!SymGetSymbolFile(NULL, root, image, 2, file, 8, full, MAX_PATH));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && !strcmp(file, "target.dbg") && !strcmp(full, image));
    CHECK(SymGetSymbolFileW(session, NULL, imageW, 2, name, MAX_PATH, out, MAX_PATH));
    CHECK(!wcscmp(name, L"target.pdb") && !wcscmp(out, symbolsW));
    CHECK(DeleteFileA(symbols));
    CHECK(!SymGetSymbolFileW(session, NULL, imageW, 2, name, MAX_PATH, out, MAX_PATH));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(SymCleanup(session) && DeleteFileA(image) && RemoveDirectoryA(root));
    CHECK(!SymSrvIsStore(session, "SRV*") && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(FreeLibrary(dbg));
    puts("PASS dbghelp_home");
    return 0;
}
