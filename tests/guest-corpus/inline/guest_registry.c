
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d, err=%lu)\n", (msg), __LINE__, (unsigned long)GetLastError()); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

int main(void) {
    /* 1. Seeded HKLM Windows NT CurrentVersion + missing key ERROR_FILE_NOT_FOUND */
    HKEY h_nt = NULL;
    LSTATUS st = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
        0,
        KEY_READ,
        &h_nt
    );
    CHECK(st == ERROR_SUCCESS && h_nt != NULL, "RegOpenKeyExW seeded HKLM CurrentVersion");
    WCHAR prod[128];
    DWORD prod_sz = sizeof(prod);
    DWORD ty = 0;
    st = RegQueryValueExW(h_nt, L"ProductName", NULL, &ty, (LPBYTE)prod, &prod_sz);
    CHECK(st == ERROR_SUCCESS && ty == REG_SZ && prod_sz >= 4 && prod[0] != 0, "HKLM ProductName REG_SZ");
    RegCloseKey(h_nt);

    HKEY h_missing = NULL;
    st = RegOpenKeyExW(HKEY_CURRENT_USER, L"Software\\PortCorpusDoesNotExist_99999", 0, KEY_READ, &h_missing);
    CHECK(st == ERROR_FILE_NOT_FOUND, "missing key returns ERROR_FILE_NOT_FOUND");
    printf("CORPUS_REG: seeded_hklm ok\n");

    /* 2. HKCU create/write/read all types + ERROR_MORE_DATA */
    HKEY h_root = NULL;
    DWORD disp = 0;
    st = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        L"Software\\PortCorpusTest",
        0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_root, &disp
    );
    CHECK(st == ERROR_SUCCESS && h_root != NULL && disp == REG_CREATED_NEW_KEY, "RegCreateKeyExW NEW");

    HKEY h_root2 = NULL;
    DWORD disp2 = 0;
    st = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        L"Software\\PortCorpusTest",
        0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_root2, &disp2
    );
    CHECK(st == ERROR_SUCCESS && disp2 == REG_OPENED_EXISTING_KEY, "RegCreateKeyExW EXISTING");
    RegCloseKey(h_root2);

    DWORD dw_in = 0x12345678u;
    uint64_t qw_in = 0x0102030405060708ULL;
    const WCHAR str_in[] = L"HelloRegistry";
    const uint8_t bin_in[5] = { 0xDE, 0xAD, 0xBE, 0xEF, 0x42 };

    CHECK(RegSetValueExW(h_root, L"ValDword", 0, REG_DWORD, (const BYTE *)&dw_in, sizeof(dw_in)) == ERROR_SUCCESS, "set DWORD");
    CHECK(RegSetValueExW(h_root, L"ValQword", 0, REG_QWORD, (const BYTE *)&qw_in, sizeof(qw_in)) == ERROR_SUCCESS, "set QWORD");
    CHECK(RegSetValueExW(h_root, L"ValStr", 0, REG_SZ, (const BYTE *)str_in, sizeof(str_in)) == ERROR_SUCCESS, "set SZ");
    CHECK(RegSetValueExW(h_root, L"ValBin", 0, REG_BINARY, bin_in, sizeof(bin_in)) == ERROR_SUCCESS, "set BINARY");

    DWORD dw_out = 0, cb = sizeof(dw_out);
    CHECK(RegQueryValueExW(h_root, L"ValDword", NULL, &ty, (LPBYTE)&dw_out, &cb) == ERROR_SUCCESS &&
          ty == REG_DWORD && cb == 4 && dw_out == dw_in, "query DWORD");

    uint64_t qw_out = 0;
    cb = sizeof(qw_out);
    CHECK(RegQueryValueExW(h_root, L"ValQword", NULL, &ty, (LPBYTE)&qw_out, &cb) == ERROR_SUCCESS &&
          ty == REG_QWORD && cb == 8 && qw_out == qw_in, "query QWORD");

    /* Buffer too small -> ERROR_MORE_DATA + required size returned */
    WCHAR tiny[2];
    cb = sizeof(tiny);
    st = RegQueryValueExW(h_root, L"ValStr", NULL, &ty, (LPBYTE)tiny, &cb);
    CHECK(st == ERROR_MORE_DATA && cb == sizeof(str_in), "ERROR_MORE_DATA reports required byte size");

    WCHAR str_out[64];
    cb = sizeof(str_out);
    CHECK(RegQueryValueExW(h_root, L"ValStr", NULL, &ty, (LPBYTE)str_out, &cb) == ERROR_SUCCESS &&
          ty == REG_SZ && wcscmp(str_out, str_in) == 0, "query SZ");

    uint8_t bin_out[16];
    cb = sizeof(bin_out);
    CHECK(RegQueryValueExW(h_root, L"ValBin", NULL, &ty, bin_out, &cb) == ERROR_SUCCESS &&
          ty == REG_BINARY && cb == sizeof(bin_in) && memcmp(bin_out, bin_in, sizeof(bin_in)) == 0, "query BINARY");
    printf("CORPUS_REG: hkcu_crud_and_more_data ok\n");

    /* 3. Enum subkeys & values + delete */
    HKEY h_sub_a = NULL, h_sub_b = NULL;
    CHECK(RegCreateKeyExW(h_root, L"SubA", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_sub_a, NULL) == ERROR_SUCCESS, "create SubA");
    CHECK(RegCreateKeyExW(h_root, L"SubB", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_sub_b, NULL) == ERROR_SUCCESS, "create SubB");
    RegCloseKey(h_sub_a);
    RegCloseKey(h_sub_b);

    int saw_a = 0, saw_b = 0;
    for (DWORD i = 0; ; ++i) {
        WCHAR kname[64];
        DWORD klen = 64;
        st = RegEnumKeyExW(h_root, i, kname, &klen, NULL, NULL, NULL, NULL);
        if (st == ERROR_NO_MORE_ITEMS) break;
        CHECK(st == ERROR_SUCCESS, "RegEnumKeyExW");
        if (wcscmp(kname, L"SubA") == 0) saw_a = 1;
        if (wcscmp(kname, L"SubB") == 0) saw_b = 1;
    }
    CHECK(saw_a && saw_b, "RegEnumKeyExW found SubA and SubB");

    int val_count = 0;
    for (DWORD i = 0; ; ++i) {
        WCHAR vname[64];
        DWORD vlen = 64;
        st = RegEnumValueW(h_root, i, vname, &vlen, NULL, NULL, NULL, NULL);
        if (st == ERROR_NO_MORE_ITEMS) break;
        CHECK(st == ERROR_SUCCESS, "RegEnumValueW");
        val_count++;
    }
    CHECK(val_count == 4, "RegEnumValueW found all 4 values");

    CHECK(RegDeleteValueW(h_root, L"ValBin") == ERROR_SUCCESS, "RegDeleteValueW");
    cb = sizeof(bin_out);
    CHECK(RegQueryValueExW(h_root, L"ValBin", NULL, NULL, bin_out, &cb) == ERROR_FILE_NOT_FOUND, "deleted value gone");
    CHECK(RegDeleteKeyW(h_root, L"SubA") == ERROR_SUCCESS, "RegDeleteKeyW SubA");
    CHECK(RegDeleteKeyW(h_root, L"SubB") == ERROR_SUCCESS, "RegDeleteKeyW SubB");
    RegCloseKey(h_root);
    CHECK(RegDeleteKeyW(HKEY_CURRENT_USER, L"Software\\PortCorpusTest") == ERROR_SUCCESS, "RegDeleteKeyW root");
    CHECK(RegOpenKeyExW(HKEY_CURRENT_USER, L"Software\\PortCorpusTest", 0, KEY_READ, &h_missing) == ERROR_FILE_NOT_FOUND, "deleted root gone");

    printf("CORPUS_REG: enum_and_delete ok\n");
    printf("CORPUS_REG: PASS ALL\n");
    fflush(stdout);
    return 0;
}
