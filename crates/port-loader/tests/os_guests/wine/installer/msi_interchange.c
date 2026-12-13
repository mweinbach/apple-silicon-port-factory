// Self-contained x64 PE probe. Uses only a newly created temporary directory.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define BIND(symbol, ...)                                                     \
    UINT(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol != NULL)
#define CHECK_ORDINAL(ordinal, symbol) \
    CHECK((void *)symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))

static int verify_file(const char *name, const char *expected) {
    HANDLE h = CreateFileA(name, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    char buf[256];
    DWORD n;
    CHECK(ReadFile(h, buf, sizeof(buf), &n, NULL));
    CHECK(CloseHandle(h));
    CHECK(n == strlen(expected) && !memcmp(buf, expected, n));
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"msi.dll");
    CHECK(dll);
    BIND(MsiOpenDatabaseA, LPCSTR, LPCSTR, UINT *);
    BIND(MsiCloseHandle, UINT);
    BIND(MsiDatabaseImportA, UINT, LPCSTR, LPCSTR);
    BIND(MsiDatabaseImportW, UINT, LPCWSTR, LPCWSTR);
    BIND(MsiDatabaseExportA, UINT, LPCSTR, LPCSTR, LPCSTR);
    BIND(MsiDatabaseExportW, UINT, LPCWSTR, LPCWSTR, LPCWSTR);
    BIND(MsiDatabaseMergeA, UINT, UINT, LPCSTR);
    BIND(MsiDatabaseMergeW, UINT, UINT, LPCWSTR);
    CHECK_ORDINAL(21, MsiDatabaseExportA);
    CHECK_ORDINAL(22, MsiDatabaseExportW);
    CHECK_ORDINAL(27, MsiDatabaseImportA);
    CHECK_ORDINAL(28, MsiDatabaseImportW);
    CHECK_ORDINAL(29, MsiDatabaseMergeA);
    CHECK_ORDINAL(30, MsiDatabaseMergeW);

    char root[MAX_PATH], dir[MAX_PATH], a[MAX_PATH], b[MAX_PATH], input[MAX_PATH];
    DWORD n = GetTempPathA(sizeof(root), root);
    CHECK(n && n < MAX_PATH - 60);
    snprintf(dir, sizeof(dir), "%spfi-%lu-%lu", root, GetCurrentProcessId(), GetTickCount());
    CHECK(CreateDirectoryA(dir, NULL));
    snprintf(a, sizeof(a), "%s\\a.msi", dir);
    snprintf(b, sizeof(b), "%s\\b.msi", dir);
    snprintf(input, sizeof(input), "%s\\input.idt", dir);
    UINT src = 0, dst = 0;
    CHECK(!MsiOpenDatabaseA(a, (LPCSTR)(uintptr_t)3, &src) && src);
    CHECK(!MsiOpenDatabaseA(b, (LPCSTR)(uintptr_t)3, &dst) && dst);
    CHECK(MsiDatabaseImportA(src, dir, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(MsiDatabaseMergeA(src, 0, NULL) == ERROR_INVALID_HANDLE);
    CHECK(MsiDatabaseMergeW(dst, src, L"") == ERROR_INVALID_TABLE);

    const char rows[] = "ID\tText\ni2\tL0\nOptions\tID\n7\tone\n8\t\n";
    HANDLE h = CreateFileA(input, GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(h, rows, sizeof(rows) - 1, &n, NULL) && n == sizeof(rows) - 1);
    CHECK(CloseHandle(h));
    WCHAR wide[MAX_PATH];
    unsigned char odd[2 * MAX_PATH + 1];
    int chars = MultiByteToWideChar(CP_ACP, 0, dir, -1, wide, MAX_PATH);
    CHECK(chars > 0);
    memcpy(odd + 1, wide, chars * sizeof(WCHAR));
    CHECK(!MsiDatabaseImportW(src, (LPCWSTR)(odd + 1), L"input.idt"));
    CHECK(!MsiDatabaseMergeA(dst, src, NULL));
    CHECK(!MsiDatabaseMergeW(dst, src, L"Conflicts"));
    CHECK(!MsiDatabaseExportW(dst, L"Options", (LPCWSTR)(odd + 1), L"input.idt"));
    CHECK(!verify_file(input, "ID\tText\r\ni2\tL0\r\nOptions\tID\r\n7\tone\r\n8\t\r\n"));

    const char changed[] = "ID\tText\ni2\tL0\nOptions\tID\n7\ttwo\n";
    h = CreateFileA(input, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, 0, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(h, changed, sizeof(changed) - 1, &n, NULL) && n == sizeof(changed) - 1);
    CHECK(CloseHandle(h));
    CHECK(!MsiDatabaseImportA(src, dir, "input.idt"));
    CHECK(MsiDatabaseMergeW(dst, src, L"Conflicts") == ERROR_FUNCTION_FAILED);
    CHECK(!MsiDatabaseExportA(dst, "Conflicts", dir, "input.idt"));
    CHECK(
        !verify_file(input, "Table\tNumRowMergeConflicts\r\ns255\ti2\r\nConflicts\tTable\r\nOptions\t1\r\n"));
    CHECK(!MsiCloseHandle(src) && !MsiCloseHandle(dst));
    CHECK(DeleteFileA(input) && DeleteFileA(a) && DeleteFileA(b) && RemoveDirectoryA(dir));
    CHECK(FreeLibrary(dll));
    puts("PASS msi_interchange");
    return 0;
}
