#undef _WIN32_WINNT
#include "check.h"

#define BIND(var, ret, symbol, ...)                                                                     \
    ret(WINAPI *var)(__VA_ARGS__) = (ret(WINAPI *)(__VA_ARGS__))(void *)GetProcAddress(ntdll, #symbol); \
    CHECK(var)
#define INVALID ((LONG)0xc000000d)
#define SHORT_INFO ((LONG)0xc0000004)
#define WRONG_TYPE ((LONG)0xc0000024)
#define NOT_FOUND ((LONG)0xc0000034)
#define COLLISION ((LONG)0xc0000035)
#define NOT_OWNER ((LONG)0xc0000046)
#define UNSUPPORTED ((LONG)0xc00000bb)
#define EXISTS ((LONG)0x40000000)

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
_Static_assert(sizeof(counted) == 16 && sizeof(attrs) == 48, "x64 OBJECT_ATTRIBUTES");
typedef LONG(WINAPI *query_t)(HANDLE, ULONG, BYTE *, ULONG, ULONG *);

static int basic(query_t query, HANDLE obj, LONG first, LONG second) {
    BYTE out[10], len[6];
    LONG a, b, n;
    memset(out, 0x55, sizeof(out));
    memset(len, 0x35, sizeof(len));
    CHECK(query(obj, 0, out + 1, 8, (ULONG *)(len + 1)) == 0);
    memcpy(&a, out + 1, 4);
    memcpy(&b, out + 5, 4);
    memcpy(&n, len + 1, 4);
    CHECK(a == first && b == second && n == 8);
    CHECK(out[0] == 0x55 && out[9] == 0x55 && len[0] == 0x35 && len[5] == 0x35);
    CHECK(query(obj, 0, out + 1, 7, NULL) == SHORT_INFO);
    CHECK(query(obj, 0, out + 1, 9, NULL) == SHORT_INFO);
    return 0;
}

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    BIND(event_open, LONG, NtOpenEvent, HANDLE *, ULONG, attrs *);
    BIND(event_info, LONG, NtQueryEvent, HANDLE, ULONG, BYTE *, ULONG, ULONG *);
    BIND(event_reset, LONG, NtResetEvent, HANDLE, LONG *);
    BIND(event_pulse, LONG, NtPulseEvent, HANDLE, LONG *);
    BIND(sem_create, LONG, NtCreateSemaphore, HANDLE *, ULONG, attrs *, LONG, LONG);
    BIND(sem_open, LONG, NtOpenSemaphore, HANDLE *, ULONG, attrs *);
    BIND(sem_info, LONG, NtQuerySemaphore, HANDLE, ULONG, BYTE *, ULONG, ULONG *);
    BIND(mut_create, LONG, NtCreateMutant, HANDLE *, ULONG, attrs *, BYTE);
    BIND(mut_open, LONG, NtOpenMutant, HANDLE *, ULONG, attrs *);
    BIND(mut_info, LONG, NtQueryMutant, HANDLE, ULONG, BYTE *, ULONG, ULONG *);
    BIND(mut_release, LONG, NtReleaseMutant, HANDLE, LONG *);
    BIND(compare, LONG, NtCompareObjects, HANDLE, HANDLE);

    HANDLE obj = CreateEventW(NULL, TRUE, TRUE, L"CorpusGuestNtEvent");
    static const WCHAR event[] = L"\\Sessions\\1\\BaseNamedObjects\\corpusguestntevent";
    counted u = {sizeof(event) - 2, sizeof(event), event};
    attrs a = {sizeof(a), NULL, &u, 0x42, NULL, NULL};
    HANDLE alias = NULL, tmp = NULL;
    CHECK(obj);
    CHECK(event_open(&alias, EVENT_ALL_ACCESS, &a) == 0 && alias != NULL);
    CHECK(compare(obj, alias) == 0);
    DWORD flags = 0;
    CHECK(GetHandleInformation(alias, &flags) && (flags & HANDLE_FLAG_INHERIT));
    CHECK(!basic(event_info, obj, 0, 1));
    BYTE prev[6];
    LONG value;
    memset(prev, 0xaa, sizeof(prev));
    CHECK(event_reset(alias, (LONG *)(prev + 1)) == 0);
    memcpy(&value, prev + 1, 4);
    CHECK(value == 1 && prev[0] == 0xaa && prev[5] == 0xaa);
    CHECK(WaitForSingleObject(obj, 0) == WAIT_TIMEOUT);
    CHECK(SetEvent(obj));
    CHECK(event_pulse(alias, &value) == 0 && value == 1);
    CHECK(event_pulse(obj, &value) == 0 && value == 0);
    CHECK(!basic(event_info, obj, 0, 0));
    CHECK(CloseHandle(alias) && CloseHandle(obj));
    CHECK(event_open(&alias, EVENT_ALL_ACCESS, &a) == NOT_FOUND && alias == NULL);

    static const WCHAR sem[] = L"\\BaseNamedObjects\\CorpusGuestNtSemaphore";
    u = (counted){sizeof(sem) - 2, sizeof(sem), sem};
    a.flags = 0;
    CHECK(sem_create(&obj, GENERIC_ALL, &a, 2, 1) == INVALID);
    CHECK(sem_create(&obj, GENERIC_ALL, &a, 1, 3) == 0);
    CHECK(sem_create(&tmp, GENERIC_ALL, &a, 0, 4) == COLLISION && !tmp);
    CHECK(event_open(&tmp, GENERIC_ALL, &a) == WRONG_TYPE && !tmp);
    CHECK(sem_open(&alias, SEMAPHORE_ALL_ACCESS, &a) == 0 && alias);
    CHECK(event_reset(alias, NULL) == WRONG_TYPE);
    CHECK(mut_release(alias, NULL) == WRONG_TYPE);
    a.flags = 0x80;
    CHECK(sem_create(&tmp, GENERIC_ALL, &a, 0, 4) == EXISTS && tmp);
    CHECK(compare(tmp, obj) == 0);
    CHECK(!basic(sem_info, tmp, 1, 3));
    CHECK(WaitForSingleObject(alias, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(tmp, 0) == WAIT_TIMEOUT);
    CHECK(!basic(sem_info, obj, 0, 3));
    CHECK(ReleaseSemaphore(tmp, 2, &value) && value == 0);
    CHECK(!basic(sem_info, alias, 2, 3));
    CHECK(CloseHandle(tmp) && CloseHandle(obj) && CloseHandle(alias));

    static const WCHAR mut[] = L"\\BaseNamedObjects\\CorpusGuestNtMutant";
    u = (counted){sizeof(mut) - 2, sizeof(mut), mut};
    a.flags = 0;
    BYTE at[50], h[10];
    memset(at, 0x55, sizeof(at));
    memset(h, 0x55, sizeof(h));
    memcpy(at + 1, &a, sizeof(a));
    SetLastError(0x112233);
    CHECK(mut_create((HANDLE *)(h + 1), GENERIC_ALL, (attrs *)(at + 1), 1) == 0);
    CHECK(GetLastError() == 0x112233 && h[0] == 0x55 && h[9] == 0x55);
    memcpy(&obj, h + 1, 8);
    CHECK(!basic(mut_info, obj, 0, 0x55550001));
    CHECK(mut_open(&alias, 1, &a) == UNSUPPORTED && !alias);
    CHECK(mut_open(&alias, MUTEX_ALL_ACCESS, &a) == 0 && alias);
    CHECK(WaitForSingleObject(alias, 0) == WAIT_OBJECT_0);
    CHECK(!basic(mut_info, obj, -1, 0x55550001));
    CHECK(mut_release(obj, &value) == 0 && value == -1);
    CHECK(mut_release(alias, &value) == 0 && value == 0);
    CHECK(mut_release(alias, &value) == NOT_OWNER);
    CHECK(!basic(mut_info, obj, 1, 0x55550000));
    CHECK(CloseHandle(alias) && CloseHandle(obj));
    puts("PASS ntdll_sync_objects");
    return 0;
}
