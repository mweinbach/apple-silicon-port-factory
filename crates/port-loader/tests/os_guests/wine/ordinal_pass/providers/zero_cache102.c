// Dynamic Win64 guest test for verified Windows 7 SP1 x64 kernelbase.dll
// TzSpecificCache invalidation and real timezone consumer integration:
//   InvalidateTzSpecificCache           (Win7 SP1 x64 ord #388, RVA 0x3d890)
//   GetTimeZoneInformationForYear       (consumer: year-specific rule cache)
//   SystemTimeToTzSpecificLocalTime{Ex} (consumer: zone + cutover cache)
//   TzSpecificLocalTimeToSystemTime{Ex} (consumer: zone + cutover cache)
// Verifies LastError preservation, 4-slot ring wrap-around, live guest registry
// mutation & RegOverridePredefKey generation invalidation, unaligned buffers,
// and 0x4000-stride PAGE_NOACCESS / PAGE_READONLY guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

_Static_assert(sizeof(SYSTEMTIME) == 16, "SYSTEMTIME size");
_Static_assert(sizeof(TIME_ZONE_INFORMATION) == 172, "TIME_ZONE_INFORMATION size");
_Static_assert(sizeof(DYNAMIC_TIME_ZONE_INFORMATION) == 432, "DYNAMIC_TIME_ZONE_INFORMATION size");
_Static_assert(offsetof(DYNAMIC_TIME_ZONE_INFORMATION, TimeZoneKeyName) == 172, "TimeZoneKeyName offset");
_Static_assert(
    offsetof(DYNAMIC_TIME_ZONE_INFORMATION, DynamicDaylightTimeDisabled) == 428,
    "DynamicDaylightTimeDisabled offset"
);

typedef VOID  (WINAPI *InvalidateTzSpecificCacheFn)(VOID);
typedef BOOL  (WINAPI *GetTimeZoneInformationForYearFn)(
    USHORT, PDYNAMIC_TIME_ZONE_INFORMATION, LPTIME_ZONE_INFORMATION
);
typedef BOOL  (WINAPI *SystemTimeToTzSpecificLocalTimeFn)(
    const TIME_ZONE_INFORMATION *, const SYSTEMTIME *, LPSYSTEMTIME
);
typedef BOOL  (WINAPI *TzSpecificLocalTimeToSystemTimeFn)(
    const TIME_ZONE_INFORMATION *, const SYSTEMTIME *, LPSYSTEMTIME
);
typedef BOOL  (WINAPI *SystemTimeToTzSpecificLocalTimeExFn)(
    const DYNAMIC_TIME_ZONE_INFORMATION *, const SYSTEMTIME *, LPSYSTEMTIME
);
typedef BOOL  (WINAPI *TzSpecificLocalTimeToSystemTimeExFn)(
    const DYNAMIC_TIME_ZONE_INFORMATION *, const SYSTEMTIME *, LPSYSTEMTIME
);
typedef DWORD (WINAPI *GetDynamicTimeZoneInformationFn)(PDYNAMIC_TIME_ZONE_INFORMATION);
typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD
);
typedef LSTATUS (WINAPI *RegDeleteTreeWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);
typedef LSTATUS (WINAPI *RegOverridePredefKeyFn)(HKEY, HKEY);

static void init_dtzi(
    DYNAMIC_TIME_ZONE_INFORMATION *out,
    const wchar_t *key_name,
    BOOLEAN dynamic_disabled
) {
    memset(out, 0, sizeof(*out));
    if (key_name) {
        size_t len = wcslen(key_name);
        if (len >= 128) len = 127;
        memcpy(out->TimeZoneKeyName, key_name, (len + 1) * sizeof(wchar_t));
    }
    out->DynamicDaylightTimeDisabled = dynamic_disabled;
}

static void encode_reg_tzi(BYTE raw[44], int32_t bias, int32_t std_bias, int32_t dlt_bias) {
    memset(raw, 0, 44);
    memcpy(raw + 0, &bias, 4);
    memcpy(raw + 4, &std_bias, 4);
    memcpy(raw + 8, &dlt_bias, 4);
}

static int write_custom_zone(
    RegCreateKeyExWFn pRegCreateKeyExW,
    RegSetValueExWFn pRegSetValueExW,
    RegCloseKeyFn pRegCloseKey,
    HKEY root,
    const wchar_t *subkey,
    int32_t base_bias,
    int32_t year_2024_bias
) {
    HKEY hkey = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
        root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, &disp
    ) == ERROR_SUCCESS);

    static const wchar_t std_name[] = L"PortCache102 Std";
    static const wchar_t dlt_name[] = L"PortCache102 Dlt";
    BYTE tzi_base[44];
    encode_reg_tzi(tzi_base, base_bias, 0, 0);

    CHECK(pRegSetValueExW(
        hkey, L"Std", 0, REG_SZ, (const BYTE *)std_name, (DWORD)sizeof(std_name)
    ) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(
        hkey, L"Dlt", 0, REG_SZ, (const BYTE *)dlt_name, (DWORD)sizeof(dlt_name)
    ) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(
        hkey, L"TZI", 0, REG_BINARY, tzi_base, (DWORD)sizeof(tzi_base)
    ) == ERROR_SUCCESS);

    HKEY hdyn = NULL;
    CHECK(pRegCreateKeyExW(
        hkey, L"Dynamic DST", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hdyn, &disp
    ) == ERROR_SUCCESS);

    DWORD year_bound = 2024u;
    BYTE tzi_2024[44];
    encode_reg_tzi(tzi_2024, year_2024_bias, 0, 0);
    CHECK(pRegSetValueExW(
        hdyn, L"FirstEntry", 0, REG_DWORD, (const BYTE *)&year_bound, sizeof(year_bound)
    ) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(
        hdyn, L"LastEntry", 0, REG_DWORD, (const BYTE *)&year_bound, sizeof(year_bound)
    ) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(
        hdyn, L"2024", 0, REG_BINARY, tzi_2024, (DWORD)sizeof(tzi_2024)
    ) == ERROR_SUCCESS);

    CHECK(pRegCloseKey(hdyn) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);
    return 0;
}

int main(void) {
    HMODULE kb  = LoadLibraryA("kernelbase.dll");
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(kb && k32 && adv && is_port_builtin(kb) && is_port_builtin(k32) && is_port_builtin(adv));

    BIND(kb,  InvalidateTzSpecificCache,          InvalidateTzSpecificCacheFn);
    BIND(kb,  GetTimeZoneInformationForYear,      GetTimeZoneInformationForYearFn);
    BIND(kb,  SystemTimeToTzSpecificLocalTime,    SystemTimeToTzSpecificLocalTimeFn);
    BIND(kb,  TzSpecificLocalTimeToSystemTime,    TzSpecificLocalTimeToSystemTimeFn);
    BIND(kb,  SystemTimeToTzSpecificLocalTimeEx,  SystemTimeToTzSpecificLocalTimeExFn);
    BIND(kb,  TzSpecificLocalTimeToSystemTimeEx,  TzSpecificLocalTimeToSystemTimeExFn);
    BIND(kb,  GetDynamicTimeZoneInformation,      GetDynamicTimeZoneInformationFn);
    BIND(adv, RegCreateKeyExW,                    RegCreateKeyExWFn);
    BIND(adv, RegSetValueExW,                     RegSetValueExWFn);
    BIND(adv, RegDeleteTreeW,                     RegDeleteTreeWFn);
    BIND(adv, RegCloseKey,                        RegCloseKeyFn);
    BIND(adv, RegOverridePredefKey,               RegOverridePredefKeyFn);

    /* 1. InvalidateTzSpecificCache on cold/empty cache preserves LastError. */
    SetLastError(0x13572468u);
    pInvalidateTzSpecificCache();
    CHECK(GetLastError() == 0x13572468u);
    pInvalidateTzSpecificCache();
    CHECK(GetLastError() == 0x13572468u);

    /* 2. Real consumer population, warm repeat, 4-slot ring fill & wrap-around, invalidation. */
    DYNAMIC_TIME_ZONE_INFORMATION pst, pst_upper, pst_nodst, easter;
    init_dtzi(&pst,       L"Pacific Standard Time", FALSE);
    init_dtzi(&pst_upper, L"PACIFIC STANDARD TIME", FALSE);
    init_dtzi(&pst_nodst, L"Pacific Standard Time", TRUE);
    init_dtzi(&easter,    L"Easter Island Standard Time", FALSE);

    TIME_ZONE_INFORMATION tzi_2006, tzi_2024, tzi_repeat, tzi_nodst, tzi_e;
    CHECK(pGetTimeZoneInformationForYear(2006, &pst, &tzi_2006));
    CHECK(tzi_2006.Bias == 480 && tzi_2006.DaylightDate.wMonth == 4 && tzi_2006.StandardDate.wMonth == 10);

    CHECK(pGetTimeZoneInformationForYear(2024, &pst, &tzi_2024));
    CHECK(tzi_2024.Bias == 480 && tzi_2024.DaylightDate.wMonth == 3 && tzi_2024.StandardDate.wMonth == 11);

    /* Warm case-insensitive repeat must match cached 2024 entry identically. */
    memset(&tzi_repeat, 0xCC, sizeof(tzi_repeat));
    CHECK(pGetTimeZoneInformationForYear(2024, &pst_upper, &tzi_repeat));
    CHECK(memcmp(&tzi_2024, &tzi_repeat, sizeof(tzi_2024)) == 0);

    /* DynamicDaylightTimeDisabled = TRUE must not collide with dynamic-enabled 2006 slot. */
    CHECK(pGetTimeZoneInformationForYear(2006, &pst_nodst, &tzi_nodst));
    CHECK(tzi_nodst.DaylightDate.wMonth == 3 && tzi_nodst.StandardDate.wMonth == 11);

    /* Fill beyond 4 slots (wrap-around) with Easter Island 2014/2015/2016. */
    CHECK(pGetTimeZoneInformationForYear(2014, &easter, &tzi_e));
    CHECK(tzi_e.Bias == 360 && tzi_e.StandardDate.wMonth == 4 && tzi_e.DaylightDate.wMonth == 9);
    CHECK(pGetTimeZoneInformationForYear(2015, &easter, &tzi_e));
    CHECK(tzi_e.Bias == 300 && tzi_e.StandardDate.wMonth == 0 && tzi_e.DaylightDate.wMonth == 0);
    CHECK(pGetTimeZoneInformationForYear(2016, &easter, &tzi_e));
    CHECK(tzi_e.Bias == 360 && tzi_e.StandardDate.wMonth == 5 && tzi_e.DaylightDate.wMonth == 8);

    /* Exercise Ex and non-Ex conversions (zone + cutover caches) before & after invalidation. */
    SYSTEMTIME utc_2006 = { 2006, 3, 0, 24, 12, 0, 0, 0 };
    SYSTEMTIME utc_2024 = { 2024, 3, 0, 24, 12, 0, 0, 0 };
    SYSTEMTIME local = { 0 }, back = { 0 };
    CHECK(pSystemTimeToTzSpecificLocalTimeEx(&pst, &utc_2006, &local));
    CHECK(local.wHour == 4);
    CHECK(pTzSpecificLocalTimeToSystemTimeEx(&pst, &local, &back));
    CHECK(back.wYear == 2006 && back.wMonth == 3 && back.wDay == 24 && back.wHour == 12);

    CHECK(pSystemTimeToTzSpecificLocalTimeEx(&pst, &utc_2024, &local));
    CHECK(local.wHour == 5);
    CHECK(pTzSpecificLocalTimeToSystemTimeEx(&pst, &local, &back));
    CHECK(back.wYear == 2024 && back.wMonth == 3 && back.wDay == 24 && back.wHour == 12);

    /* Non-Ex explicit TZI and NULL local default zone conversions. */
    CHECK(pSystemTimeToTzSpecificLocalTime(&tzi_2024, &utc_2024, &local));
    CHECK(local.wHour == 5);
    CHECK(pTzSpecificLocalTimeToSystemTime(&tzi_2024, &local, &back));
    CHECK(back.wHour == 12);
    CHECK(pSystemTimeToTzSpecificLocalTime(NULL, &utc_2024, &local));
    CHECK(pTzSpecificLocalTimeToSystemTime(NULL, &local, &back));
    CHECK(back.wYear == 2024 && back.wMonth == 3 && back.wDay == 24 && back.wHour == 12);

    /* InvalidateTzSpecificCache clears populated cache while preserving LastError. */
    SetLastError(0x2468ACE0u);
    pInvalidateTzSpecificCache();
    CHECK(GetLastError() == 0x2468ACE0u);

    /* Re-verify post-invalidation repopulation returns exact results. */
    memset(&tzi_repeat, 0, sizeof(tzi_repeat));
    CHECK(pGetTimeZoneInformationForYear(2024, &pst, &tzi_repeat));
    CHECK(memcmp(&tzi_2024, &tzi_repeat, sizeof(tzi_2024)) == 0);
    CHECK(pSystemTimeToTzSpecificLocalTimeEx(&pst, &utc_2024, &local));
    CHECK(local.wHour == 5);
    CHECK(pTzSpecificLocalTimeToSystemTimeEx(&pst, &local, &back));
    CHECK(back.wHour == 12);

    /* 3. Live guest registry mutation + RegOverridePredefKey generation semantics. */
    static const wchar_t kCustomSubkey[] =
        L"Software\\Microsoft\\Windows NT\\CurrentVersion\\Time Zones\\PortCache102GuestZone";
    static const wchar_t kRedirectRoot[] = L"Software\\PortCache102RedirectHive";
    CHECK(write_custom_zone(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kCustomSubkey, 180, 180
    ) == 0);

    DYNAMIC_TIME_ZONE_INFORMATION custom_dtzi, custom_nodst;
    init_dtzi(&custom_dtzi,  L"PortCache102GuestZone", FALSE);
    init_dtzi(&custom_nodst, L"PortCache102GuestZone", TRUE);
    SYSTEMTIME june_utc = { 2024, 6, 0, 15, 12, 0, 0, 0 };

    TIME_ZONE_INFORMATION custom_tzi;
    CHECK(pGetTimeZoneInformationForYear(2024, &custom_dtzi, &custom_tzi));
    CHECK(custom_tzi.Bias == 180);
    CHECK(pSystemTimeToTzSpecificLocalTimeEx(&custom_dtzi, &june_utc, &local));
    CHECK(local.wHour == 9);

    /* Mutate Dynamic DST "2024" from Bias 180 (UTC-3) to Bias 300 (UTC-5). */
    CHECK(write_custom_zone(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kCustomSubkey, 180, 300
    ) == 0);
    CHECK(pGetTimeZoneInformationForYear(2024, &custom_dtzi, &custom_tzi));
    CHECK(custom_tzi.Bias == 300);
    CHECK(pSystemTimeToTzSpecificLocalTimeEx(&custom_dtzi, &june_utc, &local));
    CHECK(local.wHour == 7);

    /* Disabled dynamic DST reads base TZI (Bias 180) without cache collision. */
    CHECK(pGetTimeZoneInformationForYear(2024, &custom_nodst, &custom_tzi));
    CHECK(custom_tzi.Bias == 180);

    SetLastError(0x55AA1234u);
    pInvalidateTzSpecificCache();
    CHECK(GetLastError() == 0x55AA1234u);
    CHECK(pGetTimeZoneInformationForYear(2024, &custom_dtzi, &custom_tzi));
    CHECK(custom_tzi.Bias == 300);

    /* RegOverridePredefKey(HKLM) live generation swap and restore. */
    HKEY hredir = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE, kRedirectRoot, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hredir, &disp
    ) == ERROR_SUCCESS);
    CHECK(write_custom_zone(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        hredir, kCustomSubkey, 420, 420
    ) == 0);
    CHECK(pRegOverridePredefKey(HKEY_LOCAL_MACHINE, hredir) == ERROR_SUCCESS);
    CHECK(pGetTimeZoneInformationForYear(2024, &custom_dtzi, &custom_tzi));
    CHECK(custom_tzi.Bias == 420);
    CHECK(pSystemTimeToTzSpecificLocalTimeEx(&custom_dtzi, &june_utc, &local));
    CHECK(local.wHour == 5);

    /* Restore HKLM and verify cache immediately observes original Bias 300. */
    CHECK(pRegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hredir) == ERROR_SUCCESS);
    CHECK(pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kRedirectRoot) == ERROR_SUCCESS);
    CHECK(pGetTimeZoneInformationForYear(2024, &custom_dtzi, &custom_tzi));
    CHECK(custom_tzi.Bias == 300);

    /* Delete custom zone and confirm stale entry is never returned. */
    CHECK(pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kCustomSubkey) == ERROR_SUCCESS);
    SetLastError(0);
    CHECK(!pGetTimeZoneInformationForYear(2024, &custom_dtzi, &custom_tzi));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);

    /* 4. Odd-aligned (+1) buffers and 0x4000-stride guard pages (NOACCESS + READONLY). */
    BYTE odd_dtzi[sizeof(DYNAMIC_TIME_ZONE_INFORMATION) + 2];
    BYTE odd_tzi[sizeof(TIME_ZONE_INFORMATION) + 2];
    BYTE odd_st[sizeof(SYSTEMTIME) + 2];
    memset(odd_dtzi, 0xA5, sizeof(odd_dtzi));
    memset(odd_tzi,  0x5A, sizeof(odd_tzi));
    memset(odd_st,   0xC3, sizeof(odd_st));
    memcpy(odd_dtzi + 1, &pst, sizeof(pst));
    memcpy(odd_st + 1, &utc_2024, sizeof(utc_2024));

    pInvalidateTzSpecificCache();
    CHECK(pGetTimeZoneInformationForYear(
        2024,
        (PDYNAMIC_TIME_ZONE_INFORMATION)(void *)(odd_dtzi + 1),
        (LPTIME_ZONE_INFORMATION)(void *)(odd_tzi + 1)
    ));
    CHECK(odd_dtzi[0] == 0xA5 && odd_dtzi[sizeof(odd_dtzi) - 1] == 0xA5);
    CHECK(odd_tzi[0]  == 0x5A && odd_tzi[sizeof(odd_tzi) - 1]   == 0x5A);
    CHECK(memcmp(odd_tzi + 1, &tzi_2024, sizeof(tzi_2024)) == 0);

    CHECK(pSystemTimeToTzSpecificLocalTimeEx(
        (const DYNAMIC_TIME_ZONE_INFORMATION *)(const void *)(odd_dtzi + 1),
        (const SYSTEMTIME *)(const void *)(odd_st + 1),
        (LPSYSTEMTIME)(void *)(odd_st + 1)
    ));
    CHECK(odd_st[0] == 0xC3 && odd_st[sizeof(odd_st) - 1] == 0xC3);
    SYSTEMTIME odd_res;
    memcpy(&odd_res, odd_st + 1, sizeof(odd_res));
    CHECK(odd_res.wHour == 5);

    /* 3 contiguous 0x4000-byte pages: [0] RW, [1] PAGE_NOACCESS, [2] PAGE_READONLY. */
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, 3u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(region != NULL);
    BYTE *rw_page    = region;
    BYTE *noacc_page = region + PAGE_STRIDE;
    BYTE *ro_page    = region + 2u * PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(noacc_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page,    PAGE_STRIDE, PAGE_READONLY, &old_prot));

    /* Exact tail placement right against PAGE_NOACCESS guard page. */
    BYTE *tail_dtzi = noacc_page - sizeof(DYNAMIC_TIME_ZONE_INFORMATION);
    BYTE *tail_tzi  = noacc_page - sizeof(TIME_ZONE_INFORMATION);
    BYTE *tail_st   = noacc_page - sizeof(SYSTEMTIME);
    memcpy(tail_dtzi, &pst, sizeof(pst));

    pInvalidateTzSpecificCache();
    CHECK(pGetTimeZoneInformationForYear(
        2024,
        (PDYNAMIC_TIME_ZONE_INFORMATION)(void *)tail_dtzi,
        (LPTIME_ZONE_INFORMATION)(void *)rw_page
    ));
    CHECK(memcmp(rw_page, &tzi_2024, sizeof(tzi_2024)) == 0);

    memcpy(tail_tzi, &tzi_2024, sizeof(tzi_2024));
    CHECK(pGetTimeZoneInformationForYear(
        2024,
        &pst,
        (LPTIME_ZONE_INFORMATION)(void *)tail_tzi
    ));
    CHECK(memcmp(tail_tzi, &tzi_2024, sizeof(tzi_2024)) == 0);

    memcpy(tail_st, &utc_2024, sizeof(utc_2024));
    CHECK(pSystemTimeToTzSpecificLocalTimeEx(
        &pst,
        (const SYSTEMTIME *)(const void *)tail_st,
        (LPSYSTEMTIME)(void *)tail_st
    ));
    memcpy(&odd_res, tail_st, sizeof(odd_res));
    CHECK(odd_res.wHour == 5);
    CHECK(pTzSpecificLocalTimeToSystemTimeEx(
        &pst,
        (const SYSTEMTIME *)(const void *)tail_st,
        (LPSYSTEMTIME)(void *)tail_st
    ));
    memcpy(&odd_res, tail_st, sizeof(odd_res));
    CHECK(odd_res.wHour == 12);

    /* Guard-page negative checks: PAGE_NOACCESS / PAGE_READONLY must fail with ERROR_NOACCESS. */
    SetLastError(0);
    CHECK(!pGetTimeZoneInformationForYear(2024, &pst, (LPTIME_ZONE_INFORMATION)(void *)ro_page));
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(!pGetTimeZoneInformationForYear(2024, &pst, (LPTIME_ZONE_INFORMATION)(void *)noacc_page));
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(!pGetTimeZoneInformationForYear(
        2024, (PDYNAMIC_TIME_ZONE_INFORMATION)(void *)noacc_page, &custom_tzi
    ));
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(!pSystemTimeToTzSpecificLocalTimeEx(&pst, &utc_2024, (LPSYSTEMTIME)(void *)ro_page));
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(!pSystemTimeToTzSpecificLocalTimeEx(
        &pst, (const SYSTEMTIME *)(const void *)noacc_page, &local
    ));
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(!pTzSpecificLocalTimeToSystemTime(
        (const TIME_ZONE_INFORMATION *)(const void *)noacc_page, &utc_2024, &back
    ));
    CHECK(GetLastError() == ERROR_NOACCESS);

    /* Null output and invalid input checks. */
    SetLastError(0);
    CHECK(!pGetTimeZoneInformationForYear(2024, &pst, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!pSystemTimeToTzSpecificLocalTimeEx(&pst, NULL, &local));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!pSystemTimeToTzSpecificLocalTimeEx(&pst, &utc_2024, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(VirtualFree(region, 0, MEM_RELEASE));

    puts("PASS zero_cache102");
    return 0;
}
