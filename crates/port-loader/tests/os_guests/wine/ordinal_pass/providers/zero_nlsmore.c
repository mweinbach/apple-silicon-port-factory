#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *pfn_GetNlsSectionName)(UINT, UINT, ULONG, LPSTR, LPSTR, ULONG);
typedef BOOL (WINAPI *pfn_GetCPFileNameFromRegistry)(UINT, LPWSTR, ULONG);
typedef ULONG (WINAPI *pfn_NlsGetCacheUpdateCount)(void);
typedef LONG (WINAPI *pfn_RegSetKeyValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD, LPCVOID, DWORD);
typedef LONG (WINAPI *pfn_RegDeleteKeyValueW)(HKEY, LPCWSTR, LPCWSTR);

static int eq_unaligned_wide(const void *p, const wchar_t *expected) {
    size_t i = 0;
    for (;;) {
        unsigned short u = 0;
        memcpy(&u, (const unsigned char *)p + i * 2, 2);
        if (u != (unsigned short)expected[i]) return 0;
        if (u == 0) return 1;
        i++;
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb = LoadLibraryW(L"kernelbase.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 && kb && adv);

    pfn_GetNlsSectionName get_sec =
        (pfn_GetNlsSectionName)GetProcAddress(k32, "GetNlsSectionName");
    pfn_GetCPFileNameFromRegistry get_cp_file =
        (pfn_GetCPFileNameFromRegistry)GetProcAddress(kb, "GetCPFileNameFromRegistry");
    pfn_NlsGetCacheUpdateCount get_count =
        (pfn_NlsGetCacheUpdateCount)GetProcAddress(kb, "NlsGetCacheUpdateCount");
    pfn_RegSetKeyValueW reg_set =
        (pfn_RegSetKeyValueW)GetProcAddress(adv, "RegSetKeyValueW");
    pfn_RegDeleteKeyValueW reg_del =
        (pfn_RegDeleteKeyValueW)GetProcAddress(adv, "RegDeleteKeyValueW");
    CHECK(get_sec && get_cp_file && get_count && reg_set && reg_del);

    /* 1. kernel32!GetNlsSectionName */
    unsigned char base_raw[40];
    unsigned char dst_raw[64];
    memset(base_raw, 0xAA, sizeof(base_raw));
    memset(dst_raw, 0xCC, sizeof(dst_raw));
    memcpy(base_raw + 1, "\\Nls\\NlsSectionCP", 18);
    char *base_odd = (char *)(base_raw + 1);
    char *dst_odd = (char *)(dst_raw + 1);

    CHECK(get_sec(1252, 10, 0, base_odd, dst_odd, 32));
    CHECK(strcmp(dst_odd, "\\Nls\\NlsSectionCP1252") == 0);
    CHECK(dst_raw[0] == 0xCC);

    CHECK(get_sec(437, 0, 0, base_odd, dst_odd, 32));
    CHECK(strcmp(dst_odd, "\\Nls\\NlsSectionCP437") == 0);

    CHECK(get_sec(0x409, 16, 8, "\\NLS\\NlsSectionSORTKEY", dst_odd, 40));
    CHECK(strcmp(dst_odd, "\\NLS\\NlsSectionSORTKEY00000409") == 0);

    CHECK(get_sec(10, 2, 0, "B", dst_odd, 16));
    CHECK(strcmp(dst_odd, "B1010") == 0);
    CHECK(get_sec(64, 8, 0, "O", dst_odd, 16));
    CHECK(strcmp(dst_odd, "O100") == 0);

    /* Exact capacity vs 1-byte-short error without mutating buffer. */
    memset(dst_raw, 0xEE, sizeof(dst_raw));
    CHECK(!get_sec(1252, 10, 0, base_odd, dst_odd, 21));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(dst_raw[1] == 0xEE);
    CHECK(get_sec(1252, 10, 0, base_odd, dst_odd, 22));
    CHECK(strcmp(dst_odd, "\\Nls\\NlsSectionCP1252") == 0);
    CHECK(dst_raw[0] == 0xEE && dst_raw[23] == 0xEE);

    CHECK(!get_sec(1252, 3, 0, base_odd, dst_odd, 32) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!get_sec(1252, 10, 33, base_odd, dst_odd, 32) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!get_sec(1252, 10, 0, NULL, dst_odd, 32) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!get_sec(1252, 10, 0, base_odd, NULL, 32) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!get_sec(1252, 10, 0, base_odd, dst_odd, 0) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);

    /* 2. kernelbase!GetCPFileNameFromRegistry */
    CHECK(get_cp_file(1252, NULL, 0));
    CHECK(get_cp_file(932, NULL, 0));
    CHECK(!get_cp_file(0, NULL, 0));
    CHECK(!get_cp_file(42, NULL, 0));
    CHECK(!get_cp_file(65000, NULL, 0));
    CHECK(!get_cp_file(65001, NULL, 0));
    CHECK(!get_cp_file(999999, NULL, 0));

    unsigned char wraw[66];
    memset(wraw, 0xDD, sizeof(wraw));
    LPWSTR wodd = (LPWSTR)(wraw + 1);
    CHECK(get_cp_file(1252, wodd, 32));
    CHECK(eq_unaligned_wide(wodd, L"c_1252.nls"));
    CHECK(wraw[0] == 0xDD && wraw[65] == 0xDD);

    CHECK(get_cp_file(37, wodd, 32));
    CHECK(eq_unaligned_wide(wodd, L"c_037.nls"));
    CHECK(get_cp_file(932, wodd, 32));
    CHECK(eq_unaligned_wide(wodd, L"c_932.nls"));

    /* Truncation stays NUL-terminated; zero capacity fails. */
    CHECK(get_cp_file(1252, wodd, 5));
    CHECK(eq_unaligned_wide(wodd, L"c_12"));
    CHECK(!get_cp_file(1252, wodd, 0) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);

    /* Guest registry override, empty disable, non-REG_SZ rejection, and cleanup. */
    const wchar_t *subkey = L"SYSTEM\\CurrentControlSet\\Control\\Nls\\CodePage";
    const wchar_t *cp_name = L"54321";
    const wchar_t *custom = L"c_54321.nls";
    CHECK(reg_set(HKEY_LOCAL_MACHINE, subkey, cp_name, REG_SZ, custom,
                  (DWORD)((wcslen(custom) + 1) * sizeof(wchar_t))) == ERROR_SUCCESS);
    CHECK(get_cp_file(54321, wodd, 32));
    CHECK(eq_unaligned_wide(wodd, L"c_54321.nls"));

    const wchar_t empty_sz[1] = {0};
    CHECK(reg_set(HKEY_LOCAL_MACHINE, subkey, cp_name, REG_SZ, empty_sz, sizeof(empty_sz)) == ERROR_SUCCESS);
    CHECK(!get_cp_file(54321, wodd, 32));

    DWORD bad_type = 42;
    CHECK(reg_set(HKEY_LOCAL_MACHINE, subkey, cp_name, REG_DWORD, &bad_type, sizeof(bad_type)) == ERROR_SUCCESS);
    CHECK(!get_cp_file(54321, wodd, 32));

    CHECK(reg_del(HKEY_LOCAL_MACHINE, subkey, cp_name) == ERROR_SUCCESS);
    CHECK(!get_cp_file(54321, wodd, 32));

    /* 3. kernelbase!NlsGetCacheUpdateCount */
    ULONG count0 = get_count();
    CHECK(count0 >= 1);
    CHECK(get_count() == count0);
    BOOL (WINAPI *invalidate)(void) = (void *)GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "InvalidateNLSCache");
    CHECK(invalidate && invalidate() && get_count() == count0 + 1);

    puts("PASS zero_nlsmore");
    return 0;
}
