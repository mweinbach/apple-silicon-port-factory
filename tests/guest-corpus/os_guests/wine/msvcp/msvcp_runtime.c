// Native Win64 call shapes. These functions are all dynamically resolved.
#undef _WIN32_WINNT
#include "check.h"
#define RESOLVE(ret, local, spelling, ...)                                   \
    ret(WINAPI *local)(__VA_ARGS__) = (void *)GetProcAddress(dll, spelling); \
    CHECK(local != NULL)

typedef struct {
    HANDLE hnd;
    DWORD id;
} thread_record;
typedef struct {
    int64_t seconds;
    int32_t nanos;
} xtime_record;

static int runtime(const wchar_t *name, int full) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    RESOLVE(thread_record, current, "_Thrd_current", void);
    RESOLVE(int, equal, "_Thrd_equal", thread_record, thread_record);
    RESOLVE(int, diff, "_Xtime_diff_to_millis2", const xtime_record *, const xtime_record *);
    RESOLVE(int, init, "_Mtx_init", void **, int);
    RESOLVE(int, lock, "_Mtx_lock", void *);
    RESOLVE(int, unlock, "_Mtx_unlock", void *);
    RESOLVE(void, destroy, "_Mtx_destroy", void *);
    RESOLVE(void *, internal, "_Mtx_getconcrtcs", void *);
    RESOLVE(int, owned, "_Mtx_current_owns", void *);
    RESOLVE(unsigned, next, "?GetNextAsyncId@platform@details@Concurrency@@YAIXZ", void);
    RESOLVE(short, xexp, "_Exp", double *, double, short);
    RESOLVE(short, dtest, "_Dtest", const double *);
    RESOLVE(double, lgamma_stl, "?_XLgamma@std@@YANN@Z", double);
    RESOLVE(double, stodx, "_Stodx", const char *, char **, long, int *);
    RESOLVE(long, stolx, "_Stolx", const char *, char **, int, int *);
    RESOLVE(unsigned long, stoulx, "_Stoulx", const char *, char **, int, int *);
    RESOLVE(const wchar_t *, classify, "_Getwctypes", const wchar_t *, const wchar_t *, short *, void *);
    RESOLVE(int, widen, "_To_wide", const char *, wchar_t *);
    RESOLVE(int, narrow, "_To_byte", const wchar_t *, char *);

    thread_record t = current();
    CHECK(t.id == GetCurrentThreadId() && t.hnd == GetCurrentThread());
    thread_record t2 = t;
    t2.hnd = NULL;
    CHECK(equal(t, t2));
    ++t2.id;
    CHECK(!equal(t, t2));
    xtime_record start = {10, 900000000}, end = {11, 50000001};
    CHECK(diff(&end, &start) == 151 && diff(&start, &end) == 0);

    unsigned char slot[10];
    memset(slot, 0x39, sizeof(slot));
    CHECK(init((void **)(slot + 1), 0x102) == 0);
    void *m = NULL;
    memcpy(&m, slot + 1, sizeof(m));
    CHECK(m != NULL && slot[0] == 0x39 && slot[9] == 0x39);
    CHECK(internal(m) == (char *)m + 16);
    CHECK(!owned(m) && lock(m) == 0 && owned(m));
    CHECK(lock(m) == 0 && unlock(m) == 0 && owned(m));
    CHECK(unlock(m) == 0 && !owned(m));
    destroy(m);
    unsigned id = next();
    CHECK(next() == id + 1);

    double x = 0.0;
    CHECK(xexp(&x, 1.5, -1) == -1 && x == 0.75);
    const double *denorm = (const double *)GetProcAddress(dll, "_Denorm");
    CHECK(denorm != NULL && dtest(denorm) == -2);
    const int64_t *bad = (const int64_t *)GetProcAddress(dll, "?_BADOFF@std@@3_JB");
    CHECK(bad && *bad == -1);
    x = lgamma_stl(5.0);
    CHECK(x > 3.17805 && x < 3.17806);
    int err = -1;
    char *tail = NULL;
    x = stodx("2.5?", &tail, 1, &err);
    CHECK(err == 0 && x == 25.0 && tail && *tail == '?');
    CHECK(stolx("2147483648#", &tail, 10, &err) == (-2147483647L - 1));
    CHECK(err == 34 && *tail == '#');
    CHECK(stoulx("-255@", &tail, 10, &err) == 0xffffff01u);
    CHECK(err == 0 && *tail == '@');
    short masks[3];
    const wchar_t input[] = L"A8 ";
    CHECK(classify(input, input + 3, masks, NULL) == input + 3);
    CHECK((masks[0] & 1) && (masks[1] & 4) && (masks[2] & 8));
    wchar_t wide[260];
    char bytes[260];
    CHECK(widen("abc", wide) == 4 && wide[3] == 0);
    CHECK(narrow(wide, bytes) == 4 && !strcmp(bytes, "abc"));
    if (full) {
        RESOLVE(HANDLE, make_sem, "__crtCreateSemaphoreExW", void *, LONG, LONG, LPCWSTR, DWORD, DWORD);
        HANDLE sem = make_sem(NULL, 1, 2, NULL, 0, SEMAPHORE_ALL_ACCESS);
        CHECK(sem != NULL);
        CHECK(WaitForSingleObject(sem, 0) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(sem, 0) == WAIT_TIMEOUT);
        CHECK(ReleaseSemaphore(sem, 2, NULL));
        CHECK(!ReleaseSemaphore(sem, 1, NULL));
        CHECK(CloseHandle(sem));
    }
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(runtime(L"msvcp140.dll", 1) == 0);
    CHECK(runtime(L"msvcp_win.dll", 0) == 0);
    puts("msvcp_runtime ok");
    puts("PASS msvcp_runtime");
    return 0;
}
