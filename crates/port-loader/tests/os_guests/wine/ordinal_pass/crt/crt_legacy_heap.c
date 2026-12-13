// VC8–12 release CRT allocation, type-name and C++ handler ABIs.
#undef _WIN32_WINNT
#include "check.h"

typedef void *(__cdecl *malloc_crt_t)(size_t);
typedef void *(__cdecl *calloc_crt_t)(size_t, size_t);
typedef void *(__cdecl *realloc_crt_t)(void *, size_t);
typedef void *(__cdecl *recalloc_crt_t)(void *, size_t, size_t);
typedef void (__cdecl *free_t)(void *);
typedef unsigned (__cdecl *set_wait_t)(unsigned);
typedef int (__cdecl *set_size_t)(size_t);
typedef int (__cdecl *get_size_t)(size_t *);
typedef int *(__cdecl *errno_t_fn)(void);
typedef size_t (__cdecl *used_t)(size_t *, size_t *);
typedef char *(__cdecl *name_t)(char *, const char *, int, unsigned short);
typedef int (__cdecl *validate_t)(const void *, unsigned);
typedef int (__cdecl *execute_t)(uintptr_t);
typedef uintptr_t (__cdecl *set_t)(uintptr_t);
typedef uintptr_t (__cdecl *reset_t)(int);

static unsigned invalid_calls;
static void __cdecl on_invalid(const wchar_t *expr, const wchar_t *fn, const wchar_t *file, unsigned line, uintptr_t reserved) {
    if (!expr && !fn && !file && !line && !reserved) ++invalid_calls;
}
static void __cdecl never_called(void) { ++invalid_calls; }

#define RESOLVE(type, sym) ((type)(void *)GetProcAddress(mod, sym))
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    const wchar_t *names[] = {L"msvcr80.dll", L"msvcr90.dll", L"msvcr100.dll", L"msvcr110.dll", L"msvcr120.dll"};
    for (int v = 0; v < 5; ++v) {
        HMODULE mod = LoadLibraryW(names[v]);
        CHECK(mod);
        set_wait_t set_wait = RESOLVE(set_wait_t, "_set_malloc_crt_max_wait");
        malloc_crt_t alloc = RESOLVE(malloc_crt_t, "_malloc_crt");
        calloc_crt_t zero = RESOLVE(calloc_crt_t, "_calloc_crt");
        realloc_crt_t resize = RESOLVE(realloc_crt_t, "_realloc_crt");
        recalloc_crt_t grow = RESOLVE(recalloc_crt_t, "_recalloc_crt");
        free_t drop = RESOLVE(free_t, "free");
        free_t freea = RESOLVE(free_t, "_freea_s");
        used_t used = RESOLVE(used_t, "_heapused");
        errno_t_fn err = RESOLVE(errno_t_fn, "_errno");
        name_t undname = RESOLVE(name_t, "__unDNameHelper");
        CHECK(alloc && zero && resize && grow && drop && freea && set_wait && err && used && undname);
        unsigned initial = set_wait(1);
        CHECK(set_wait(0) == 1);
        unsigned char *p = zero(3, 7);
        CHECK(p && p[20] == 0);
        p[20] = 0xab;
        p = grow(p, 4, 9);
        CHECK(p && p[20] == 0xab && p[35] == 0);
        CHECK(!resize(p, 0));
        CHECK(!zero(SIZE_MAX, 8) && *err() == 12);
        CHECK(set_wait(initial) == 0);
        size_t a = 12, b = 34;
        CHECK(used(&a, &b) == 0 && *err() == 40 && a == 12 && b == 34);
        p = alloc(24);
        CHECK(p);
        *(unsigned *)p = 0xdddd;
        freea(p + 16);
        freea(NULL);
        unsigned char stack[24] = {0xcc, 0xcc, 0, 0};
        freea(stack + 16);
        CHECK(stack[0] == 0xcc && stack[1] == 0xcc);
        char *type = undname(NULL, "H", 0, 0);
        CHECK(type && strcmp(type, "int") == 0);
        drop(type);
        char buf[] = "........";
        CHECK(undname(buf, "?read@Buf@@QEBAHXZ", 8, 0x1000) == buf && !strcmp(buf, "Buf::re"));
        CHECK(!undname(buf, NULL, 8, 0));
        validate_t read_ok = RESOLVE(validate_t, "?_ValidateRead@@YAHPEBXI@Z");
        validate_t write_ok = RESOLVE(validate_t, "?_ValidateWrite@@YAHPEAXI@Z");
        execute_t exec_ok = RESOLVE(execute_t, "?_ValidateExecute@@YAHP6A_JXZ@Z");
        CHECK(read_ok && write_ok && exec_ok);
        CHECK(!read_ok(NULL, 1) && read_ok((const void *)1, UINT_MAX) == 1);
        CHECK(write_ok(buf, sizeof(buf)) == 1 && !write_ok(NULL, 0));
        CHECK(!exec_ok(0) && exec_ok((uintptr_t)&never_called));
        set_t set_term = RESOLVE(set_t, "?set_terminate@@YAP6AXXZP6AXXZ@Z");
        reset_t reset_term = RESOLVE(reset_t, "?set_terminate@@YAP6AXXZH@Z");
        CHECK(set_term && reset_term);
        uintptr_t old_term = set_term((uintptr_t)&never_called);
        CHECK(reset_term(-1) == 0 && reset_term(0) == (uintptr_t)&never_called);
        set_term(old_term);
        if (v < 2) {
            set_size_t set_size = RESOLVE(set_size_t, "_set_amblksiz");
            get_size_t get_size = RESOLVE(get_size_t, "_get_amblksiz");
            set_t handler = RESOLVE(set_t, "_set_invalid_parameter_handler");
            CHECK(set_size && get_size && handler);
            uintptr_t old_handler = handler((uintptr_t)&on_invalid);
            size_t size = 0, old_size = 0;
            CHECK(get_size(&old_size) == 0 && set_size(UINT_MAX) == 0);
            CHECK(get_size(&size) == 0 && size == UINT_MAX);
            unsigned before = invalid_calls;
            CHECK(set_size(0) == 22 && set_size((size_t)UINT_MAX + 1) == 22);
            CHECK(invalid_calls == before + 2 && get_size(&size) == 0 && size == UINT_MAX);
            CHECK(set_size(old_size) == 0);
            handler(old_handler);
        }
        if (v == 0) {
            malloc_crt_t m8 = RESOLVE(malloc_crt_t, "@_malloc_crt@4");
            calloc_crt_t c8 = RESOLVE(calloc_crt_t, "@_calloc_crt@8");
            realloc_crt_t r8 = RESOLVE(realloc_crt_t, "@_realloc_crt@8");
            CHECK(m8 && c8 && r8);
            void *block = m8(5);
            CHECK(block);
            drop(block);
            p = c8(2, 9);
            CHECK(p && !p[17]);
            p[3] = 42;
            p = r8(p, 33);
            CHECK(p && p[3] == 42);
            drop(p);
        }
    }
    CHECK(invalid_calls == 4);
    puts("PASS crt_legacy_heap");
    return 0;
}
