#undef _WIN32_WINNT
#include "check.h"
#include <userenv.h>

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryA("userenv.dll"), a = LoadLibraryA("advapi32.dll");
    CHECK(u && a);
    __typeof__(&LoadUserProfileW) load = (void *)GetProcAddress(u, "LoadUserProfileW");
    __typeof__(&UnloadUserProfile) unload = (void *)GetProcAddress(u, "UnloadUserProfile");
    __typeof__(&EnterCriticalPolicySection) enter = (void *)GetProcAddress(u, "EnterCriticalPolicySection");
    __typeof__(&LeaveCriticalPolicySection) leave = (void *)GetProcAddress(u, "LeaveCriticalPolicySection");
    __typeof__(&RegisterGPNotification) watch = (void *)GetProcAddress(u, "RegisterGPNotification");
    __typeof__(&UnregisterGPNotification) unwatch = (void *)GetProcAddress(u, "UnregisterGPNotification");
    __typeof__(&GetAppliedGPOListW) get_list = (void *)GetProcAddress(u, "GetAppliedGPOListW");
    __typeof__(&OpenProcessToken) open_token = (void *)GetProcAddress(a, "OpenProcessToken");
    __typeof__(&RegCloseKey) close_key = (void *)GetProcAddress(a, "RegCloseKey");
    CHECK(load && unload && enter && leave && watch && unwatch && get_list && open_token && close_key);
    WCHAR username[257];
    DWORD n = GetEnvironmentVariableW(L"USERNAME", username, 257);
    CHECK(n > 0 && n < 257);
    HANDLE token = NULL;
    CHECK(open_token(GetCurrentProcess(), TOKEN_QUERY, &token));
    PROFILEINFOW info = {0};
    info.dwFlags = PI_NOUI;
    info.lpUserName = username;
    info.hProfile = (HANDLE)(uintptr_t)0x1234;
    CHECK(!load(token, &info) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK((uintptr_t)info.hProfile == 0x1234);
    info.dwSize = sizeof(info);
    CHECK(load(token, &info) && info.hProfile && info.hProfile != HKEY_CURRENT_USER);
    CHECK(unload(token, info.hProfile));
    CHECK(!unload(token, info.hProfile) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(close_key(info.hProfile) == ERROR_INVALID_HANDLE && CloseHandle(token));
    HANDLE event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(event && watch(event, FALSE) && WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    HANDLE first = enter(FALSE), second = enter(FALSE);
    CHECK(first && second && first != second && leave(second) && leave(first));
    CHECK(!leave(first) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(unwatch(event) && CloseHandle(event));
    PGROUP_POLICY_OBJECTW list = (void *)(uintptr_t)0x5678;
    CHECK(get_list(0x80000000u, NULL, NULL, NULL, &list) == ERROR_INVALID_PARAMETER);
    CHECK((uintptr_t)list == 0x5678);
    CHECK(!get_list(0, NULL, NULL, NULL, &list) && !list);
    puts("PASS services_profile");
    return 0;
}
