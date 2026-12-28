#undef _WIN32_WINNT
#include "check.h"

typedef BOOL(WINAPI *GetCp)(UINT, DWORD, LPCPINFOEXA);
typedef BOOL(CALLBACK *GroupCallback)(DWORD, LPSTR, LPSTR, DWORD, LONG_PTR);
typedef BOOL(WINAPI *EnumGroups)(GroupCallback, DWORD, LONG_PTR);
typedef BOOL(CALLBACK *CalendarCallback)(LPWSTR, DWORD, LPWSTR, LPARAM);
typedef BOOL(WINAPI *EnumCalendar)(CalendarCallback, LPCWSTR, DWORD, LPCWSTR, DWORD, LPARAM);
typedef int(WINAPI *Currency)(LPCWSTR, DWORD, LPCWSTR, const CURRENCYFMTW *, LPWSTR, int);
typedef int(WINAPI *FindEx)(LPCWSTR, DWORD, LPCWSTR, int, LPCWSTR, int, int *, void *, void *, LPARAM);
typedef BOOL(WINAPI *Version)(DWORD, LPCWSTR, void *);
typedef DWORD(WINAPI *ValidVersion)(DWORD, LPCWSTR, const void *);
typedef int(WINAPI *Fold)(DWORD, LPCSTR, int, LPSTR, int);

static GetCp cp_info;
static const LONG_PTR cookie = (LONG_PTR)0x1234567898765432ULL;
static int group_calls, calendar_calls;

static BOOL CALLBACK group(DWORD id, LPSTR num, LPSTR label, DWORD flags, LONG_PTR context) {
    CPINFOEXA cp;
    ++group_calls;
    if (id != 1 || strcmp(num, "1") || !*label || flags != 1 || context != cookie || !cp_info(932, 0, &cp) ||
        cp.MaxCharSize != 2 || cp.CodePage != 932)
        group_calls = -10;
    *num = 0;
    return FALSE;
}

static BOOL CALLBACK calendar(LPWSTR value, DWORD id, LPWSTR reserved, LPARAM context) {
    ++calendar_calls;
    if (wcscmp(value, L"January") || id != 1 || reserved || context != cookie)
        calendar_calls = -10;
    return FALSE;
}

static int found_length(const BYTE *p) {
    int n;
    memcpy(&n, p + 1, sizeof(n));
    return n;
}

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    CHECK(kernel);
    cp_info = (GetCp)GetProcAddress(kernel, "GetCPInfoExA");
    EnumGroups groups = (EnumGroups)GetProcAddress(kernel, "EnumSystemLanguageGroupsA");
    EnumCalendar calendars = (EnumCalendar)GetProcAddress(kernel, "EnumCalendarInfoExEx");
    Currency currency = (Currency)GetProcAddress(kernel, "GetCurrencyFormatEx");
    FindEx find = (FindEx)GetProcAddress(kernel, "FindNLSStringEx");
    Version version = (Version)GetProcAddress(kernel, "GetNLSVersionEx");
    ValidVersion valid = (ValidVersion)GetProcAddress(kernel, "IsValidNLSVersion");
    Fold fold = (Fold)GetProcAddress(kernel, "FoldStringA");
    CHECK(cp_info && groups && calendars && currency && find && version && valid && fold);
    CHECK(groups(group, 1, cookie) && group_calls == 1);
    CHECK(!groups(NULL, 1, cookie) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(calendars(calendar, L"", 1, NULL, 0x15, cookie) && calendar_calls == 1);

    BYTE raw[96];
    memset(raw, 0xcd, sizeof(raw));
    int *found = (int *)(raw + 1);
    CHECK(find(L"en-US", 0x00400000, L"abq\x0307\x0323uote", -1, L"q\x0323\x0307uote", -1, found, NULL, NULL,
               0) == 2);
    CHECK(found_length(raw) == 7 && raw[0] == 0xcd && raw[5] == 0xcd);
    CHECK(find(L"en-US", 0x00800001, L"--Foo--FOO", -1, L"foo", -1, found, NULL, NULL, 0) == 7);
    CHECK(found_length(raw) == 3);
    CHECK(find(NULL, 0x00400000, L"ab", 2, L"a", 1, found, NULL, NULL, cookie) == -1);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && found_length(raw) == 3);
    CHECK(find(NULL, 0x00400000, L"ab", 2, L"a", 1, found, NULL, raw, 0) == -1);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    DWORD info[8] = {32};
    memcpy(raw + 9, info, sizeof(info));
    CHECK(version(1, L"ja-JP", raw + 9));
    memcpy(info, raw + 9, sizeof(info));
    CHECK(info[1] && info[1] == info[2] && info[3] == 0x411 && info[4] == 0x46);
    CHECK(raw[8] == 0xcd && raw[41] == 0xcd);
    info[1] ^= 1;
    CHECK(valid(1, L"en-US", info) == 1);
    info[1] ^= 0x100;
    CHECK(!valid(1, L"en-US", info) && GetLastError() == 0);

    CURRENCYFMTW fmt = {2, 1, 3, L".", L",", 1, 0, L"$"};
    memcpy(raw + 1, &fmt, sizeof(fmt));
    LPWSTR value = (LPWSTR)(raw + 57);
    CHECK(currency(L"en-US", 0, L"-999.995", (const CURRENCYFMTW *)(raw + 1), NULL, 0) == 11);
    CHECK(currency(L"en-US", 0, L"-999.995", (const CURRENCYFMTW *)(raw + 1), value, 11) == 11);
    CHECK(!memcmp(value, L"-$1,000.00", 22) && raw[79] == 0xcd);
    CHECK(fold(0x2000, "A\xc3\x9f", -1, (LPSTR)raw, sizeof(raw)) == 4 && !strcmp((char *)raw, "Ass"));
    puts("PASS kernel_nls");
    return 0;
}
