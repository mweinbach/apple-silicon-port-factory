// SRW, recursive critical sections and x64 desktop STL compatibility imports.
#undef _WIN32_WINNT
#include "check.h"

#define FIND(R, F, N, ...)                                      \
    R(WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F)
typedef struct {
    int64_t sec;
    LONG nsec;
} xtime64;
typedef int(WINAPI *TimedLock)(void *, const xtime64 *);
typedef int(WINAPI *MutexFn)(void *);
typedef void(WINAPI *ThreadExit)(int);
typedef struct {
    void *lock;
    TimedLock timed;
    MutexFn owns, unlock;
    ThreadExit leave;
    HANDLE ready;
} work;

static DWORD WINAPI wait_for_lock(void *arg) {
    work *w = arg;
    xtime64 now = {0, 0};
    if (w->owns(w->lock) || w->timed(w->lock, &now) != 2)
        return 12;
    if (!SetEvent(w->ready))
        return 13;
    xtime64 future = {INT64_MAX, 0};
    if (w->timed(w->lock, &future) != 0 || !w->owns(w->lock))
        return 14;
    if (w->unlock(w->lock) || w->owns(w->lock))
        return 15;
    w->leave(-147);
    return 16;
}

static unsigned callbacks;
static BOOL CALLBACK init_callback(INIT_ONCE *once, void *parameter, void **out) {
    if (!once || parameter != (void *)0x147 || !out)
        return FALSE;
    ++callbacks;
    if (callbacks == 1)
        return FALSE;
    *out = (void *)0x12340;
    return TRUE;
}

static int check_crt(HMODULE dll) {
    FIND(BOOL, packaged, "__crtIsPackagedApp", void);
    FIND(BOOLEAN, symlink_w, "__crtCreateSymbolicLinkW", LPCWSTR, LPCWSTR, DWORD);
    FIND(BOOL, get_info, "__crtGetFileInformationByHandleEx", HANDLE, int, void *, DWORD);
    FIND(BOOL, set_info, "__crtSetFileInformationByHandle", HANDLE, int, void *, DWORD);
    FIND(void, now, "__crtGetSystemTimePreciseAsFileTime", FILETIME *);
    FIND(BOOL, run_once, "__crtInitOnceExecuteOnce", INIT_ONCE *, PINIT_ONCE_FN, void *, void **);
    FIND(int, compare, "__crtCompareStringEx", LPCWSTR, DWORD, LPCWSTR, int, LPCWSTR, int);
    FIND(int, map, "__crtLCMapStringEx", LPCWSTR, DWORD, LPCWSTR, int, LPWSTR, int);
    FIND(int, locale, "__crtGetLocaleInfoEx", LPCWSTR, LCTYPE, LPWSTR, int);
    CHECK(compare(L"en-US", NORM_IGNORECASE, L"abcx", 3, L"ABC", 3) == CSTR_EQUAL);
    CHECK(compare(L"en-US", 0, L"alpha", 5, L"beta", 4) == CSTR_LESS_THAN);
    CHECK(compare(L"en-US", 0, NULL, 1, L"x", 1) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
    BYTE mapped[10];
    memset(mapped, 0x55, sizeof mapped);
    CHECK(map(L"en-US", LCMAP_UPPERCASE, L"Abc", -1, NULL, 0) == 4);
    CHECK(map(L"en-US", LCMAP_UPPERCASE, L"Abc", -1, (WCHAR *)(mapped + 1), 4) == 4);
    CHECK(!memcmp(mapped + 1, L"ABC", 8) && mapped[0] == 0x55 && mapped[9] == 0x55);
    CHECK(locale(L"en-US", LOCALE_SDECIMAL, NULL, 0) == 2);
    CHECK(!locale(L"en-US", LOCALE_SDECIMAL, (WCHAR *)(mapped + 1), 1) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(locale(L"en-US", LOCALE_SDECIMAL, (WCHAR *)(mapped + 1), 2) == 2 && !memcmp(mapped + 1, L".", 4));
    SetLastError(0x6123);
    CHECK(!packaged() && GetLastError() == 0x6123);
    CHECK(!symlink_w(L"", L"", 0x80) && GetLastError() == ERROR_INVALID_PARAMETER);
    BYTE file[42];
    memset(file, 0xda, sizeof file);
    CHECK(!get_info(INVALID_HANDLE_VALUE, 0, file + 1, 40) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!set_info(INVALID_HANDLE_VALUE, 0, file + 1, 40) && GetLastError() == ERROR_INVALID_HANDLE);
    for (unsigned i = 0; i < sizeof file; ++i)
        CHECK(file[i] == 0xda);
    now((FILETIME *)(file + 1));
    ULONGLONG value;
    memcpy(&value, file + 1, sizeof value);
    CHECK(value > 116444736000000000ULL && file[0] == 0xda && file[9] == 0xda);

    INIT_ONCE once = INIT_ONCE_STATIC_INIT;
    void *context = NULL;
    CHECK(!run_once(&once, init_callback, (void *)0x147, &context) && callbacks == 1);
    CHECK(run_once(&once, init_callback, (void *)0x147, &context) && callbacks == 2);
    CHECK(context == (void *)0x12340);
    context = NULL;
    CHECK(run_once(&once, init_callback, NULL, &context) && callbacks == 2 && context == (void *)0x12340);
    return 0;
}

static int check_dll(const char *name, int crt) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    FIND(void, init, "_Mtx_init_in_situ", void *, int);
    FIND(void, destroy, "_Mtx_destroy_in_situ", void *);
    FIND(int, timed, "_Mtx_timedlock", void *, const xtime64 *);
    FIND(int, unlock, "_Mtx_unlock", void *);
    FIND(int, owns, "_Mtx_current_owns", void *);
    FIND(void, mode, "__set_stl_sync_api_mode", int);
    FIND(void, end, "_Thrd_exit", int);
    FIND(void, cs_init, "_Mtxinit", void *);
    FIND(void, cs_lock, "_Mtxlock", void *);
    FIND(void, cs_unlock, "_Mtxunlock", void *);
    FIND(void, cs_delete, "_Mtxdst", void *);
    BYTE object[82], guard[18], held[82];
    memset(object, 0xab, sizeof object);
    memset(guard, 0xe5, sizeof guard);
    void *lock = object + 1;
    xtime64 *time = (xtime64 *)(guard + 1);
    xtime64 x = {1, 0};
    memcpy(time, &x, sizeof x);
    init(lock, 4);
    CHECK(timed(lock, time) == 2 && !owns(lock));
    x.sec = 0;
    memcpy(time, &x, sizeof x);
    CHECK(timed(lock, time) == 0 && owns(lock) && timed(lock, time) == 2);
    x.sec = INT64_MAX;
    memcpy(time, &x, sizeof x);
    CHECK(timed(lock, time) == 2);
    memcpy(held, object, sizeof held);
    mode(1);
    mode(2);
    mode(0);
    CHECK(!memcmp(held, object, sizeof held));
    work w = {lock, timed, owns, unlock, end, CreateEventW(NULL, FALSE, FALSE, NULL)};
    CHECK(w.ready);
    HANDLE thread = CreateThread(NULL, 0, wait_for_lock, &w, 0, NULL);
    CHECK(thread);
    CHECK(WaitForSingleObject(w.ready, 5000) == WAIT_OBJECT_0);
    CHECK(unlock(lock) == 0);
    CHECK(WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD code;
    CHECK(GetExitCodeThread(thread, &code) && code == (DWORD)-147);
    CHECK(CloseHandle(thread) && CloseHandle(w.ready));
    destroy(lock);
    init(lock, 0x104);
    CHECK(timed(lock, time) == 0 && timed(lock, NULL) == 0);
    CHECK(unlock(lock) == 0 && owns(lock) && unlock(lock) == 0 && !owns(lock));
    destroy(lock);
    CHECK(object[0] == 0xab && object[81] == 0xab && guard[0] == 0xe5 && guard[17] == 0xe5);

    memset(object, 0xd6, sizeof object);
    cs_init(lock);
    RTL_CRITICAL_SECTION state;
    memcpy(&state, lock, sizeof state);
    CHECK(state.SpinCount == 4000 && state.RecursionCount == 0);
    cs_lock(lock);
    cs_lock(lock);
    memcpy(&state, lock, sizeof state);
    CHECK(state.RecursionCount == 2);
    cs_unlock(lock);
    cs_unlock(lock);
    memcpy(&state, lock, sizeof state);
    CHECK(state.RecursionCount == 0);
    cs_delete(lock);
    CHECK(object[0] == 0xd6 && object[41] == 0xd6);
    if (crt)
        CHECK(check_crt(dll) == 0);
    return 0;
}
int main(void) {
    CHECK(check_dll("msvcp140.dll", 1) == 0);
    CHECK(check_dll("msvcp_win.dll", 0) == 0);
    puts("msvcp_desktop ok");
    puts("PASS msvcp_desktop");
    return 0;
}
