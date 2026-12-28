// Core assertions deliver a guest-visible debugger notification. Trace's
// disabled flag must be tested before reading the format or later arguments.
#undef _WIN32_WINNT
#include "check.h"

static volatile LONG breaks;
static LONG CALLBACK debugger(EXCEPTION_POINTERS *info) {
    EXCEPTION_RECORD *ex = info->ExceptionRecord;
    if (ex->ExceptionCode != EXCEPTION_BREAKPOINT) return EXCEPTION_CONTINUE_SEARCH;
    if (!ex->ExceptionFlags && ex->NumberParameters == 1 && !ex->ExceptionInformation[0])
        ++breaks;
    return EXCEPTION_CONTINUE_EXECUTION;
}

typedef struct {
    unsigned kind, binding;
    uintptr_t id;
    void *cache;
} Location;

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    PVOID handler = AddVectoredExceptionHandler(1, debugger);
    CHECK(handler);
    const char *libs[] = {"msvcr100.dll", "msvcr110.dll", "msvcr120.dll", "concrt140.dll"};
    for (int i = 0; i < 4; ++i) {
        HMODULE h = LoadLibraryA(libs[i]);
        CHECK(h);
        int (*os)(void) = (void *)GetProcAddress(h, "?GetOSVersion@Concurrency@@YA?AW4OSVersion@IResourceManager@1@XZ");
        HRESULT (*enable)(void) = (void *)GetProcAddress(h, "?EnableTracing@Concurrency@@YAJXZ");
        HRESULT (*disable)(void) = (void *)GetProcAddress(h, "?DisableTracing@Concurrency@@YAJXZ");
        void (*trace)(int, const wchar_t *, ...) = (void *)GetProcAddress(h, "?_ConcRT_Trace@details@Concurrency@@YAXHPEB_WZZ");
        void (*assertion)(const char *, const char *, int) = (void *)GetProcAddress(h, "?_ConcRT_CoreAssert@details@Concurrency@@YAXPEBD0H@Z");
        CHECK(os && enable && disable && trace && assertion);
        CHECK(os() == (i ? 6 : 5));
        CHECK(enable() == S_OK && enable() == S_OK);
        trace(0, (const wchar_t *)(uintptr_t)1);
        CHECK(disable() == S_OK && disable() == S_OK && disable() == S_OK);
        assertion("value", "source", 37);
        CHECK(breaks == i + 1);
        if (!i) {
            void (*dump)(const wchar_t *, ...) = (void *)GetProcAddress(h, "?_ConcRT_DumpMessage@details@Concurrency@@YAXPEB_WZZ");
            CHECK(dump);
            dump(L"%S %u %d %.1f: %I64x", "test", 7u, -1, 3.5, UINT64_C(0x123456789));
            continue;
        }
        Location *(*from_node)(Location *, unsigned short) = (void *)GetProcAddress(h, "?from_numa_node@location@Concurrency@@SA?AV12@G@Z");
        Location *(*current_node)(Location *) = (void *)GetProcAddress(h, "?_Current_node@location@Concurrency@@SA?AV12@XZ");
        Location *(*current)(Location *) = (void *)GetProcAddress(h, "?current@location@Concurrency@@SA?AV12@XZ");
        CHECK(from_node && current_node && current);
        unsigned char storage[26];
        memset(storage, 0xaa, sizeof(storage));
        Location *loc = (Location *)(storage + 1);
        CHECK(from_node(loc, 0) == loc && loc->kind == 1 && loc->id == 0);
        CHECK(current_node(loc) == loc && loc->kind == 2 && loc->id == 0);
        CHECK(current(loc) == loc && loc->kind == 3 && !loc->cache);
        CHECK(storage[0] == 0xaa && storage[25] == 0xaa);
    }
    CHECK(RemoveVectoredExceptionHandler(handler));
    puts("PASS crt_concrt_trace");
    return 0;
}
