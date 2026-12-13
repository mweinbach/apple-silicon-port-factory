// Windows SDK avrt.h, thread ordering group lifetime and owner checks.
#undef _WIN32_WINNT
#include "check.h"
typedef BOOL (WINAPI *create_t)(HANDLE *, LARGE_INTEGER *, GUID *, LARGE_INTEGER *);
typedef BOOL (WINAPI *create_a)(HANDLE *, LARGE_INTEGER *, GUID *, LARGE_INTEGER *, LPCSTR);
typedef BOOL (WINAPI *create_w)(HANDLE *, LARGE_INTEGER *, GUID *, LARGE_INTEGER *, LPCWSTR);
typedef BOOL (WINAPI *join_t)(HANDLE *, GUID *, BOOL);
typedef BOOL (WINAPI *context_t)(HANDLE);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE avrt = LoadLibraryW(L"avrt.dll");
    CHECK(avrt);
    create_t create = (void *)GetProcAddress(avrt, "AvRtCreateThreadOrderingGroup");
    create_a ansi = (void *)GetProcAddress(avrt, "AvRtCreateThreadOrderingGroupExA");
    create_w wide = (void *)GetProcAddress(avrt, "AvRtCreateThreadOrderingGroupExW");
    join_t join = (void *)GetProcAddress(avrt, "AvRtJoinThreadOrderingGroup");
    context_t enter = (void *)GetProcAddress(avrt, "AvRtWaitOnThreadOrderingGroup");
    context_t leave = (void *)GetProcAddress(avrt, "AvRtLeaveThreadOrderingGroup");
    context_t destroy = (void *)GetProcAddress(avrt, "AvRtDeleteThreadOrderingGroup");
    CHECK(create && ansi && wide && join && enter && leave && destroy);
    HANDLE context = NULL, sentinel = (HANDLE)(uintptr_t)0xabcd;
    LARGE_INTEGER period = {0}, *forever = (LARGE_INTEGER *)(intptr_t)-1;
    period.QuadPart = 5000;
    GUID id = {0};
    CHECK(!create(&sentinel, NULL, &id, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!ansi(&sentinel, &period, &id, NULL, "Unknown media task"));
    CHECK(sentinel == (HANDLE)(uintptr_t)0xabcd);
    CHECK(create(&context, &period, &id, forever) && context);
    CHECK((id.Data3 >> 12) == 4 && (id.Data4[0] & 0xc0) == 0x80);
    CHECK(!create(&sentinel, &period, &id, forever) && GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(!join(&sentinel, &id, TRUE) && sentinel == (HANDLE)(uintptr_t)0xabcd);
    CHECK(!leave(context));
    CHECK(enter(context));
    CHECK(enter(context));
    CHECK(destroy(context));
    CHECK(!enter(context) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(wide(&context, &period, &id, forever, L"Games"));
    CHECK(destroy(context));
    puts("PASS media_avrt");
    return 0;
}
