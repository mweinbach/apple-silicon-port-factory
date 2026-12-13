#undef _WIN32_WINNT
#include "check.h"
#define BIND(var, ret, symbol, ...)                                                                     \
    ret(WINAPI *var)(__VA_ARGS__) = (ret(WINAPI *)(__VA_ARGS__))(void *)GetProcAddress(ntdll, #symbol); \
    CHECK(var)
#define WRONG_TYPE ((LONG)0xc0000024)
#define SHORT_INFO ((LONG)0xc0000004)
#define INVALID_PERIOD ((LONG)0xc00000f4)
#define INVALID_BUFFER ((LONG)0xc0000206)
#define NOT_CLOSABLE ((LONG)0xc0000235)
#define RESUME_IGNORED ((LONG)0x40000025)
typedef struct {
    USHORT len;
    USHORT max;
    const WCHAR *text;
} counted;
typedef struct {
    ULONG length;
    HANDLE root;
    counted *name;
    ULONG flags;
    void *security;
    void *qos;
} attrs;

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    BIND(open_timer, LONG, NtOpenTimer, HANDLE *, ULONG, attrs *);
    BIND(query_timer, LONG, NtQueryTimer, HANDLE, ULONG, BYTE *, ULONG, ULONG *);
    BIND(set_timer, LONG, NtSetTimer, HANDLE, const LONGLONG *, void *, void *, BYTE, LONG, BYTE *);
    BIND(cancel, LONG, NtCancelTimer, HANDLE, BYTE *);
    BIND(depth, LONG, NtQueryIoCompletion, HANDLE, ULONG, ULONG *, ULONG, ULONG *);
    BIND(boost, LONG, NtSetEventBoostPriority, HANDLE);
    BIND(set_object, LONG, NtSetInformationObject, HANDLE, ULONG, const BYTE *, ULONG);
    BIND(close, LONG, NtClose, HANDLE);
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    HANDLE timer = CreateWaitableTimerW(NULL, FALSE, L"NtTimerProbe");
    static const WCHAR name[] = L"\\BaseNamedObjects\\NtTimerProbe";
    counted u = {sizeof(name) - 2, sizeof(name), name};
    attrs a = {sizeof(a), NULL, &u, 0, NULL, NULL};
    HANDLE alias = NULL;
    CHECK(timer && event && open_timer(&alias, TIMER_ALL_ACCESS, &a) == 0 && alias);
    BYTE out[18], prev[3] = {0x55, 0x55, 0x55}, due[9] = {0};
    memset(out, 0x55, sizeof(out));
    ULONG len = 55;
    LONGLONG ticks;
    CHECK(query_timer(timer, 0, out + 1, 15, &len) == SHORT_INFO);
    CHECK(query_timer(event, 0, out + 1, 16, &len) == WRONG_TYPE);
    CHECK(len == 55);
    CHECK(query_timer(alias, 0, out + 1, 17, &len) == 0);
    memcpy(&ticks, out + 1, 8);
    CHECK(ticks == 0 && !out[9] && out[0] == 0x55 && out[17] == 0x55 && len == 16);
    CHECK(set_timer(timer, (LONGLONG *)(due + 1), NULL, NULL, 0, -1, prev + 1) == INVALID_PERIOD);
    CHECK(prev[1] == 0x55);
    CHECK(set_timer(alias, (LONGLONG *)(due + 1), NULL, NULL, 1, 0, prev + 1) == RESUME_IGNORED);
    CHECK(!prev[1] && prev[0] == 0x55 && prev[2] == 0x55);
    CHECK(query_timer(timer, 0, out + 1, 16, NULL) == 0 && out[9] == 1 && out[10] == 0x55);
    CHECK(cancel(alias, prev + 1) == 0 && prev[1] == 1);
    CHECK(WaitForSingleObject(timer, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(alias, 0) == WAIT_TIMEOUT);
    ticks = -600000000;
    memcpy(due + 1, &ticks, 8);
    CHECK(set_timer(alias, (LONGLONG *)(due + 1), NULL, NULL, 0, 10, prev + 1) == 0 && !prev[1]);
    CHECK(query_timer(timer, 0, out + 1, 16, &len) == 0 && !out[9]);
    memcpy(&ticks, out + 1, 8);
    CHECK(ticks > 0 && ticks <= 600000000);
    CHECK(cancel(timer, prev + 1) == 0 && !prev[1]);
    CHECK(query_timer(alias, 0, out + 1, 16, &len) == 0 && !out[9]);
    memcpy(&ticks, out + 1, 8);
    CHECK(ticks == 0);
    CHECK(CloseHandle(timer) && CloseHandle(alias));
    BYTE flags[] = {0x55, 2, 0xff, 0, 0};
    CHECK(set_object(event, 4, flags + 1, 1) == INVALID_BUFFER);
    CHECK(set_object(event, 4, flags + 1, 2) == 0);
    DWORD actual = 0;
    CHECK(GetHandleInformation(event, &actual) && actual == 3);
    CHECK(close(event) == NOT_CLOSABLE);
    CHECK(boost(event) == 0);
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(set_object(event, 4, flags + 3, 2) == 0 && close(event) == 0);
    HANDLE port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 0);
    CHECK(port);
    ULONG value = 5;
    CHECK(depth(port, 0, &value, 3, &len) == SHORT_INFO && len == 4 && value == 5);
    CHECK(depth(port, 0, &value, 4, &len) == 0 && value == 0);
    OVERLAPPED ov = {0}, *p = NULL;
    CHECK(PostQueuedCompletionStatus(port, 17, 23, &ov));
    CHECK(depth(port, 0, (ULONG *)(out + 1), 4, NULL) == 0);
    memcpy(&value, out + 1, 4);
    CHECK(value == 1);
    CHECK(depth(port, 0, &value, 4, &len) == 0 && value == 1);
    ULONG_PTR key = 0;
    DWORD bytes = 0;
    CHECK(GetQueuedCompletionStatus(port, &bytes, &key, &p, 0));
    CHECK(bytes == 17 && key == 23 && p == &ov);
    CHECK(depth(port, 0, &value, 4, NULL) == 0 && !value);
    CHECK(CloseHandle(port));
    puts("PASS ntdll_timer");
    return 0;
}
