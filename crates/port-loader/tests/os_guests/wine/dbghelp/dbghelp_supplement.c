// Read-only local DbgHelp store operations. The fixture owns every file it creates.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, symbol, ...)                                               \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dbg, #symbol); \
    CHECK(symbol != NULL)

static BOOL create(const char *file, const void *data, DWORD len) {
    HANDLE h = CreateFileA(file, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE)
        return FALSE;
    DWORD wrote;
    BOOL ok = WriteFile(h, data, len, &wrote, NULL);
    return CloseHandle(h) && ok && wrote == len;
}

static BOOL image(const char *file, DWORD stamp) {
    // A separate debug image with a valid RSDS directory and distinct timestamp.
    DWORD data[28] = {0};
    data[0] = 0x4944;
    data[1] = 0x8664;
    data[2] = stamp;
    data[5] = 0x2000;
    data[8] = 28;
    data[15] = 2;
    data[16] = 34;
    data[18] = 76;
    memcpy(data + 19, "RSDS", 4);
    memset(data + 20, 0x51, 16);
    data[24] = 7;
    memcpy(data + 25, "thing.pdb", 10);
    return create(file, data, sizeof(data));
}

static int tiers(HMODULE dbg, HANDLE session, const char *root) {
    BIND(BOOL, SymFindFileInPath, HANDLE, LPCSTR, LPCSTR, void *, DWORD, DWORD, DWORD, LPSTR, void *, void *);
    BIND(BOOL, SymFindFileInPathW, HANDLE, LPCWSTR, LPCWSTR, void *, DWORD, DWORD, DWORD, LPWSTR, void *,
         void *);
    char one[MAX_PATH], version[MAX_PATH], file[MAX_PATH], actual[MAX_PATH], marker[MAX_PATH],
        prefix[MAX_PATH];
    sprintf(one, "%s\\thing.dbg", root);
    sprintf(version, "%s\\130456782000", one);
    sprintf(file, "%s\\thing.dbg", version);
    CHECK(CreateDirectoryA(one, NULL) && CreateDirectoryA(version, NULL));
    CHECK(image(file, 0x13045678));
    // SSRVOPT_DWORD uses the low DWORD of the id argument.
    void *id = (void *)(uintptr_t)0x13045678;
    CHECK(SymFindFileInPath(session, NULL, "thing.dbg", id, 0x2000, 0, 2, actual, NULL, NULL));
    CHECK(!strcmp(actual, file));
    sprintf(marker, "%s\\index2.txt", root);
    CHECK(create(marker, "", 1));
    CHECK(!SymFindFileInPath(session, NULL, "thing.dbg", id, 0x2000, 0, 2, actual, NULL, NULL));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND && !strcmp(actual, file));
    CHECK(DeleteFileA(file) && RemoveDirectoryA(version) && RemoveDirectoryA(one));
    sprintf(prefix, "%s\\th", root);
    sprintf(one, "%s\\thing.dbg", prefix);
    sprintf(version, "%s\\130456782000", one);
    sprintf(file, "%s\\thing.dbg", version);
    CHECK(CreateDirectoryA(prefix, NULL) && CreateDirectoryA(one, NULL) && CreateDirectoryA(version, NULL));
    CHECK(image(file, 0x13045679));
    CHECK(!SymFindFileInPath(session, NULL, "thing.dbg", id, 0x2000, 0, 2, actual, NULL, NULL));
    CHECK(DeleteFileA(file) && image(file, 0x13045678));
    WCHAR expected[MAX_PATH], got[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_ACP, 0, file, -1, expected, MAX_PATH));
    DWORD stamp = 0x13045678;
    CHECK(SymFindFileInPathW(session, NULL, L"thing.dbg", &stamp, 0x2000, 0, 4, got, NULL, NULL));
    CHECK(!wcscmp(expected, got));
    CHECK(DeleteFileA(file) && RemoveDirectoryA(version) && RemoveDirectoryA(one));
    CHECK(RemoveDirectoryA(prefix) && DeleteFileA(marker));
    return 0;
}

int main(void) {
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(dbg);
    BIND(BOOL, SymInitialize, HANDLE, LPCSTR, BOOL);
    BIND(BOOL, SymCleanup, HANDLE);
    BIND(LPCSTR, SymSrvDeltaName, HANDLE, LPCSTR, LPCSTR, LPCSTR, LPCSTR);
    BIND(LPCWSTR, SymSrvDeltaNameW, HANDLE, LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR);
    BIND(LPCSTR, SymSrvGetSupplement, HANDLE, LPCSTR, LPCSTR, LPCSTR);
    BIND(LPCWSTR, SymSrvGetSupplementW, HANDLE, LPCWSTR, LPCWSTR, LPCWSTR);

    char temp[MAX_PATH], root[MAX_PATH], marker[MAX_PATH], old[MAX_PATH], newer[MAX_PATH];
    char first[MAX_PATH], second[MAX_PATH], sup[MAX_PATH], node[MAX_PATH], xml[MAX_PATH], full[MAX_PATH];
    const char *name = "130456782000-3F3D64762000.xml";
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "dhs", 0, root));
    CHECK(strlen(root) + 72 < MAX_PATH && DeleteFileA(root) && CreateDirectoryA(root, NULL));
    sprintf(marker, "%s\\pingme.txt", root);
    sprintf(old, "%s\\old", root);
    sprintf(newer, "%s\\new", root);
    sprintf(first, "%s\\thing.dbg", old);
    sprintf(second, "%s\\thing.dbg", newer);
    sprintf(sup, "%s\\supplement", root);
    sprintf(node, "%s\\thing.dbg", sup);
    sprintf(xml, "%s\\xml", node);
    sprintf(full, "%s\\%s", xml, name);
    CHECK(CreateDirectoryA(old, NULL) && CreateDirectoryA(newer, NULL));
    CHECK(image(first, 0x13045678) && image(second, 0x3F3D6476));

    HANDLE session = (HANDLE)&first;
    CHECK(SymInitialize(session, root, FALSE));
    CHECK(!SymSrvDeltaName(session, NULL, "xml", first, second));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(create(marker, "1", 1));
    CHECK(!tiers(dbg, session, root));
    LPCSTR delta = SymSrvDeltaName(session, NULL, "xml", first, second);
    CHECK(delta && !strcmp(delta, name));
    CHECK(!SymSrvGetSupplement(session, NULL, "thing.dbg", delta));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND && GetFileAttributesA(sup) == INVALID_FILE_ATTRIBUTES);
    CHECK(CreateDirectoryA(sup, NULL) && CreateDirectoryA(node, NULL) && CreateDirectoryA(xml, NULL));
    CHECK(create(full, "<delta/>", 8));
    delta = SymSrvDeltaName(session, NULL, "xml", first, second);
    LPCSTR got = SymSrvGetSupplement(session, NULL, "thing.dbg", delta);
    CHECK(got && !strcmp(got, full));
    CHECK(!SymSrvGetSupplement(session, NULL, "..\\thing.dbg", name) && GetLastError() == ERROR_INVALID_NAME);
    CHECK(!SymSrvGetSupplement(session, NULL, "thing.dbg", "NUL.xml") &&
          GetLastError() == ERROR_INVALID_NAME);

    WCHAR firstW[MAX_PATH], secondW[MAX_PATH], fullW[MAX_PATH], storeW[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_ACP, 0, first, -1, firstW, MAX_PATH));
    CHECK(MultiByteToWideChar(CP_ACP, 0, second, -1, secondW, MAX_PATH));
    CHECK(MultiByteToWideChar(CP_ACP, 0, full, -1, fullW, MAX_PATH));
    memcpy(storeW, L"srv*", 8);
    CHECK(MultiByteToWideChar(CP_ACP, 0, root, -1, storeW + 4, MAX_PATH - 4));
    CHECK(DeleteFileA(marker));
    LPCWSTR deltaW = SymSrvDeltaNameW(session, storeW, L"xml", firstW, secondW);
    CHECK(deltaW && !wcscmp(deltaW, L"130456782000-3F3D64762000.xml"));
    LPCWSTR gotW = SymSrvGetSupplementW(session, storeW, L"thing.dbg", deltaW);
    CHECK(gotW && !wcscmp(gotW, fullW));

    CHECK(SymCleanup(session));
    CHECK(!SymSrvDeltaName(session, NULL, "xml", first, second) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(DeleteFileA(full) && RemoveDirectoryA(xml) && RemoveDirectoryA(node) && RemoveDirectoryA(sup));
    CHECK(DeleteFileA(first) && DeleteFileA(second) && RemoveDirectoryA(old) && RemoveDirectoryA(newer));
    CHECK(RemoveDirectoryA(root) && FreeLibrary(dbg));
    puts("PASS dbghelp_supplement");
    return 0;
}
