// Standalone x64 guest for the shared USER32 and WIN32U station namespace.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(mod, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)

typedef struct {
    HDESK(WINAPI *open)(LPCSTR, DWORD, BOOL, ACCESS_MASK);
    BOOL(WINAPI *close)(HDESK);
    DWORD desktop_count, station_count;
    BOOL visited, nested;
} VISITS;

static BOOL CALLBACK desktops(LPSTR name, LPARAM data) {
    VISITS *v = (void *)data;
    ++v->desktop_count;
    if (!strcmp(name, "station-probe")) {
        HDESK h = v->open(name, 0, FALSE, GENERIC_READ);
        v->nested = h && v->close(h);
        return FALSE; // early stopping must propagate
    }
    return TRUE;
}

static BOOL CALLBACK stations(LPWSTR name, LPARAM data) {
    VISITS *v = (void *)data;
    ++v->station_count;
    if (!wcscmp(name, L"WinSta0"))
        v->visited = TRUE;
    return TRUE;
}

int main(void) {
    HMODULE u = LoadLibraryW(L"user32.dll"), nt = LoadLibraryW(L"win32u.dll");
    CHECK(u && nt);
    BIND(u, HDESK, CreateDesktopW, LPCWSTR, LPCWSTR, DEVMODEW *, DWORD, ACCESS_MASK, SECURITY_ATTRIBUTES *);
    BIND(u, HDESK, OpenDesktopA, LPCSTR, DWORD, BOOL, ACCESS_MASK);
    BIND(u, BOOL, CloseDesktop, HDESK);
    BIND(u, HDESK, OpenInputDesktop, DWORD, BOOL, ACCESS_MASK);
    BIND(u, HDESK, GetThreadDesktop, DWORD);
    BIND(u, BOOL, EnumDesktopsA, HWINSTA, DESKTOPENUMPROCA, LPARAM);
    BIND(u, BOOL, EnumWindowStationsW, WINSTAENUMPROCW, LPARAM);
    BIND(u, HWINSTA, OpenWindowStationA, LPCSTR, BOOL, ACCESS_MASK);
    BIND(u, HWINSTA, GetProcessWindowStation, void);
    BIND(u, BOOL, CloseWindowStation, HWINSTA);
    BIND(nt, BOOL, NtUserSetThreadDesktop, HDESK);
    BIND(nt, BOOL, NtUserGetObjectInformation, HANDLE, INT, PVOID, DWORD, LPDWORD);
    BIND(nt, BOOL, NtUserSetObjectInformation, HANDLE, INT, const void *, DWORD);
    BIND(nt, LONG, NtUserBuildNameList, HWINSTA, ULONG, void *, ULONG *);
    BIND(nt, BOOL, NtUserSwitchDesktop, HDESK);
    HDESK origin = GetThreadDesktop(GetCurrentThreadId()), input = OpenInputDesktop(0, TRUE, GENERIC_EXECUTE);
    CHECK(origin && input && input != origin);
    CHECK(!CloseDesktop(origin) && GetLastError() == ERROR_BUSY);
    CHECK(!CloseHandle(origin));
    CHECK(NtUserSetThreadDesktop(input));
    CHECK(input == GetThreadDesktop(GetCurrentThreadId()));
    CHECK(NtUserSwitchDesktop(input));
    CHECK(!CloseHandle(input));
    CHECK(NtUserSetThreadDesktop(origin));
    CHECK(CloseHandle(input));
    CHECK(!CloseDesktop(input) && GetLastError() == ERROR_INVALID_HANDLE);
    HWINSTA ws = GetProcessWindowStation(), other = OpenWindowStationA("WINSTA0", TRUE, GENERIC_READ);
    CHECK(ws && other && ws != other);
    CHECK(!CloseWindowStation(ws));
    BYTE b[32];
    memset(b, 0x66, sizeof(b));
    DWORD need;
    CHECK(NtUserGetObjectInformation(other, UOI_FLAGS, b + 1, 12, &need) && need == 12);
    CHECK(b[1] == 1 && b[9] == WSF_VISIBLE && b[0] == 0x66 && b[13] == 0x66);
    b[1] = 0;
    CHECK(NtUserSetObjectInformation(other, UOI_FLAGS, b + 1, 12));
    DWORD flags;
    CHECK(GetHandleInformation(other, &flags) && !(flags & HANDLE_FLAG_INHERIT));
    HDESK d = CreateDesktopW(L"station-probe", NULL, NULL, 0, GENERIC_ALL, NULL);
    CHECK(d && d != origin);
    CHECK(!NtUserSwitchDesktop(d) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(NtUserBuildNameList(other, 26, b + 1, &need) == (LONG)0xc0000023u);
    CHECK(need == 54 && b[1] == 26 && b[5] == 2);
    VISITS v = {OpenDesktopA, CloseDesktop, 0, 0, FALSE, FALSE};
    CHECK(EnumWindowStationsW(stations, (LPARAM)&v) && v.station_count && v.visited);
    CHECK(!EnumDesktopsA(other, desktops, (LPARAM)&v) && v.desktop_count == 2 && v.nested);
    CHECK(CloseDesktop(d));
    CHECK(!OpenDesktopA("station-probe", 0, FALSE, GENERIC_READ) && GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(CloseWindowStation(other));
    puts("win32u_station ok");
    puts("PASS win32u_station");
    return 0;
}
