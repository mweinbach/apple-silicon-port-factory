#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>

typedef void(__cdecl *invalid_fn)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef invalid_fn(__cdecl *set_invalid_fn)(invalid_fn);
typedef int(__cdecl *cmp_fn)(const void *, const void *);
typedef int(__cdecl *cmp_s_fn)(void *, const void *, const void *);
typedef struct {
    int quot, rem;
} quotient32;
typedef struct {
    int64_t quot, rem;
} quotient64;

static volatile unsigned invalid_count;
static void __cdecl invalid(const wchar_t *expr, const wchar_t *func, const wchar_t *file, unsigned line,
                            uintptr_t reserved) {
    (void)expr;
    (void)func;
    (void)file;
    (void)line;
    (void)reserved;
    ++invalid_count;
}
static int value(const void *p) {
    uint16_t v = 0;
    if (p)
        memcpy(&v, p, sizeof v);
    return v % 1000;
}
static int __cdecl compare(const void *a, const void *b) {
    return value(a) - value(b);
}
static int __cdecl compare_s(void *context, const void *a, const void *b) {
    if (!context)
        return compare(b, a);
    ++*(unsigned *)context;
    return compare(a, b);
}

int main(void) {
    HMODULE mod = LoadLibraryW(L"ucrtbase.dll");
    CHECK(mod);
    void(__cdecl * sort)(void *, size_t, size_t, cmp_fn) = (void *)GetProcAddress(mod, "qsort");
    void(__cdecl * sort_s)(void *, size_t, size_t, cmp_s_fn, void *) = (void *)GetProcAddress(mod, "qsort_s");
    void *(__cdecl * search)(const void *, const void *, size_t, size_t, cmp_fn) =
        (void *)GetProcAddress(mod, "bsearch");
    void *(__cdecl * search_s)(const void *, const void *, size_t, size_t, cmp_s_fn, void *) =
        (void *)GetProcAddress(mod, "bsearch_s");
    void *(__cdecl * append)(const void *, void *, unsigned *, size_t, cmp_s_fn, void *) =
        (void *)GetProcAddress(mod, "_lsearch_s");
    int(__cdecl * random_word)(unsigned *) = (void *)GetProcAddress(mod, "rand_s");
    int *(__cdecl * err)(void) = (void *)GetProcAddress(mod, "_errno");
    set_invalid_fn set = (void *)GetProcAddress(mod, "_set_thread_local_invalid_parameter_handler");
    quotient32(__cdecl * div32)(int, int) = (void *)GetProcAddress(mod, "div");
    quotient64(__cdecl * div64)(int64_t, int64_t) = (void *)GetProcAddress(mod, "lldiv");
    CHECK(sort && sort_s && search && search_s && append && random_word && err && set && div32 && div64);
    quotient32 a = div32(-17, 5);
    quotient64 b = div64(-INT64_C(4294967297), -2);
    CHECK(a.quot == -3 && a.rem == -2 && b.quot == 2147483648LL && b.rem == -1);

    unsigned char storage[22];
    unsigned char *data = storage + 1;
    const uint16_t input[] = {1003, 2007, 3006, 4005, 5004, 6003, 7002, 8001, 9000};
    const uint16_t expected[] = {9000, 8001, 7002, 6003, 1003, 5004, 4005, 3006, 2007};
    memset(storage, 0xcc, sizeof storage);
    memcpy(data, input, sizeof input);
    sort(data, 9, 2, compare);
    CHECK(!memcmp(data, expected, sizeof expected));
    CHECK(search(NULL, data, 9, 2, compare) == data);
    unsigned calls = 0;
    uint16_t key = 3;
    CHECK(search_s(&key, data, 8, 2, compare_s, &calls) == data + 6 && calls == 1);
    sort_s(data, 8, 2, compare_s, &calls);
    CHECK(calls == 29);
    sort_s(data, 9, 2, compare_s, NULL);
    CHECK(value(data) == 7 && value(data + 16) == 0);
    CHECK(value(search_s(&key, data, 9, 2, compare_s, NULL)) == 3);

    unsigned char counter[6] = {0xcc, 9, 0, 0, 0, 0xdd};
    key = 42;
    CHECK(append(&key, data, (unsigned *)(counter + 1), 2, compare_s, &calls) == data + 18);
    CHECK(calls == 38 && value(data + 18) == 42 && counter[1] == 10);
    CHECK(counter[0] == 0xcc && counter[5] == 0xdd && storage[0] == 0xcc && storage[21] == 0xcc);

    unsigned char out[6] = {0xaa, 0, 0, 0, 0, 0xbb};
    CHECK(random_word((unsigned *)(out + 1)) == 0 && out[0] == 0xaa && out[5] == 0xbb);
    invalid_fn saved = set(invalid);
    *err() = 99;
    sort(NULL, 0, 2, compare);
    void *empty = search(&key, NULL, 0, 2, compare);
    int empty_errno = *err();
    sort(data, 2, 2, NULL);
    void *bad = search_s(&key, data, 2, 2, NULL, &calls);
    int rc = random_word(NULL);
    int invalid_errno = *err();
    sort_s(data, SIZE_MAX, 2, compare_s, &calls);
    int range_errno = *err();
    set(saved);
    CHECK(!empty && empty_errno == 99 && !bad && rc == EINVAL && invalid_errno == EINVAL);
    CHECK(invalid_count == 3 && calls == 38 && range_errno == ERANGE && value(data) == 7);
    CHECK(FreeLibrary(mod));
    puts("PASS ucrt_utility");
    return 0;
}
