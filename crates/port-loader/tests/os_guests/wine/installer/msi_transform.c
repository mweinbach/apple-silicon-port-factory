// x64 PE probe of all six transform exports, authenticated by real file readback.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define BIND(symbol, ...)                                                     \
    UINT(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol != NULL)
#define SLOT(ordinal, symbol) CHECK((void *)symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))

static int idt(const char *path, const char *ver, const char *value) {
    char rows[512];
    int len = snprintf(rows, sizeof(rows),
                       "Property\tValue\r\ns72\tl0\r\nProperty\tProperty\r\n"
                       "ProductCode\t{203D6080-D189-41FF-B04A-330319CE6B99}\r\n"
                       "ProductVersion\t%s\r\nProductLanguage\t1033\r\n"
                       "UpgradeCode\t{C615CC78-B332-4CB6-8775-0FF31C9562C8}\r\n"
                       "Setting\t%s\r\n",
                       ver, value);
    CHECK(len > 0 && (size_t)len < sizeof(rows));
    HANDLE file = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    DWORD size;
    CHECK(WriteFile(file, rows, len, &size, NULL) && size == (DWORD)len);
    CHECK(CloseHandle(file));
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"msi.dll");
    CHECK(dll);
    BIND(MsiOpenDatabaseA, LPCSTR, LPCSTR, UINT *);
    BIND(MsiDatabaseImportA, UINT, LPCSTR, LPCSTR);
    BIND(MsiDatabaseCommit, UINT);
    BIND(MsiCloseHandle, UINT);
    BIND(MsiDatabaseOpenViewA, UINT, LPCSTR, UINT *);
    BIND(MsiViewExecute, UINT, UINT);
    BIND(MsiViewFetch, UINT, UINT *);
    BIND(MsiRecordGetStringA, UINT, UINT, LPSTR, DWORD *);
    BIND(MsiGetSummaryInformationA, UINT, LPCSTR, UINT, UINT *);
    BIND(MsiSummaryInfoGetPropertyA, UINT, UINT, UINT *, int *, FILETIME *, LPSTR, DWORD *);
    BIND(MsiDatabaseApplyTransformA, UINT, LPCSTR, int);
    BIND(MsiDatabaseApplyTransformW, UINT, LPCWSTR, int);
    BIND(MsiDatabaseGenerateTransformA, UINT, UINT, LPCSTR, int, int);
    BIND(MsiDatabaseGenerateTransformW, UINT, UINT, LPCWSTR, int, int);
    BIND(MsiCreateTransformSummaryInfoA, UINT, UINT, LPCSTR, int, int);
    BIND(MsiCreateTransformSummaryInfoW, UINT, UINT, LPCWSTR, int, int);
    SLOT(18, MsiDatabaseApplyTransformA);
    SLOT(19, MsiDatabaseApplyTransformW);
    SLOT(23, MsiDatabaseGenerateTransformA);
    SLOT(24, MsiDatabaseGenerateTransformW);
    SLOT(185, MsiCreateTransformSummaryInfoA);
    SLOT(186, MsiCreateTransformSummaryInfoW);

    char root[MAX_PATH], dir[MAX_PATH], a[MAX_PATH], b[MAX_PATH], text[MAX_PATH], mst[MAX_PATH];
    DWORD n = GetTempPathA(MAX_PATH, root);
    CHECK(n && n < MAX_PATH - 70);
    snprintf(dir, sizeof(dir), "%spft-%lu-%lu", root, GetCurrentProcessId(), GetTickCount());
    CHECK(CreateDirectoryA(dir, NULL));
    snprintf(a, sizeof(a), "%s\\base.msi", dir);
    snprintf(b, sizeof(b), "%s\\changed.msi", dir);
    snprintf(text, sizeof(text), "%s\\rows.idt", dir);
    snprintf(mst, sizeof(mst), "%s\\diff.mst", dir);
    WCHAR wide[MAX_PATH];
    unsigned char odd[1 + sizeof(wide)];
    int chars = MultiByteToWideChar(CP_ACP, 0, mst, -1, wide, MAX_PATH);
    CHECK(chars > 0);
    memcpy(odd + 1, wide, chars * sizeof(WCHAR));
    LPCWSTR unaligned = (LPCWSTR)(odd + 1);

    UINT base = 0, changed = 0;
    CHECK(!MsiOpenDatabaseA(a, (LPCSTR)(uintptr_t)3, &base) && base);
    CHECK(!MsiOpenDatabaseA(b, (LPCSTR)(uintptr_t)3, &changed) && changed);
    CHECK(!idt(text, "1.2.3", "old"));
    CHECK(!MsiDatabaseImportA(base, dir, "rows.idt"));
    CHECK(!MsiDatabaseCommit(base));
    CHECK(!idt(text, "1.2.4", "updated"));
    CHECK(!MsiDatabaseImportA(changed, dir, "rows.idt"));
    CHECK(!MsiDatabaseCommit(changed));

    CHECK(MsiDatabaseGenerateTransformA(changed, base, NULL, 0, 1) == ERROR_INVALID_PARAMETER);
    CHECK(!MsiDatabaseGenerateTransformA(changed, base, NULL, 0, 0));
    CHECK(GetFileAttributesA(mst) == INVALID_FILE_ATTRIBUTES);
    CHECK(!MsiDatabaseGenerateTransformW(changed, base, unaligned, 0, 0));
    const unsigned char signature[] = {0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1};
    unsigned char bytes[8] = {0};
    HANDLE file = CreateFileA(mst, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    CHECK(ReadFile(file, bytes, 8, &n, NULL) && n == 8);
    CHECK(CloseHandle(file));
    CHECK(!memcmp(bytes, signature, sizeof(signature)));

    CHECK(!MsiCreateTransformSummaryInfoA(changed, base, mst, 0, 0));
    CHECK(!MsiCreateTransformSummaryInfoW(changed, base, unaligned, 3, 0x923));
    UINT info = 0, type = 0;
    int flags = 0;
    CHECK(!MsiGetSummaryInformationA(0, mst, 0, &info));
    CHECK(!MsiSummaryInfoGetPropertyA(info, 16, &type, &flags, NULL, NULL, NULL));
    CHECK(type == 3 && flags == 0x09230003);
    CHECK(!MsiCloseHandle(info));

    CHECK(!MsiDatabaseApplyTransformW(base, unaligned, 0x100));
    CHECK(!MsiDatabaseGenerateTransformA(changed, base, NULL, 0, 0));
    UINT view = 0, record = 0;
    CHECK(!MsiDatabaseOpenViewA(base, "ALTER TABLE _TransformView FREE", &view));
    CHECK(!MsiViewExecute(view, 0));
    CHECK(!MsiCloseHandle(view));
    CHECK(!MsiDatabaseApplyTransformA(base, mst, 0));
    CHECK(MsiDatabaseGenerateTransformW(changed, base, NULL, 0, 0) == ERROR_NO_DATA);
    CHECK(MsiDatabaseApplyTransformA(base, mst, 0) == ERROR_INSTALL_TRANSFORM_FAILURE);
    CHECK(!MsiDatabaseCommit(base));
    CHECK(!MsiCloseHandle(base) && !MsiCloseHandle(changed));
    CHECK(!MsiOpenDatabaseA(a, NULL, &base));
    CHECK(!MsiDatabaseOpenViewA(base, "SELECT Value FROM Property WHERE Property = 'Setting'", &view));
    CHECK(!MsiViewExecute(view, 0));
    CHECK(!MsiViewFetch(view, &record));
    char setting[20] = {0};
    n = sizeof(setting);
    CHECK(!MsiRecordGetStringA(record, 1, setting, &n));
    CHECK(n == 7 && !strcmp(setting, "updated"));
    CHECK(!MsiCloseHandle(record) && !MsiCloseHandle(view) && !MsiCloseHandle(base));
    CHECK(DeleteFileA(text) && DeleteFileA(mst) && DeleteFileA(a) && DeleteFileA(b));
    CHECK(RemoveDirectoryA(dir) && FreeLibrary(dll));
    puts("PASS msi_transform");
    return 0;
}
