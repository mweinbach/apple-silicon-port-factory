// Check the private theme INI parser and its error report.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL(CALLBACK *entry_fn)(DWORD, LPWSTR, LPWSTR, LPWSTR, DWORD, void *);
typedef HRESULT(WINAPI *parse_fn)(LPCWSTR, LPWSTR, entry_fn, void *);
typedef struct {
    DWORD cb, id;
    WCHAR description[MAX_PATH * 2], file[MAX_PATH], line[MAX_PATH];
    int number;
} PARSE_INFO;
typedef HRESULT(WINAPI *info_fn)(void *);
_Static_assert(sizeof(PARSE_INFO) == 2092, "PARSE_ERROR_INFO");
static DWORD count;
static BOOL proceed;
static BOOL CALLBACK entry(DWORD kind, LPWSTR value, LPWSTR key, LPWSTR group, DWORD scalar, void *data) {
    if (data != (void *)(uintptr_t)0x123456789abcdef0ULL || !value || !key || !group)
        return FALSE;
    if ((count == 0 && kind == 7 && !wcscmp(key, L"DisplayName") && !wcscmp(value, L"Blue Sky") &&
         !wcscmp(group, L"documentation")) ||
        (count == 1 && kind == 9 && scalar == 16 && !wcscmp(key, L"MinColorDepth") &&
         !wcscmp(group, L"Globals"))) {
        value[0] = L'!';
        count++;
        return proceed;
    }
    return FALSE;
}
static int store(LPCWSTR path, const void *bytes, DWORD size) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(f, bytes, size, &written, NULL) && written == size);
    CHECK(CloseHandle(f));
    return 0;
}
static int exercise(LPCWSTR path) {
    HMODULE ux = LoadLibraryW(L"uxtheme.dll");
    CHECK(ux);
    parse_fn parse = (void *)GetProcAddress(ux, MAKEINTRESOURCEA(11));
    info_fn info = (void *)GetProcAddress(ux, MAKEINTRESOURCEA(48));
    CHECK(parse && info);
    CHECK(!GetProcAddress(ux, "#11") && !GetProcAddress(ux, "ParseThemeIniFile"));
    CHECK(!GetProcAddress(ux, "#48") && !GetProcAddress(ux, "GetThemeParseErrorInfo"));

    WCHAR empty[1] = {0};
    const WCHAR text[] = L"\xfeff[documentation]\r\nDisplayName=Blue Sky\r\n[Globals]\r\nMinColorDepth = 16\r\n";
    CHECK(!store(path, text, sizeof(text)));
    CHECK(parse(NULL, empty, entry, NULL) == E_POINTER);
    CHECK(parse(path, NULL, entry, NULL) == E_POINTER);
    CHECK(parse(path, empty, NULL, NULL) == E_POINTER && count == 0);
    void *tag = (void *)(uintptr_t)0x123456789abcdef0ULL;
    CHECK(parse(path, empty, entry, tag) == HRESULT_FROM_WIN32(ERROR_UNKNOWN_PROPERTY) && count == 1);
    count = 0;
    proceed = TRUE;
    CHECK(parse(path, empty, entry, tag) == S_OK && count == 2);

    BYTE raw[sizeof(PARSE_INFO) + 2];
    memset(raw, 0x40, sizeof(raw));
    CHECK(info(NULL) == E_POINTER && info(raw + 1) == E_INVALIDARG);
    DWORD size = sizeof(PARSE_INFO);
    memcpy(raw + 1, &size, 4);
    CHECK(info(raw + 1) == HRESULT_FROM_WIN32(ERROR_RESOURCE_NAME_NOT_FOUND) && raw[5] == 0x40);
    const char invalid[] = "[InvalidKey]\nInvalidValueName=InvalidValue\n";
    CHECK(!store(path, invalid, sizeof(invalid) - 1));
    CHECK(parse(path, empty, entry, tag) == HRESULT_FROM_WIN32(ERROR_UNKNOWN_PROPERTY) && count == 2);
    CHECK(info(raw + 1) == S_OK && raw[0] == 0x40 && raw[sizeof(raw) - 1] == 0x40);
    PARSE_INFO report;
    memcpy(&report, raw + 1, sizeof(report));
    CHECK(report.cb == sizeof(report) && report.id == 160 && report.number == 2);
    CHECK(report.description[0] && report.description[MAX_PATH] == 0x4040);
    CHECK(!wcscmp(report.file, path) && !wcscmp(report.line, L"InvalidValueName=InvalidValue"));
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    WCHAR dir[MAX_PATH], path[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir) && GetTempFileNameW(dir, L"uxi", 0, path));
    int result = exercise(path);
    CHECK(DeleteFileW(path));
    CHECK(result == 0);
    puts("PASS theme_ini");
    return 0;
}
