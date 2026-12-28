#undef _WIN32_WINNT
#include "check.h"

typedef void(__cdecl *pmt_fn)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef int(__cdecl *new_fn)(size_t);
typedef int(__cdecl *write_fn)(int, void *);
static volatile LONG rejected, oom;
static int(__cdecl *mode)(int);
static void __cdecl invalid(const wchar_t *expr, const wchar_t *fn, const wchar_t *file, unsigned line,
                            uintptr_t res) {
    if (!expr && !fn && !file && !line && !res && mode(3) == 1)
        InterlockedIncrement(&rejected);
}
static int __cdecl allocation_failed(size_t bytes) {
    if (bytes == INT64_MAX)
        InterlockedIncrement(&oom);
    return 0;
}

int main(void) {
    HMODULE ucrt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(ucrt);
#define GET(n) (void *)GetProcAddress(ucrt, n)
    pmt_fn(__cdecl * set_handler)(pmt_fn) = GET("_set_thread_local_invalid_parameter_handler");
    new_fn(__cdecl * set_new)(new_fn) = GET("_set_new_handler");
    int(__cdecl * set_new_mode)(int) = GET("_set_new_mode");
    int *(__cdecl * error)(void) = GET("_errno");
    void *(__cdecl * alloc)(size_t) = GET("malloc");
    void *(__cdecl * resize)(void *, size_t) = GET("realloc");
    void *(__cdecl * clear_resize)(void *, size_t, size_t) = GET("_recalloc");
    void *(__cdecl * expand)(void *, size_t) = GET("_expand");
    size_t(__cdecl * size)(void *) = GET("_msize");
    void *(__cdecl * align_alloc)(size_t, size_t) = GET("_aligned_malloc");
    void *(__cdecl * align_resize)(void *, size_t, size_t) = GET("_aligned_realloc");
    void *(__cdecl * align_clear_resize)(void *, size_t, size_t, size_t) = GET("_aligned_recalloc");
    void *(__cdecl * offset_resize)(void *, size_t, size_t, size_t) = GET("_aligned_offset_realloc");
    size_t(__cdecl * align_size)(void *, size_t, size_t) = GET("_aligned_msize");
    int(__cdecl * stream_text)(const char *, void *) = GET("fputs");
    write_fn stream[] = {GET("fputc"), GET("putc"), GET("_putc_nolock"), GET("_fputc_nolock")};
    int(__cdecl * heap_walk)(void *) = GET("_heapwalk");
    int(__cdecl * heap_check)(void) = GET("_heapchk");
    mode = GET("_set_error_mode");
    CHECK(set_handler && set_new && set_new_mode && mode && error && alloc && resize && clear_resize);
    CHECK(expand && size && align_alloc && align_resize && align_clear_resize && offset_resize && align_size);
    CHECK(stream_text && heap_walk && heap_check);
    int old_mode = mode(1);
    pmt_fn saved = set_handler(invalid);
    CHECK(mode(4) == -1 && *error() == 22 && mode(3) == 1 && rejected == 1);
    unsigned char *a = align_alloc(16, 64);
    CHECK(a && !((uintptr_t)a & 63));
    a[0] = 91;
    CHECK(!align_alloc(0, 64) && *error() == 22 && rejected == 2);
    CHECK(!align_resize(a, 30, 3) && *error() == 22 && rejected == 3);
    CHECK(!offset_resize(a, 9, 64, 9) && *error() == 22 && rejected == 4);
    CHECK(!align_clear_resize(a, 1, 32, 3) && *error() == 22 && rejected == 5);
    CHECK(align_size(a, 3, 0) == SIZE_MAX && *error() == 22 && rejected == 6);
    CHECK(!expand(NULL, 7) && *error() == 22 && rejected == 7);
    CHECK(a[0] == 91 && align_size(a, 64, 0) == 16);
    CHECK(!align_resize(a, 0, 64));
    for (unsigned i = 0; i < 4; ++i)
        CHECK(stream[i] && stream[i]('x', NULL) == -1);
    CHECK(stream_text("x", NULL) == -1 && *error() == 22 && rejected == 12);
    CHECK(heap_walk(NULL) == -6 && *error() == 22 && rejected == 13);
    CHECK(set_handler(saved) == invalid && mode(old_mode) == 1);

    unsigned char *p = alloc(16);
    CHECK(p && size(p) == 16);
    p[0] = 127;
    new_fn old_new = set_new(allocation_failed);
    int old_new_mode = set_new_mode(1);
    /* The requested extent plus header exceeds isize::MAX, rejected before host malloc. */
    CHECK(!resize(p, INT64_MAX) && *error() == 12 && oom == 1);
    CHECK(!clear_resize(p, 1, INT64_MAX) && *error() == 12 && oom == 2);
    CHECK(!resize(p, SIZE_MAX) && *error() == 12 && oom == 2);
    CHECK(set_new_mode(old_new_mode) == 1 && set_new(old_new) == allocation_failed);
    CHECK(size(p) == 16 && p[0] == 127 && expand(p, 4) == p);
    p = clear_resize(p, 2, 4);
    CHECK(p && size(p) == 8 && p[0] == 127 && !p[4] && !p[7]);
    CHECK(heap_check() == -2);
    unsigned char unaligned[26] = {0};
    unaligned[0] = unaligned[25] = 0xca;
    CHECK(heap_walk(unaligned + 1) == -5 && *error() == 40);
    CHECK(unaligned[0] == 0xca && unaligned[25] == 0xca);
    CHECK(!clear_resize(p, 0, 24));
    puts("PASS ucrt_heap");
    return 0;
}
