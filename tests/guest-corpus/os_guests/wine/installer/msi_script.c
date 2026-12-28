// Generate a small original MS-GPSI 2.2.4 advertisement for metadata queries.
// No package is installed or advertised. The temporary script is removed on exit.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msi.h>

#define API(name, num)                                              \
    __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); \
    CHECK(p##name && (void *)p##name == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(num)))

static WORD data[512];
static unsigned n;

static void integer(DWORD value) {
    data[n++] = 0x4000;
    data[n++] = (WORD)value;
    data[n++] = (WORD)(value >> 16);
}

static void ascii(LPCSTR text) {
    size_t bytes = strlen(text);
    data[n++] = (WORD)bytes;
    memcpy(data + n, text, bytes);
    n += (unsigned)((bytes + 1) / 2);
}

static void unicode(LPCWSTR text) {
    size_t count = wcslen(text);
    data[n++] = (WORD)(0xc000 | count);
    memcpy(data + n, text, count * sizeof(WCHAR));
    n += (unsigned)count;
}

#define PRODUCT "{D3CC815C-98A1-414E-BB36-2107894F2F72}"
#define PACKAGE "{4C87EE95-AAC1-42D9-A53D-C0408EAC33B6}"
#define VERSION 0x82341122u

static DWORD build_script(void) {
    data[n++] = 0x0902;
    integer(1397708873);
    integer(400);
    integer((42u << 25) | (3u << 21) | (15u << 16));
    integer(1036);
    integer(0);
    integer(3);
    integer(21);
    integer(4);
    integer(0);
    data[n++] = 0x1004;
    ascii(PRODUCT);
    unicode(L"Test \x03a9");
    ascii("trial.msi");
    integer(1036);
    integer(VERSION);
    integer(0);
    integer(0);
    data[n++] = 0;
    data[n++] = 0x8000;
    ascii(PACKAGE);
    data[n++] = 0x8000;
    data[n++] = 0x8000;
    integer(0);
    integer(0);
    integer(0);
    integer(1);
    data[n++] = 0x0110;
    ascii(PACKAGE);
    data[n++] = 0x0909;
    data[n++] = 0x8000;
    data[n++] = 0x8000;
    data[n++] = 0;
    data[n++] = 0;
    integer(1);
    integer(1);
    data[n++] = 0;
    data[n++] = 0;
    ascii("Y:\\Media\\");
    data[n++] = 0x0303;
    integer(0);
    integer(0);
    integer(0);
    return n * sizeof(WORD);
}

static BOOL save(LPCWSTR path, DWORD bytes) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE)
        return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, bytes, &written, NULL);
    return CloseHandle(h) && ok && written == bytes;
}

static int probe(LPCWSTR path) {
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    API(MsiGetProductInfoFromScriptA, 68);
    API(MsiGetProductInfoFromScriptW, 69);
    DWORD bytes = build_script();
    CHECK(bytes <= sizeof(data) && save(path, bytes));

    char path_a[MAX_PATH * 4], code[39], name[24], package[12];
    CHECK(WideCharToMultiByte(CP_ACP, 0, path, -1, path_a, sizeof(path_a), NULL, NULL));
    DWORD name_len = 0, package_len = 0, version = 0;
    LANGID language = 0;
    CHECK(pMsiGetProductInfoFromScriptA(NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pMsiGetProductInfoFromScriptA(path_a, code, &language, &version, NULL, &name_len, NULL,
                                        &package_len) == ERROR_SUCCESS);
    CHECK(!strcmp(code, PRODUCT) && language == 1036 && version == VERSION);
    CHECK(name_len == 7 && package_len == 9);
    ++name_len;
    ++package_len;
    CHECK(pMsiGetProductInfoFromScriptA(path_a, NULL, NULL, NULL, name, &name_len, package, &package_len) ==
          ERROR_SUCCESS);
    CHECK(!strcmp(name, "Test \xce\xa9") && !strcmp(package, "trial.msi"));

    BYTE wide_code[80];
    memset(wide_code, 0xcd, sizeof(wide_code));
    WCHAR title[8], file[11];
    name_len = 2;
    package_len = 10;
    CHECK(pMsiGetProductInfoFromScriptW(path, (LPWSTR)(wide_code + 1), &language, &version, title, &name_len,
                                        file, &package_len) == ERROR_MORE_DATA);
    CHECK(wide_code[0] == 0xcd && wide_code[79] == 0xcd);
    CHECK(!memcmp(wide_code + 1, L"{D3CC815C-98A1-414E-BB36-2107894F2F72}", 78));
    CHECK(name_len == 6 && package_len == 9 && !wcscmp(file, L"trial.msi"));
    ++name_len;
    CHECK(pMsiGetProductInfoFromScriptW(path, NULL, NULL, NULL, title, &name_len, NULL, NULL) ==
          ERROR_SUCCESS);
    CHECK(!wcscmp(title, L"Test \x03a9"));

    // Re-read on every call. A truncated End record must invalidate the file.
    CHECK(save(path, bytes - 1));
    version = 0x11223344;
    CHECK(pMsiGetProductInfoFromScriptW(path, NULL, NULL, &version, NULL, NULL, NULL, NULL) ==
          ERROR_INSTALL_FAILURE);
    CHECK(version == 0x11223344);
    CHECK(FreeLibrary(msi));
    return 0;
}

int main(void) {
    WCHAR dir[MAX_PATH], path[MAX_PATH];
    DWORD count = GetTempPathW(MAX_PATH, dir);
    CHECK(count && count < MAX_PATH - 14);
    CHECK(GetTempFileNameW(dir, L"aas", 0, path));
    int status = probe(path);
    CHECK(DeleteFileW(path));
    if (!status)
        puts("msi_script ok");
    CHECK(!status);
    puts("PASS msi_script");
    return 0;
}
