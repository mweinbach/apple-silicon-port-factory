// Standalone x64 guest, use the project's tests/os_guests/check.h.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, result, name, ...)                                              \
    result(WINAPI *p_##name)(__VA_ARGS__) = (void *)GetProcAddress((module), #name); \
    CHECK(p_##name != NULL)

// Force non-canonical upper WORD bits, preserving the caller's RDX.
__attribute__((naked)) static HRESULT machine_with_dirty_high_bits(void *entry, DWORD *flags) {
    __asm__("movq %rcx, %rax\n\t"
            "movl $0xabcd8664, %ecx\n\t"
            "jmp *%rax");
}

static int groups_and_clocks(HMODULE kernel) {
    BIND(kernel, HRESULT, GetMachineTypeAttributes, USHORT, DWORD *);
    BIND(kernel, BOOL, GetProcessGroupAffinity, HANDLE, USHORT *, USHORT *);
    BIND(kernel, BOOL, GetNumaProximityNode, ULONG, UCHAR *);
    BIND(kernel, BOOL, GetNumaProximityNodeEx, ULONG, USHORT *);
    BIND(kernel, BOOL, GetProcessDEPPolicy, HANDLE, DWORD *, BOOL *);
    BIND(kernel, BOOL, GetSystemTimeAdjustment, DWORD *, DWORD *, BOOL *);
    BIND(kernel, BOOL, QueryIdleProcessorCycleTime, ULONG *, ULONG64 *);
    BIND(kernel, BOOL, QueryIdleProcessorCycleTimeEx, USHORT, ULONG *, ULONG64 *);
    DWORD flags = 0, increment = 0;
    CHECK(machine_with_dirty_high_bits((void *)p_GetMachineTypeAttributes, &flags) == S_OK && flags == 3);
    CHECK(p_GetMachineTypeAttributes(0xffff, &flags) == S_OK && flags == 0);
    BOOL permanent = FALSE;
    CHECK(p_GetProcessDEPPolicy(GetCurrentProcess(), &flags, &permanent) && flags == 3 && permanent);
    // Wine AMD64 reads the permanent ProcessExecuteFlags policy.
    // Never return the current policy for an invalid process handle.
    flags = 0x1234;
    permanent = 0x5678;
    CHECK(!p_GetProcessDEPPolicy(GetCurrentThread(), &flags, &permanent));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE && flags == 0x1234 && permanent == 0x5678);
    USHORT slots = 0;
    unsigned char bytes[8] = {0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab};
    CHECK(!p_GetProcessGroupAffinity(GetCurrentProcess(), &slots, NULL));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && slots == 1);
    CHECK(p_GetProcessGroupAffinity(GetCurrentProcess(), &slots, (USHORT *)(bytes + 1)));
    CHECK(bytes[0] == 0xab && bytes[1] == 0 && bytes[2] == 0 && bytes[3] == 0xab);
    CHECK(p_GetNumaProximityNode(0, bytes + 3) && !bytes[3] && bytes[4] == 0xab);
    CHECK(!p_GetNumaProximityNodeEx(0x10000, (USHORT *)(bytes + 5)));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && bytes[5] == 0xff && bytes[6] == 0xff &&
          bytes[7] == 0xab);
    CHECK(p_GetSystemTimeAdjustment(&flags, &increment, &permanent));
    CHECK(flags == 156250 && flags == increment && permanent);
    SYSTEM_INFO system;
    GetSystemInfo(&system);
    ULONG count = 0;
    CHECK(p_QueryIdleProcessorCycleTime(&count, NULL));
    CHECK(count == system.dwNumberOfProcessors * sizeof(ULONG64) && count <= 512 && count > 0);
    unsigned char clocks[514];
    memset(clocks, 0xcd, sizeof(clocks));
    CHECK(p_QueryIdleProcessorCycleTimeEx(0, &count, (ULONG64 *)(clocks + 1)));
    CHECK(count == system.dwNumberOfProcessors * sizeof(ULONG64));
    CHECK(clocks[0] == 0xcd && clocks[count + 1] == 0xcd);
    for (ULONG i = 0; i < count; i += sizeof(ULONG64)) {
        ULONG64 value;
        memcpy(&value, clocks + 1 + i, sizeof(value));
        CHECK(value != UINT64_C(0xcdcdcdcdcdcdcdcd));
    }
    return 0;
}

static int accounting(HMODULE kernel) {
    BIND(kernel, BOOL, GetSystemCpuSetInformation, void *, ULONG, ULONG *, HANDLE, ULONG);
    BIND(kernel, BOOL, GetPhysicallyInstalledSystemMemory, ULONGLONG *);
    BIND(kernel, BOOL, GetSystemTimes, FILETIME *, FILETIME *, FILETIME *);
    BIND(kernel, BOOL, GetProcessTimes, HANDLE, FILETIME *, FILETIME *, FILETIME *, FILETIME *);
    BIND(kernel, BOOL, GetThreadTimes, HANDLE, FILETIME *, FILETIME *, FILETIME *, FILETIME *);
    BIND(kernel, int, GetTimeFormatA, LCID, DWORD, const SYSTEMTIME *, const char *, char *, int);
    ULONG size = 0xdeadbeef;
    CHECK(!p_GetSystemCpuSetInformation(NULL, size, &size, GetCurrentProcess(), 0));
    CHECK(GetLastError() == ERROR_NOACCESS && size == 0);
    CHECK(!p_GetSystemCpuSetInformation(NULL, 0, &size, GetCurrentThread(), 0));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE && size == 0);
    CHECK(!p_GetPhysicallyInstalledSystemMemory(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    ULONGLONG installed;
    CHECK(p_GetPhysicallyInstalledSystemMemory(&installed) && installed != 0);
    FILETIME created, exited, kernel_time, user_time;
    CHECK(p_GetProcessTimes(GetCurrentProcess(), &created, &exited, &kernel_time, &user_time));
    CHECK(created.dwHighDateTime && !exited.dwHighDateTime && !exited.dwLowDateTime);
    CHECK(!p_GetProcessTimes(GetCurrentThread(), &created, &exited, &kernel_time, &user_time));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(p_GetThreadTimes(GetCurrentThread(), &created, NULL, NULL, NULL) && created.dwHighDateTime);
    FILETIME idle;
    CHECK(p_GetSystemTimes(&idle, &kernel_time, &user_time));
    CHECK(CompareFileTime(&idle, &kernel_time) <= 0);
    SYSTEMTIME t = {0};
    t.wHour = 21;
    t.wMinute = 5;
    t.wSecond = 7;
    char formatted[9];
    CHECK(p_GetTimeFormatA(0x409, 0, &t, "HH.mm.ss", NULL, 0) == 9);
    CHECK(!p_GetTimeFormatA(0x409, 0, &t, "HH.mm.ss", formatted, 8));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(p_GetTimeFormatA(0x409, 0, &t, "HH.mm.ss", formatted, 9) == 9);
    CHECK(!memcmp(formatted, "21.05.07", 9));
    return 0;
}

static int named_time_zones(HMODULE kernel) {
    HMODULE base = LoadLibraryW(L"kernelbase.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(base && adv);
    static const char *const aliases[] = {"GetMachineTypeAttributes",
                                          "GetProcessGroupAffinity",
                                          "GetNumaProximityNodeEx",
                                          "GetSystemTimeAdjustment",
                                          "GetDynamicTimeZoneInformationEffectiveYears",
                                          "QueryIdleProcessorCycleTime",
                                          "QueryIdleProcessorCycleTimeEx"};
    for (unsigned int i = 0; i < sizeof(aliases) / sizeof(aliases[0]); i++)
        CHECK(GetProcAddress(base, aliases[i]) != NULL);
    BIND(kernel, DWORD, GetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION *);
    BIND(base, DWORD, EnumDynamicTimeZoneInformation, DWORD, DYNAMIC_TIME_ZONE_INFORMATION *);
    BIND(adv, DWORD, GetDynamicTimeZoneInformationEffectiveYears, const DYNAMIC_TIME_ZONE_INFORMATION *,
         DWORD *, DWORD *);
    BIND(kernel, BOOL, GetTimeZoneInformationForYear, USHORT, DYNAMIC_TIME_ZONE_INFORMATION *,
         TIME_ZONE_INFORMATION *);
    CHECK(GetProcAddress(adv, "EnumDynamicTimeZoneInformation") != NULL);
    CHECK(GetProcAddress(kernel, "GetDynamicTimeZoneInformationEffectiveYears") != NULL);
    DYNAMIC_TIME_ZONE_INFORMATION zone;
    TIME_ZONE_INFORMATION rule;
    DWORD first = 0, last = 0;
    SYSTEMTIME local;
    GetLocalTime(&local);
    CHECK(p_GetDynamicTimeZoneInformation(&zone) != TIME_ZONE_ID_INVALID && zone.TimeZoneKeyName[0]);
    CHECK(p_GetTimeZoneInformationForYear(local.wYear, NULL, &rule));
    CHECK(!memcmp(&zone, &rule, sizeof(rule)));
    CHECK(p_EnumDynamicTimeZoneInformation(0, &zone) == ERROR_SUCCESS && zone.TimeZoneKeyName[0]);
    CHECK(p_EnumDynamicTimeZoneInformation(0xffffffff, &zone) == ERROR_NO_MORE_ITEMS);
    memset(&zone, 0, sizeof(zone));
    memcpy(zone.TimeZoneKeyName, L"Pacific Standard Time", sizeof(L"Pacific Standard Time"));
    CHECK(p_GetDynamicTimeZoneInformationEffectiveYears(&zone, &first, &last) == ERROR_SUCCESS);
    CHECK(first == 2000 && last == 2007);
    CHECK(p_GetTimeZoneInformationForYear(2006, &zone, &rule));
    CHECK(rule.Bias == 480 && rule.DaylightDate.wMonth == 4 && rule.StandardDate.wMonth == 10);
    CHECK(p_GetTimeZoneInformationForYear(2025, &zone, &rule));
    CHECK(rule.Bias == 480 && rule.DaylightDate.wMonth == 3 && rule.StandardDate.wMonth == 11);
    memcpy(zone.TimeZoneKeyName, L"UTC", sizeof(L"UTC"));
    CHECK(p_GetDynamicTimeZoneInformationEffectiveYears(&zone, &first, &last) == ERROR_FILE_NOT_FOUND);
    CHECK(first == 2000 && last == 2007);
    CHECK(FreeLibrary(adv) && FreeLibrary(base));
    return 0;
}

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    CHECK(kernel);
    CHECK(groups_and_clocks(kernel) == 0);
    CHECK(named_time_zones(kernel) == 0);
    CHECK(accounting(kernel) == 0);
    puts("PASS kernel_systime");
    return 0;
}
