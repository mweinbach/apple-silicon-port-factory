// No child is run. Null names stop each call before command resolution.
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>

typedef void(__cdecl *Invalid)(const WCHAR *, const WCHAR *, const WCHAR *, unsigned, uintptr_t);
typedef Invalid(__cdecl *Setter)(Invalid);
static volatile unsigned global_calls, tls_calls, unexpected;
static void __cdecl global(const WCHAR *e, const WCHAR *f, const WCHAR *s, unsigned line,
                           uintptr_t reserved) {
    ++global_calls;
    if (e || f || s || line || reserved)
        ++unexpected;
}
static void __cdecl tls(const WCHAR *e, const WCHAR *f, const WCHAR *s, unsigned line, uintptr_t reserved) {
    ++tls_calls;
    if (e || f || s || line || reserved)
        ++unexpected;
}

#define BIND(name) ((void *)GetProcAddress(lib, (name)))
typedef intptr_t(__cdecl *SpawnVec)(int, const void *, const void *);
typedef intptr_t(__cdecl *SpawnEnv)(int, const void *, const void *, const void *);
typedef intptr_t(__cdecl *SpawnList)(int, const void *, const void *, ...);
typedef intptr_t(__cdecl *ExecVec)(const void *, const void *);
typedef intptr_t(__cdecl *ExecEnv)(const void *, const void *, const void *);
typedef intptr_t(__cdecl *ExecList)(const void *, const void *, ...);
static int validation(HMODULE lib, int vc, int narrow) {
    int *(__cdecl * get_errno)(void) = BIND("_errno");
    CHECK(get_errno);
    int *err = get_errno();
    CHECK(err);
    unsigned initial = global_calls;
#define FAILS(type, name, ...)                          \
    do {                                                \
        type fn = BIND(name);                           \
        CHECK(fn);                                      \
        *err = 0;                                       \
        CHECK(fn(__VA_ARGS__) == -1 && *err == EINVAL); \
    } while (0)
#define VECTORS(prefix)                                                 \
    do {                                                                \
        FAILS(SpawnVec, prefix "spawnv", 0, NULL, NULL);                \
        FAILS(SpawnVec, prefix "spawnvp", 1, NULL, NULL);               \
        FAILS(SpawnEnv, prefix "spawnve", 0, NULL, NULL, NULL);         \
        FAILS(SpawnEnv, prefix "spawnvpe", 1, NULL, NULL, NULL);        \
        FAILS(ExecVec, prefix "execv", NULL, NULL);                     \
        FAILS(ExecVec, prefix "execvp", NULL, NULL);                    \
        FAILS(ExecEnv, prefix "execve", NULL, NULL, NULL);              \
        FAILS(ExecEnv, prefix "execvpe", NULL, NULL, NULL);             \
        FAILS(SpawnList, prefix "spawnl", 0, NULL, NULL, NULL);         \
        FAILS(SpawnList, prefix "spawnlp", 0, NULL, NULL, NULL);        \
        FAILS(SpawnList, prefix "spawnle", 0, NULL, NULL, NULL, NULL);  \
        FAILS(SpawnList, prefix "spawnlpe", 0, NULL, NULL, NULL, NULL); \
        FAILS(ExecList, prefix "execl", NULL, NULL, NULL);              \
        FAILS(ExecList, prefix "execlp", NULL, NULL, NULL);             \
        FAILS(ExecList, prefix "execle", NULL, NULL, NULL, NULL);       \
        FAILS(ExecList, prefix "execlpe", NULL, NULL, NULL, NULL);      \
    } while (0)
    VECTORS("_");
    if (!narrow)
        VECTORS("_w");
    CHECK(global_calls == initial + (vc ? 32 : 0) && !tls_calls && !unexpected);
    return 0;
}

typedef int(__cdecl *Sized)(size_t);
typedef void(__cdecl *Void)(void);
static int __cdecl retry(size_t size) {
    (void)size;
    ++unexpected;
    return 0;
}
static void __cdecl ignored(void) {
    ++unexpected;
}

static int alloc_and_rtti(HMODULE lib, int version) {
    Sized(__cdecl * install)(Sized) = BIND("?_set_new_handler@@YAP6AH_K@ZP6AH0@Z@Z");
    Sized(__cdecl * query)(void) = BIND("?_query_new_handler@@YAP6AH_K@ZXZ");
    Void(__cdecl * reset)(Void) = BIND("?set_new_handler@@YAP6AXXZP6AXXZ@Z");
    CHECK(install && query && reset);
    Sized saved = install(retry);
    CHECK(query() == retry && !reset(ignored) && !query());
    CHECK(!install(retry) && query() == retry && !reset(NULL) && !query());
    CHECK(!install(saved) && !unexpected);
    if (version && version <= 100) {
        void **old = BIND("??_7exception@@6B@"), **modern = BIND("??_7exception@std@@6B@");
        int(__cdecl * before)(const void *, const void *) = BIND("?before@type_info@@QEBAHAEBV1@@Z");
        const unsigned char *(__cdecl * type_id)(void *) = BIND("__RTtypeid");
        CHECK(old && modern && old != modern && before && type_id);
        unsigned char obj[26] = {0};
        memcpy(obj + 1, &old, sizeof old);
        const unsigned char *a = type_id(obj + 1);
        memcpy(obj + 1, &modern, sizeof modern);
        const unsigned char *b = type_id(obj + 1);
        CHECK(a && b && a != b && !strcmp((const char *)a + 16, ".?AVexception@@"));
        CHECK(!strcmp((const char *)b + 16, ".?AVexception@std@@"));
        CHECK(before(a, b) == 1 && !before(a, a) && !before(b, a));
    }
    return 0;
}

static volatile int trace;
static int(__cdecl *enqueue)(Void);
static void __cdecl late(void) {
    trace = trace * 10 + 3;
}
static void __cdecl first(void) {
    trace = trace * 10 + 1;
    if (enqueue(late))
        ++unexpected;
}
static int __cdecl second(void) {
    trace = trace * 10 + 2;
    return 0;
}
static int cleanup(HMODULE lib) {
    typedef int(__cdecl * OnExit)(void);
    OnExit(__cdecl * onexit)(OnExit) = BIND("_onexit");
    Void cexit = BIND("_cexit"), noop = BIND("_c_exit");
    enqueue = BIND("atexit");
    CHECK(onexit && cexit && noop && enqueue);
    CHECK(!enqueue(first) && onexit(second) == second);
    noop();
    CHECK(trace == 0);
    cexit();
    CHECK(trace == 21 && !unexpected);
    cexit();
    CHECK(trace == 213 && !unexpected);
    cexit();
    CHECK(trace == 213 && !unexpected);
    return 0;
}

int main(void) {
    HMODULE ucrt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(ucrt);
    Setter set_global = (void *)GetProcAddress(ucrt, "_set_invalid_parameter_handler");
    Setter set_tls = (void *)GetProcAddress(ucrt, "_set_thread_local_invalid_parameter_handler");
    CHECK(set_global && set_tls);
    Invalid old_global = set_global(global), old_tls = set_tls(tls);
    const WCHAR *names[] = {L"crtdll.dll",   L"msvcrt.dll",   L"msvcr80.dll", L"msvcr90.dll",
                            L"msvcr100.dll", L"msvcr110.dll", L"msvcr120.dll"};
    for (unsigned i = 0; i < 7; ++i) {
        HMODULE lib = LoadLibraryW(names[i]);
        CHECK(lib);
        CHECK(!validation(lib, i >= 2, i == 0));
        if (i)
            CHECK(!alloc_and_rtti(lib, i == 1 ? 0 : 60 + 10 * i));
        if (i == 1)
            CHECK(!cleanup(lib));
        CHECK(FreeLibrary(lib));
    }
    CHECK(global_calls == 160 && !tls_calls && !unexpected);
    CHECK(set_tls(old_tls) == tls && set_global(old_global) == global);
    CHECK(FreeLibrary(ucrt));
    puts("PASS legacy_handlers");
    return 0;
}
