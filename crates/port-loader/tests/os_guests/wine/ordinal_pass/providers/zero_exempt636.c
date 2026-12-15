// Win11 26100.863: NtUserSetProcessRestrictionExemption changes a process
// UI flag, observed through both win32u and user32 ordinal 2521.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *SetExemption)(BOOL);
typedef BOOL (WINAPI *ReadContext)(HANDLE, void *);
static const WCHAR setting[] = L"AllowDevelopmentWithoutDevLicense";
static const WCHAR unlock_path[] = L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AppModelUnlock";
static const WCHAR policy_path[] = L"SOFTWARE\\Policies\\Microsoft\\Windows\\Appx";

static LONG set_value(HKEY key, DWORD value) {
    return RegSetValueExW(key, setting, 0, REG_DWORD, (BYTE *)&value, sizeof(value));
}

static BOOL matches(ReadContext read_context, DWORD flags) {
    BYTE raw[10];
    DWORD fields[2];
    memset(raw, 0xcc, sizeof(raw));
    if (!read_context(GetCurrentProcess(), raw + 1)) return FALSE;
    memcpy(fields, raw + 1, sizeof(fields));
    return raw[0] == 0xcc && raw[9] == 0xcc && fields[0] == 0 && fields[1] == flags;
}

static ReadContext read_user;
static DWORD WINAPI read_other_thread(void *unused) {
    (void)unused;
    return matches(read_user, 2) ? 0 : 1;
}

int main(void) {
    HMODULE nt = LoadLibraryW(L"win32u.dll"), user = LoadLibraryW(L"user32.dll");
    CHECK(nt && user && is_port_builtin(nt) && is_port_builtin(user));
    SetExemption set = (SetExemption)(void *)GetProcAddress(nt, "NtUserSetProcessRestrictionExemption");
    ReadContext read_nt = (ReadContext)(void *)GetProcAddress(nt, "NtUserGetProcessUIContextInformation");
    read_user = (ReadContext)(void *)GetProcAddress(user, MAKEINTRESOURCEA(2521));
    CHECK(set && read_nt && read_user && matches(read_user, 0));

    HKEY unlock, policy;
    DWORD initial = ~0u, size = sizeof(initial), type = 0, disposition;
    CHECK(!RegOpenKeyExW(HKEY_LOCAL_MACHINE, unlock_path, 0, KEY_READ | KEY_WRITE, &unlock));
    CHECK(!RegQueryValueExW(unlock, setting, NULL, &type, (BYTE *)&initial, &size));
    CHECK(type == REG_DWORD && size == 4 && initial == 0);
    CHECK(!RegCreateKeyExW(HKEY_LOCAL_MACHINE, policy_path, 0, NULL, 0,
                           KEY_READ | KEY_WRITE, NULL, &policy, &disposition));
    CHECK(RegQueryValueExW(policy, setting, NULL, NULL, NULL, &size) == ERROR_FILE_NOT_FOUND);
    SetLastError(0);
    CHECK(!set(1) && GetLastError() == ERROR_ACCESS_DENIED && matches(read_nt, 0));
    CHECK(!set_value(unlock, 1));
    SetLastError(0x6789);
    CHECK(set(3) && GetLastError() == 0x6789 && matches(read_user, 2));
    HANDLE thread = CreateThread(NULL, 0, read_other_thread, NULL, 0, NULL);
    DWORD code = 99;
    CHECK(thread && WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(thread, &code) && !code && CloseHandle(thread));
    CHECK(!set_value(policy, 0xffff));
    CHECK(set(0) && matches(read_nt, 0));
    BYTE malformed[13] = {0};
    CHECK(!RegSetValueExW(policy, setting, 0, REG_BINARY, malformed, 12));
    CHECK(set(1) && matches(read_nt, 2));
    CHECK(!RegSetValueExW(policy, setting, 0, REG_BINARY, malformed, 13));
    CHECK(!set(0) && GetLastError() == ERROR_ACCESS_DENIED && matches(read_nt, 2));
    CHECK(!set_value(policy, 0));
    CHECK(!set(0) && GetLastError() == ERROR_ACCESS_DENIED && matches(read_nt, 2));
    CHECK(!set_value(policy, 1));
    CHECK(!set_value(unlock, 0));
    CHECK(!RegOverridePredefKey(HKEY_LOCAL_MACHINE, unlock));
    CHECK(set(2) && matches(read_user, 0));
    CHECK(!RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL));
    CHECK(set(-1) && matches(read_nt, 2));
    CHECK(set(0) && matches(read_nt, 0));
    CHECK(!RegDeleteValueW(policy, setting));
    CHECK(!set(1) && GetLastError() == ERROR_ACCESS_DENIED && matches(read_nt, 0));
    CHECK(!RegCloseKey(policy) && !RegCloseKey(unlock));
    if (disposition == REG_CREATED_NEW_KEY) CHECK(!RegDeleteKeyW(HKEY_LOCAL_MACHINE, policy_path));
    puts("PASS zero_exempt636");
    return 0;
}
