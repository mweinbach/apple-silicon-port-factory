// Verified Win64 dynamic guest test for setupapi!FreeStringArray,
// setupapi!LookUpStringInTable, setupapi!DelimStringToMultiSz, and
// setupapi!MultiSzFromSearchControl.
// Strictly guest-local; restores any temporary guest registry and environment
// state before exiting.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS 0u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif
#ifndef INFINFO_DEFAULT_SEARCH
#define INFINFO_DEFAULT_SEARCH 3u
#endif
#ifndef INFINFO_REVERSE_DEFAULT_SEARCH
#define INFINFO_REVERSE_DEFAULT_SEARCH 4u
#endif

#define SEARCH_CONTROL_DEVICE_PATH  0xFFFFFFFFu
#define SEARCH_CONTROL_INF_DIR_ONLY 0xFFFFFFFEu

typedef VOID  (WINAPI *FreeStringArrayFn)(LPWSTR *, DWORD);
typedef BOOL  (WINAPI *LookUpStringInTableFn)(const void *, PCWSTR, UINT_PTR *);
typedef DWORD (WINAPI *DelimStringToMultiSzFn)(PWSTR, DWORD, WCHAR);
typedef DWORD (WINAPI *MultiSzFromSearchControlFn)(DWORD, PWSTR, DWORD, PDWORD);

typedef DWORD  (WINAPI *QueryMultiSzValueToArrayFn)(HKEY, PCWSTR, PCWSTR, LPWSTR **, PDWORD, BOOL);
typedef DWORD  (WINAPI *SetArrayToMultiSzValueFn)(HKEY, PCWSTR, PCWSTR, const PCWSTR *, DWORD);
typedef LPVOID (WINAPI *MyMallocFn)(DWORD);
typedef LPWSTR (WINAPI *DuplicateStringFn)(PCWSTR);

typedef LONG (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LONG (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegDeleteKeyWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

static int check_multisz_items(const WCHAR *buf, size_t cap,
                               const WCHAR *const *expected, size_t expected_count) {
    size_t pos = 0;
    size_t idx = 0;
    while (pos < cap && buf[pos] != 0) {
        size_t start = pos;
        while (pos < cap && buf[pos] != 0) {
            pos++;
        }
        CHECK(pos < cap);
        CHECK(idx < expected_count);
        CHECK(wcscmp(buf + start, expected[idx]) == 0);
        idx++;
        pos++;
    }
    CHECK(pos < cap && buf[pos] == 0);
    CHECK(idx == expected_count);
    return 0;
}

int main(void) {
    HMODULE k32   = GetModuleHandleA("kernel32.dll");
    HMODULE setup = LoadLibraryA("setupapi.dll");
    HMODULE adv   = LoadLibraryA("advapi32.dll");
    CHECK(k32 && setup && adv);
    CHECK(is_port_builtin(k32) && is_port_builtin(setup) && is_port_builtin(adv));

    BIND(setup, FreeStringArray,          FreeStringArrayFn);
    BIND(setup, LookUpStringInTable,      LookUpStringInTableFn);
    BIND(setup, DelimStringToMultiSz,     DelimStringToMultiSzFn);
    BIND(setup, MultiSzFromSearchControl, MultiSzFromSearchControlFn);
    BIND(setup, QueryMultiSzValueToArray, QueryMultiSzValueToArrayFn);
    BIND(setup, SetArrayToMultiSzValue,   SetArrayToMultiSzValueFn);
    BIND(setup, MyMalloc,                 MyMallocFn);
    BIND(setup, DuplicateString,          DuplicateStringFn);

    BIND(adv, RegCreateKeyExW,  RegCreateKeyExWFn);
    BIND(adv, RegOpenKeyExW,    RegOpenKeyExWFn);
    BIND(adv, RegQueryValueExW, RegQueryValueExWFn);
    BIND(adv, RegSetValueExW,   RegSetValueExWFn);
    BIND(adv, RegDeleteValueW,  RegDeleteValueWFn);
    BIND(adv, RegDeleteKeyW,    RegDeleteKeyWFn);
    BIND(adv, RegCloseKey,      RegCloseKeyFn);

    // 1. FreeStringArray: null/invalid pointers + round-trip with QueryMultiSzValueToArray.
    FreeStringArray(NULL, 0);
    FreeStringArray(NULL, 3);
    FreeStringArray((LPWSTR *)(uintptr_t)0x1000u, 0);
    FreeStringArray((LPWSTR *)(uintptr_t)0x1000u, 2);

    {
        const WCHAR *sub = L"Software\\PortZeroText71Free";
        const WCHAR *val = L"Entries";
        const WCHAR *missing = L"AbsentEntries";
        const WCHAR *items[2] = { L"FirstItem", L"SecondItem" };
        CHECK(SetArrayToMultiSzValue(HKEY_CURRENT_USER, sub, val, items, 2) == ERROR_SUCCESS);

        LPWSTR *arr = NULL;
        DWORD count = 0;
        CHECK(QueryMultiSzValueToArray(HKEY_CURRENT_USER, sub, val, &arr, &count, TRUE) == ERROR_SUCCESS);
        CHECK(count == 2 && arr != NULL);
        CHECK(wcscmp(arr[0], L"FirstItem") == 0);
        CHECK(wcscmp(arr[1], L"SecondItem") == 0);
        FreeStringArray(arr, count);

        LPWSTR *empty_arr = NULL;
        DWORD empty_cnt = 9;
        CHECK(QueryMultiSzValueToArray(HKEY_CURRENT_USER, sub, missing, &empty_arr, &empty_cnt, FALSE) == ERROR_SUCCESS);
        CHECK(empty_cnt == 0 && empty_arr != NULL);
        FreeStringArray(empty_arr, empty_cnt);

        LPWSTR *manual = (LPWSTR *)MyMalloc((DWORD)(3 * sizeof(LPWSTR)));
        CHECK(manual != NULL);
        manual[0] = DuplicateString(L"One");
        manual[1] = NULL;
        manual[2] = DuplicateString(L"Three");
        CHECK(manual[0] != NULL && manual[2] != NULL);
        FreeStringArray(manual, 3);

        (void)RegDeleteKeyW(HKEY_CURRENT_USER, sub);
    }

    // 2. LookUpStringInTable: case-insensitive match, 64-bit payload, unaligned table & output.
    {
        const WCHAR *s0 = L"UpperFilters";
        const WCHAR *s1 = L"LowerFilters";
        const WCHAR *s2 = L"Security";
        const UINT_PTR v0 = (UINT_PTR)0x1122334455667788ULL;
        const UINT_PTR v1 = (UINT_PTR)0xFEDCBA9876543210ULL;
        const UINT_PTR v2 = (UINT_PTR)0x00000000CAFEBABEULL;

        unsigned char raw_table[1 + 4 * 16 + 1];
        memset(raw_table, 0x5A, sizeof(raw_table));
        unsigned char *tbl = raw_table + 1;
        const WCHAR *null_w = NULL;
        UINT_PTR zero_v = 0;

        memcpy(tbl + 0,  &s0,     sizeof(s0));
        memcpy(tbl + 8,  &v0,     sizeof(v0));
        memcpy(tbl + 16, &s1,     sizeof(s1));
        memcpy(tbl + 24, &v1,     sizeof(v1));
        memcpy(tbl + 32, &s2,     sizeof(s2));
        memcpy(tbl + 40, &v2,     sizeof(v2));
        memcpy(tbl + 48, &null_w, sizeof(null_w));
        memcpy(tbl + 56, &zero_v, sizeof(zero_v));

        unsigned char raw_out[1 + sizeof(UINT_PTR) + 1];
        memset(raw_out, 0xA5, sizeof(raw_out));
        UINT_PTR sentinel_val = (UINT_PTR)0x13572468ACE00001ULL;
        memcpy(raw_out + 1, &sentinel_val, sizeof(sentinel_val));

        CHECK(LookUpStringInTable(tbl, L"lowerfilters", (UINT_PTR *)(void *)(raw_out + 1)) == TRUE);
        CHECK(raw_out[0] == 0xA5 && raw_out[1 + sizeof(UINT_PTR)] == 0xA5);
        UINT_PTR got_v = 0;
        memcpy(&got_v, raw_out + 1, sizeof(got_v));
        CHECK(got_v == v1);

        // Miss leaves *Data unchanged.
        CHECK(LookUpStringInTable(tbl, L"NoSuchEntry", (UINT_PTR *)(void *)(raw_out + 1)) == FALSE);
        memcpy(&got_v, raw_out + 1, sizeof(got_v));
        CHECK(got_v == v1);

        // Null / invalid pointer rejection.
        CHECK(LookUpStringInTable(NULL, L"UpperFilters", (UINT_PTR *)(void *)(raw_out + 1)) == FALSE);
        CHECK(LookUpStringInTable(tbl, NULL, (UINT_PTR *)(void *)(raw_out + 1)) == FALSE);
        CHECK(LookUpStringInTable(tbl, L"UpperFilters", NULL) == FALSE);
        CHECK(LookUpStringInTable((const void *)(uintptr_t)0x1000u, L"UpperFilters",
                                  (UINT_PTR *)(void *)(raw_out + 1)) == FALSE);
    }

    // 3. DelimStringToMultiSz: quotes, whitespace, empty segments, custom delimiter, unaligned buffer.
    {
        SetLastError(0);
        CHECK(DelimStringToMultiSz(NULL, 8, L';') == 0);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        const WCHAR *src = L"  alpha ; \"beta;gamma\" ; ;  delta  ";
        size_t src_len = wcslen(src) + 1;
        unsigned char raw_buf[1 + 64 * sizeof(WCHAR) + 1];
        memset(raw_buf, 0xC3, sizeof(raw_buf));
        memcpy(raw_buf + 1, src, src_len * sizeof(WCHAR));

        DWORD count = DelimStringToMultiSz((PWSTR)(void *)(raw_buf + 1), (DWORD)src_len, L';');
        CHECK(count == 3);
        CHECK(raw_buf[0] == 0xC3 && raw_buf[sizeof(raw_buf) - 1] == 0xC3);
        WCHAR aligned[64];
        memset(aligned, 0, sizeof(aligned));
        memcpy(aligned, raw_buf + 1, (src_len + 2) * sizeof(WCHAR));
        const WCHAR *exp_semi[3] = { L"alpha", L"beta;gamma", L"delta" };
        CHECK(check_multisz_items(aligned, 64, exp_semi, 3) == 0);

        WCHAR comma_buf[64];
        memset(comma_buf, 0, sizeof(comma_buf));
        wcscpy(comma_buf, L" one , \"two,three\" , four ");
        CHECK(DelimStringToMultiSz(comma_buf, (DWORD)(wcslen(comma_buf) + 1), L',') == 3);
        const WCHAR *exp_comma[3] = { L"one", L"two,three", L"four" };
        CHECK(check_multisz_items(comma_buf, 64, exp_comma, 3) == 0);

        WCHAR empty_buf[16];
        memset(empty_buf, 0, sizeof(empty_buf));
        wcscpy(empty_buf, L"  ; ; \"\" ");
        CHECK(DelimStringToMultiSz(empty_buf, (DWORD)(wcslen(empty_buf) + 1), L';') == 1);
        CHECK(empty_buf[0] == 0 && empty_buf[1] == 0);
    }

    // 4. MultiSzFromSearchControl: defaults, reverse defaults, inf-only, DevicePath expansion & fallback.
    {
        WCHAR dummy[8] = { 0 };
        DWORD req = 0x5555u;
        CHECK(MultiSzFromSearchControl(INFINFO_DEFAULT_SEARCH, NULL, 8, &req) == ERROR_INVALID_PARAMETER);
        CHECK(MultiSzFromSearchControl(5, dummy, 8, &req) == ERROR_INVALID_PARAMETER);
        CHECK(req == 0x5555u);

        CHECK(MultiSzFromSearchControl(INFINFO_DEFAULT_SEARCH, dummy, 0, &req) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(req > 4 && req < 256);

        WCHAR def_buf[256];
        memset(def_buf, 0, sizeof(def_buf));
        DWORD got_req = 0;
        CHECK(MultiSzFromSearchControl(INFINFO_DEFAULT_SEARCH, def_buf, req, &got_req) == ERROR_SUCCESS);
        CHECK(got_req == req);
        const WCHAR *exp_def[2] = { L"C:\\Windows\\inf", L"C:\\Windows\\system32" };
        CHECK(check_multisz_items(def_buf, 256, exp_def, 2) == 0);

        // Reverse default search with unaligned ReturnBuffer and unaligned RequiredSize.
        unsigned char raw_rev[1 + 256 * sizeof(WCHAR) + 1];
        unsigned char raw_req[1 + sizeof(DWORD) + 1];
        memset(raw_rev, 0x99, sizeof(raw_rev));
        memset(raw_req, 0x77, sizeof(raw_req));
        CHECK(MultiSzFromSearchControl(
                  INFINFO_REVERSE_DEFAULT_SEARCH,
                  (PWSTR)(void *)(raw_rev + 1),
                  256,
                  (PDWORD)(void *)(raw_req + 1)) == ERROR_SUCCESS);
        CHECK(raw_rev[0] == 0x99 && raw_rev[sizeof(raw_rev) - 1] == 0x99);
        CHECK(raw_req[0] == 0x77 && raw_req[sizeof(raw_req) - 1] == 0x77);
        DWORD rev_req = 0;
        memcpy(&rev_req, raw_req + 1, sizeof(rev_req));
        CHECK(rev_req == req);
        WCHAR rev_buf[256];
        memset(rev_buf, 0, sizeof(rev_buf));
        memcpy(rev_buf, raw_rev + 1, rev_req * sizeof(WCHAR));
        const WCHAR *exp_rev[2] = { L"C:\\Windows\\system32", L"C:\\Windows\\inf" };
        CHECK(check_multisz_items(rev_buf, 256, exp_rev, 2) == 0);

        // 0xFFFFFFFE: INF directory only.
        WCHAR inf_buf[128];
        memset(inf_buf, 0, sizeof(inf_buf));
        CHECK(MultiSzFromSearchControl(SEARCH_CONTROL_INF_DIR_ONLY, inf_buf, 128, &got_req) == ERROR_SUCCESS);
        const WCHAR *exp_inf[1] = { L"C:\\Windows\\inf" };
        CHECK(check_multisz_items(inf_buf, 128, exp_inf, 1) == 0);

        // 0xFFFFFFFF: save & restore HKLM\Software\Microsoft\Windows\CurrentVersion\DevicePath.
        const WCHAR *cv_key = L"Software\\Microsoft\\Windows\\CurrentVersion";
        const WCHAR *dp_val = L"DevicePath";
        BOOL had_saved = FALSE;
        DWORD saved_ty = 0;
        BYTE saved_data[2048];
        DWORD saved_len = sizeof(saved_data);
        HKEY hcv = NULL;
        if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, cv_key, 0, KEY_READ, &hcv) == ERROR_SUCCESS) {
            if (RegQueryValueExW(hcv, dp_val, NULL, &saved_ty, saved_data, &saved_len) == ERROR_SUCCESS) {
                had_saved = TRUE;
            }
            RegCloseKey(hcv);
            hcv = NULL;
        }

        CHECK(SetEnvironmentVariableW(L"PORT_TEXT71_GUEST_ROOT", L"C:\\GuestRoot71"));
        DWORD disp = 0;
        CHECK(RegCreateKeyExW(HKEY_LOCAL_MACHINE, cv_key, 0, NULL, 0, KEY_WRITE, NULL, &hcv, &disp) == ERROR_SUCCESS);

        const WCHAR *exp_str = L"%PORT_TEXT71_GUEST_ROOT%\\inf\\; \"%PORT_TEXT71_GUEST_ROOT%\\sub;dir\\\" ; ; C:\\Plain\\";
        CHECK(RegSetValueExW(hcv, dp_val, 0, REG_EXPAND_SZ,
                             (const BYTE *)exp_str, (DWORD)((wcslen(exp_str) + 1) * sizeof(WCHAR))) == ERROR_SUCCESS);

        DWORD dp_req = 0;
        WCHAR dp_buf[256];
        memset(dp_buf, 0, sizeof(dp_buf));
        CHECK(MultiSzFromSearchControl(SEARCH_CONTROL_DEVICE_PATH, dp_buf, 0, &dp_req) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(dp_req > 10 && dp_req < 256);
        CHECK(MultiSzFromSearchControl(SEARCH_CONTROL_DEVICE_PATH, dp_buf, dp_req, &dp_req) == ERROR_SUCCESS);
        const WCHAR *exp_dp[3] = { L"C:\\GuestRoot71\\inf", L"C:\\GuestRoot71\\sub;dir", L"C:\\Plain" };
        CHECK(check_multisz_items(dp_buf, 256, exp_dp, 3) == 0);

        // REG_SZ keeps %...% literal and strips trailing backslash.
        const WCHAR *lit_str = L"%PORT_TEXT71_GUEST_ROOT%\\raw\\;C:\\DirTwo\\";
        CHECK(RegSetValueExW(hcv, dp_val, 0, REG_SZ,
                             (const BYTE *)lit_str, (DWORD)((wcslen(lit_str) + 1) * sizeof(WCHAR))) == ERROR_SUCCESS);
        memset(dp_buf, 0, sizeof(dp_buf));
        CHECK(MultiSzFromSearchControl(SEARCH_CONTROL_DEVICE_PATH, dp_buf, 256, &dp_req) == ERROR_SUCCESS);
        const WCHAR *exp_lit[2] = { L"%PORT_TEXT71_GUEST_ROOT%\\raw", L"C:\\DirTwo" };
        CHECK(check_multisz_items(dp_buf, 256, exp_lit, 2) == 0);

        // Wrong type (REG_DWORD) and missing value fall back to [C:\Windows\inf].
        DWORD bad_dw = 7u;
        CHECK(RegSetValueExW(hcv, dp_val, 0, REG_DWORD, (const BYTE *)&bad_dw, sizeof(bad_dw)) == ERROR_SUCCESS);
        memset(dp_buf, 0, sizeof(dp_buf));
        CHECK(MultiSzFromSearchControl(SEARCH_CONTROL_DEVICE_PATH, dp_buf, 256, &dp_req) == ERROR_SUCCESS);
        CHECK(check_multisz_items(dp_buf, 256, exp_inf, 1) == 0);

        (void)RegDeleteValueW(hcv, dp_val);
        memset(dp_buf, 0, sizeof(dp_buf));
        CHECK(MultiSzFromSearchControl(SEARCH_CONTROL_DEVICE_PATH, dp_buf, 256, &dp_req) == ERROR_SUCCESS);
        CHECK(check_multisz_items(dp_buf, 256, exp_inf, 1) == 0);

        // Restore original DevicePath and clear temporary env var.
        if (had_saved) {
            (void)RegSetValueExW(hcv, dp_val, 0, saved_ty, saved_data, saved_len);
        }
        RegCloseKey(hcv);
        (void)SetEnvironmentVariableW(L"PORT_TEXT71_GUEST_ROOT", NULL);
    }

    puts("PASS zero_text71");
    return 0;
}
