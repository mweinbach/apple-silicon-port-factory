// Guest-only policy bits, typed worker and timer dispatch, caller-owned
// SECURITY_DESCRIPTOR headers. No host scheduler, token or ACL changes.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(mod, name, ret, ...)                                           \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

static DWORD read32(const void *p) {
    DWORD out;
    memcpy(&out, p, sizeof(out));
    return out;
}

static int descriptors(HMODULE base) {
    BIND(base, GetSecurityDescriptorRMControl, DWORD, PSECURITY_DESCRIPTOR, PUCHAR);
    BIND(base, SetSecurityDescriptorRMControl, DWORD, PSECURITY_DESCRIPTOR, PUCHAR);
    BIND(base, QuerySecurityAccessMask, void, SECURITY_INFORMATION, LPDWORD);
    BIND(base, SetSecurityAccessMask, void, SECURITY_INFORMATION, LPDWORD);
    BYTE *buffer = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(buffer);
    memset(buffer, 0xcc, 0x4000);
    BYTE *sd = buffer + 1, *value = buffer + 55;
    DWORD *query = (DWORD *)(buffer + 61), *set = (DWORD *)(buffer + 69);
    memset(sd, 0, 40);
    sd[0] = 1;
    sd[3] = 0x80;
    *value = 0;
    DWORD prior;
    CHECK(VirtualProtect(buffer + 4096, 4096, PAGE_NOACCESS, &prior));
    SetLastError(0x5322);
    CHECK(pGetSecurityDescriptorRMControl(sd, value) == ERROR_INVALID_DATA);
    CHECK(pSetSecurityDescriptorRMControl(sd, value) == ERROR_SUCCESS);
    CHECK(pGetSecurityDescriptorRMControl(sd, buffer + 56) == ERROR_SUCCESS);
    CHECK(pSetSecurityDescriptorRMControl(sd, buffer + 57) == ERROR_SUCCESS);
    CHECK(pGetSecurityDescriptorRMControl(sd, value) == ERROR_SUCCESS);
    CHECK(pSetSecurityDescriptorRMControl(sd, NULL) == ERROR_SUCCESS);
    CHECK(pGetSecurityDescriptorRMControl(sd, value) == ERROR_INVALID_DATA);
    pQuerySecurityAccessMask(0xf, query);
    pSetSecurityAccessMask(0xf, set);
    CHECK(GetLastError() == 0x5322);
    pSetSecurityAccessMask(0x8, (DWORD *)(buffer + 4095));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualProtect(buffer + 4096, 4096, PAGE_READWRITE, &prior));
    CHECK(prior == PAGE_NOACCESS);
    CHECK(buffer[0] == 0xcc && sd[1] == 0 && sd[2] == 0 && sd[3] == 0x80);
    CHECK(buffer[56] == 0 && *value == 0xcc && buffer[4095] == 0xcc);
    CHECK(read32(query) == (READ_CONTROL | ACCESS_SYSTEM_SECURITY));
    CHECK(read32(set) == (WRITE_OWNER | WRITE_DAC | ACCESS_SYSTEM_SECURITY));
    CHECK(buffer[60] == 0xcc && buffer[65] == 0xcc && buffer[68] == 0xcc && buffer[73] == 0xcc);
    CHECK(VirtualFree(buffer, 0, MEM_RELEASE));
    return 0;
}

static int policy(HMODULE k, HMODULE base) {
    BIND(k, SetProcessAffinityUpdateMode, BOOL, HANDLE, DWORD);
    BIND(base, QueryProcessAffinityUpdateMode, BOOL, HANDLE, DWORD *);
    HANDLE current = GetCurrentProcess();
    BYTE bytes[6] = {0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc};
    DWORD *mode = (DWORD *)(bytes + 1);
    DWORD_PTR before, after, allowed;
    CHECK(GetProcessAffinityMask(current, &before, &allowed));
    CHECK(!pSetProcessAffinityUpdateMode(current, 2) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pQueryProcessAffinityUpdateMode(current, mode) && read32(mode) == 0);
    CHECK(pSetProcessAffinityUpdateMode(current, 1));
    CHECK(pQueryProcessAffinityUpdateMode(current, mode) && read32(mode) == 1);
    CHECK(pSetProcessAffinityUpdateMode(current, 0));
    CHECK(!pSetProcessAffinityUpdateMode(current, 1));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pQueryProcessAffinityUpdateMode(current, mode) && read32(mode) == 0);
    CHECK(bytes[0] == 0xcc && bytes[5] == 0xcc);
    CHECK(GetProcessAffinityMask(current, &after, &allowed));
    CHECK(before == after && !(before & ~allowed));
    return 0;
}

static void WINAPI timer_cb(void *context, BOOLEAN timed_out) {
    if (timed_out == 1)
        SetEvent(context);
}

static DWORD WINAPI worker(void *context) {
    SetEvent(context);
    return 0;
}

static int legacy(HMODULE k) {
    BIND(k, SetTimerQueueTimer, HANDLE, HANDLE, WAITORTIMERCALLBACK, PVOID, DWORD, DWORD, BOOL);
    BIND(k, QueueUserWorkItem, BOOL, LPTHREAD_START_ROUTINE, PVOID, ULONG);
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    HANDLE queue = CreateTimerQueue();
    CHECK(event && queue);
    CHECK(!pSetTimerQueueTimer(queue, NULL, event, 0, 0, FALSE));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE timer = pSetTimerQueueTimer(queue, timer_cb, event, 0, 0, -1);
    CHECK(timer);
    CHECK(WaitForSingleObject(event, 5000) == WAIT_OBJECT_0);
    CHECK(DeleteTimerQueueTimer(queue, timer, INVALID_HANDLE_VALUE));
    CHECK(DeleteTimerQueueEx(queue, INVALID_HANDLE_VALUE));
    CHECK(!pSetTimerQueueTimer(queue, timer_cb, event, 0, 0, FALSE));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pQueueUserWorkItem(worker, event, 0x80));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(pQueueUserWorkItem(worker, event, 0x11));
    CHECK(WaitForSingleObject(event, 5000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(event));
    return 0;
}

int main(void) {
    HMODULE k = GetModuleHandleW(L"kernel32.dll");
    HMODULE base = GetModuleHandleW(L"kernelbase.dll");
    CHECK(k && base);
    CHECK(!descriptors(base));
    CHECK(!policy(k, base));
    CHECK(!legacy(k));
    puts("PASS kernel_policy");
    return 0;
}
