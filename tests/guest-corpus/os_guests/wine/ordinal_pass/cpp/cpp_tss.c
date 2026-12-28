// VC11 and VC12 thread-specific values and versioned future error maps.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); CHECK(F)
static int (WINAPI *assign)(int, void *);
static void *(WINAPI *value)(int);
static void (WINAPI *finish)(int);
static int key;
static LONG calls, errors;

static void WINAPI clear(void *arg) {
    if (arg != &calls || value(key)) InterlockedIncrement(&errors);
    InterlockedIncrement(&calls);
    if (assign(key, arg)) InterlockedIncrement(&errors);
}

static int WINAPI worker(void *arg) {
    if (value(key)) return 1;
    if (assign(key, &calls) || value(key) != &calls) return 2;
    if (arg) finish(45);
    return 72;
}

static int test(const char *name, int first) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    BIND(int, create, "_Tss_create", int *, void (WINAPI *)(void *));
    BIND(int, drop, "_Tss_delete", int);
    BIND(int, spawn, "_Thrd_create", void *, int (WINAPI *)(void *), void *);
    BIND(int, join, "_Thrd_join", void *, int *);
    BIND(const char *, map, "?_Future_error_map@std@@YAPEBDH@Z", int);
    assign = (void *)GetProcAddress(dll, "_Tss_set");
    value = (void *)GetProcAddress(dll, "_Tss_get");
    finish = (void *)GetProcAddress(dll, "_Thrd_exit");
    CHECK(assign && value && finish);
    CHECK(map(first - 1) == NULL && map(first + 4) == NULL);
    CHECK(strcmp(map(first), "broken promise") == 0 && strcmp(map(first+3), "no state") == 0);
    if (!first) {
        BIND(const char *, what, "?_Get_future_error_what@std@@YAPEBDH@Z", int);
        CHECK(what(2) == map(2));
    }
    CHECK(!create(&key, clear) && key == 0);
    CHECK(!value(key) && !assign(key, &key));
    CHECK(assign(-1, &key) == 4 && !value(-1) && drop(1000) == 4);
    for (int i = 0; i < 2; ++i) {
        BYTE thread[18];
        memset(thread, 0xe4, sizeof(thread));
        errors = calls = 0;
        int code = -1;
        CHECK(!spawn(thread+1, worker, i ? &key : NULL));
        CHECK(!join(thread+1, &code));
        CHECK(thread[0] == 0xe4 && thread[17] == 0xe4);
        CHECK(code == (i ? 45 : 72));
        CHECK(calls == 4 && !errors);
        CHECK(value(key) == &key);
    }
    CHECK(!drop(key));
    CHECK(!create(&key, NULL) && key == 0 && value(key) == NULL);
    CHECK(!drop(key));
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(!test("msvcp110.dll", 0));
    CHECK(!test("msvcp120.dll", 1));
    CHECK(!test("msvcp120_app.dll", 1));
    puts("PASS cpp_tss");
    return 0;
}
