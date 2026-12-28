// VC10's protected nonvirtual destructor spelling names a one-argument
// method. The newer protected virtual destructor has the same call shape.
// Prove it stops a pending timer and preserves the guest object bounds.
#undef _WIN32_WINNT
#include "check.h"
typedef void *(__cdecl *Ctor)(void *, unsigned, unsigned char);
typedef void(__cdecl *Method)(void *);
#define GET(n) ((void *)GetProcAddress(lib, n))

static int test(HMODULE lib, int vc10) {
    CHECK(lib);
    Ctor ctor = GET("??0_Timer@details@Concurrency@@IEAA@I_N@Z");
    Method vc10dtor = GET("??1_Timer@details@Concurrency@@IEAA@XZ");
    Method vc11dtor = GET("??1_Timer@details@Concurrency@@MEAA@XZ");
    Method start = GET("?_Start@_Timer@details@Concurrency@@IEAAXXZ");
    Method stop = GET("?_Stop@_Timer@details@Concurrency@@IEAAXXZ");
    Method dtor = vc10 ? vc10dtor : vc11dtor;
    CHECK(ctor && start && stop && dtor);
    CHECK(!(vc10 ? vc11dtor : vc10dtor));
    for (int active = 0; active <= 1; ++active) {
        unsigned char buf[26];
        memset(buf, 0x92, sizeof buf);
        unsigned char *obj = buf + 1;
        uintptr_t vt = 0, handle = 0;
        CHECK(ctor(obj, 60000, (unsigned char)active) == obj);
        memcpy(&vt, obj, sizeof vt);
        memcpy(&handle, obj + 8, sizeof handle);
        CHECK(vt && !handle);
        start(obj);
        memcpy(&handle, obj + 8, sizeof handle);
        CHECK(handle);
        if (!active) {
            stop(obj);
            memcpy(&handle, obj + 8, sizeof handle);
            CHECK(!handle);
        }
        dtor(obj);
        memcpy(&handle, obj + 8, sizeof handle);
        CHECK(!handle);
        unsigned period = 0;
        memcpy(&period, obj + 16, sizeof period);
        CHECK(period == 60000 && obj[20] == active);
        CHECK(!memcmp(&vt, obj, sizeof vt));
        CHECK(buf[0] == 0x92 && buf[25] == 0x92);
    }
    return 0;
}

int main(void) {
    CHECK(!test(LoadLibraryW(L"msvcr100.dll"), 1));
    CHECK(!test(LoadLibraryW(L"msvcr110.dll"), 0));
    CHECK(!test(LoadLibraryW(L"msvcr120.dll"), 0));
    puts("legacy_timer ok");
    puts("PASS legacy_timer");
    return 0;
}
