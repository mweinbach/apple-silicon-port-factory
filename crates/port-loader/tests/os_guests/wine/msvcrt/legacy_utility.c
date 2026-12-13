// CRT secure-comparison callbacks, odd-address outputs and per-generation
// invalid-parameter selection. Call addresses from their actual DLLs.
#undef _WIN32_WINNT
#include "check.h"

typedef int(__cdecl *Compare)(void *, const void *, const void *);
typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Invalid(__cdecl *Setter)(Invalid);
static volatile unsigned process_count, thread_count, bad_context, comparisons;
static const uintptr_t context = UINT64_C(0x12345678fedcba98);
static int __cdecl cmp(void *ctx, const void *a, const void *b) {
    unsigned short x, y;
    ++comparisons;
    if ((uintptr_t)ctx != context)
        ++bad_context;
    memcpy(&x, a, sizeof(x));
    memcpy(&y, b, sizeof(y));
    return (int)x - (int)y;
}
static void __cdecl global_handler(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d,
                                   uintptr_t e) {
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    (void)e;
    ++process_count;
}
static void __cdecl thread_handler(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d,
                                   uintptr_t e) {
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    (void)e;
    ++thread_count;
}

int main(void) {
    HMODULE old = LoadLibraryW(L"msvcrt.dll");
    HMODULE crt = LoadLibraryW(L"msvcr120.dll");
    HMODULE ucrt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(old && crt && ucrt);
    void(__cdecl * sort)(void *, size_t, size_t, Compare, void *) = (void *)GetProcAddress(old, "qsort_s");
    void *(__cdecl * search)(const void *, const void *, size_t, size_t, Compare, void *) =
        (void *)GetProcAddress(crt, "bsearch_s");
    void *(__cdecl * insert)(const void *, void *, unsigned *, size_t, Compare, void *) =
        (void *)GetProcAddress(crt, "_lsearch_s");
    void *(__cdecl * find)(const void *, const void *, unsigned *, size_t, Compare, void *) =
        (void *)GetProcAddress(old, "_lfind_s");
    void *(__cdecl * allocate)(size_t, size_t, size_t) =
        (void *)GetProcAddress(old, "_aligned_offset_malloc");
    size_t(__cdecl * usable)(void *, size_t, size_t) = (void *)GetProcAddress(crt, "_aligned_msize");
    void *(__cdecl * grow)(void *, size_t, size_t, size_t, size_t) =
        (void *)GetProcAddress(crt, "_aligned_offset_recalloc");
    void(__cdecl * release)(void *) = (void *)GetProcAddress(crt, "_aligned_free");
    int(__cdecl * random_value)(unsigned *) = (void *)GetProcAddress(old, "rand_s");
    Setter global = (void *)GetProcAddress(crt, "_set_invalid_parameter_handler");
    Setter thread = (void *)GetProcAddress(ucrt, "_set_thread_local_invalid_parameter_handler");
    CHECK(sort && search && insert && find && allocate && usable && grow && release && random_value);
    CHECK(global && thread);
    unsigned char values[10] = {0xa5, 9, 0, 2, 0, 7, 0, 0xff, 0xff, 0xa5};
    unsigned char n[6] = {0xc5, 3, 0, 0, 0, 0xc5};
    unsigned short key = 5;
    void *ctx = (void *)context;
    unsigned char *base = values + 1;
    unsigned *count = (void *)(n + 1);
    CHECK(insert(&key, base, count, 2, cmp, ctx) == base + 6);
    CHECK(!memcmp(n, "\xc5\4\0\0\0\xc5", 6));
    CHECK(find(&key, base, count, 2, cmp, ctx) == base + 6);
    sort(base, 4, 2, cmp, ctx);
    const unsigned char expected[] = {0xa5, 2, 0, 5, 0, 7, 0, 9, 0, 0xa5};
    CHECK(!memcmp(values, expected, sizeof(expected)));
    CHECK(search(&key, base, 4, 2, cmp, ctx) == base + 2);
    CHECK(!bad_context && comparisons > 6);
    CHECK(!random_value(count));
    CHECK(n[0] == 0xc5 && n[5] == 0xc5);

    unsigned char *p = allocate(21, 32, 7);
    CHECK(p && !(((uintptr_t)p + 7) & 31));
    size_t before = usable(p, 32, 7);
    CHECK(before >= 21 && before < 1024);
    memset(p, 0x7e, 21);
    p = grow(p, 1, before + 31, 32, 7);
    CHECK(p && !(((uintptr_t)p + 7) & 31));
    for (int i = 0; i < 21; i++)
        CHECK(p[i] == 0x7e);
    for (int i = 0; i < 31; i++)
        CHECK(!p[before + i]);
    release(p);

    Invalid old_process = global(global_handler);
    Invalid old_thread = thread(thread_handler);
    CHECK(!allocate(13, 3, 0));
    CHECK(!grow(NULL, 1, 8, 16, 8));
    CHECK(!search(NULL, NULL, 1, 2, cmp, ctx));
    CHECK(random_value(NULL) == 22);
    CHECK(global(old_process) == global_handler && thread(old_thread) == thread_handler);
    CHECK(process_count == 4 && thread_count == 0);
    CHECK(FreeLibrary(ucrt) && FreeLibrary(crt) && FreeLibrary(old));
    puts("PASS legacy_utility");
    return 0;
}
