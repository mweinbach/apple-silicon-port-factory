#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>
#include <limits.h>
#include <time.h>

typedef unsigned char U8;
typedef void(__cdecl *Handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Handler(__cdecl *Install)(Handler);
typedef size_t(__cdecl *Length)(const char *, size_t);

static unsigned process_visits, thread_visits, unexpected, nested;
static Length ucrt_length;

static void __cdecl on_thread(const wchar_t *expr, const wchar_t *func, const wchar_t *file, unsigned line,
                              uintptr_t reserved) {
    ++thread_visits;
    if (expr || func || file || line || reserved)
        ++unexpected;
}
static void __cdecl on_process(const wchar_t *expr, const wchar_t *func, const wchar_t *file, unsigned line,
                               uintptr_t reserved) {
    ++process_visits;
    if (expr || func || file || line || reserved)
        ++unexpected;
    if (nested) {
        nested = 0;
        if (ucrt_length(NULL, 1) != SIZE_MAX)
            ++unexpected;
    }
}

#define PROC(id, ret, name, ...)                                       \
    ret(__cdecl *id)(__VA_ARGS__) = (void *)GetProcAddress(dll, name); \
    CHECK(id)

static int exercise(const wchar_t *name, int version) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll);
    Install install = NULL;
    Handler saved = NULL;
    if (version >= 80) {
        install = (void *)GetProcAddress(dll, "_set_invalid_parameter_handler");
        CHECK(install);
        saved = install(on_process);
    }
    const unsigned threads = thread_visits, process = process_visits;
    PROC(err, int *, "_errno", void);
    PROC(clock_fn, unsigned, "_getsystime", struct tm *);
    PROC(find, U8 *, "_mbsstr", const U8 *, const U8 *);
    const U8 *s = (const U8 *)"A";
    /* Reenter UCRT from the first legacy process callback. */
    nested = version != 140;
    *err() = 0;
    CHECK(!find(s, NULL) && *err() == EINVAL);
    CHECK(!nested && !unexpected);
    CHECK(clock_fn(NULL) == 0 && *err() == EINVAL);
    unsigned calls = 2;
    if (version >= 0) {
        PROC(cmp, int, "_mbsncoll", const U8 *, const U8 *, size_t);
        PROC(icmp, int, "_mbsnicoll", const U8 *, const U8 *, size_t);
        CHECK(cmp(NULL, s, 1) == INT_MAX);
        CHECK(icmp(s, NULL, 1) == INT_MAX);
        calls += 2;
    }
    if (version >= 80) {
        PROC(find_l, U8 *, "_mbsstr_l", const U8 *, const U8 *, void *);
        PROC(cmp_l, int, "_mbsncoll_l", const U8 *, const U8 *, size_t, void *);
        PROC(icmp_l, int, "_mbsnicoll_l", const U8 *, const U8 *, size_t, void *);
        PROC(length, size_t, "_mbstrnlen", const char *, size_t);
        PROC(length_l, size_t, "_mbstrnlen_l", const char *, size_t, void *);
        PROC(cat, int, "_mbsncat_s", U8 *, size_t, const U8 *, size_t);
        PROC(cat_l, int, "_mbsncat_s_l", U8 *, size_t, const U8 *, size_t, void *);
        PROC(set, int, "_mbsset_s", U8 *, size_t, unsigned);
        PROC(set_l, int, "_mbsset_s_l", U8 *, size_t, unsigned, void *);
        PROC(setn, int, "_mbsnset_s", U8 *, size_t, unsigned, size_t);
        PROC(setn_l, int, "_mbsnset_s_l", U8 *, size_t, unsigned, size_t, void *);
        PROC(setb, int, "_mbsnbset_s", U8 *, size_t, unsigned, size_t);
        PROC(setb_l, int, "_mbsnbset_s_l", U8 *, size_t, unsigned, size_t, void *);
        CHECK(!find_l(NULL, s, NULL));
        CHECK(cmp_l(s, NULL, 1, NULL) == INT_MAX);
        CHECK(icmp_l(NULL, s, 1, NULL) == INT_MAX);
        CHECK(length(NULL, 1) == SIZE_MAX && length_l(NULL, 1, NULL) == SIZE_MAX);
        U8 raw[4] = {'!', 'a', 0, '?'};
        CHECK(cat(raw + 1, 2, s, 1) == ERANGE && *err() == ERANGE && raw[1] == 0);
        CHECK(cat_l(raw + 1, 2, NULL, 1, NULL) == EINVAL && *err() == EINVAL);
        raw[1] = 'a';
        CHECK(set(raw + 1, 1, 'x') == EINVAL && raw[1] == 0);
        CHECK(set_l(NULL, 1, 'x', NULL) == EINVAL);
        CHECK(setn(NULL, 1, 'x', 1) == EINVAL && setn_l(NULL, 1, 'x', 1, NULL) == EINVAL);
        CHECK(setb(NULL, 1, 'x', 1) == EINVAL && setb_l(NULL, 1, 'x', 1, NULL) == EINVAL);
        CHECK(raw[0] == '!' && raw[3] == '?');
        calls += 13;
    }
    CHECK(!unexpected);
    CHECK(process_visits - process == (version == 140 ? 0 : calls));
    CHECK(thread_visits - threads == (version == 140 ? calls : 1));
    if (install)
        CHECK(install(saved) == on_process);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"ucrtbase.dll");
    CHECK(dll);
    Install global = (void *)GetProcAddress(dll, "_set_invalid_parameter_handler");
    Install local = (void *)GetProcAddress(dll, "_set_thread_local_invalid_parameter_handler");
    ucrt_length = (void *)GetProcAddress(dll, "_mbstrnlen");
    CHECK(global && local && ucrt_length);
    Handler old_global = global(on_process), old_local = local(on_thread);
    CHECK(!exercise(L"crtdll.dll", -1));
    CHECK(!exercise(L"msvcrt.dll", 0));
    CHECK(!exercise(L"msvcr80.dll", 80));
    CHECK(!exercise(L"msvcr90.dll", 90));
    CHECK(!exercise(L"msvcr100.dll", 100));
    CHECK(!exercise(L"msvcr110.dll", 110));
    CHECK(!exercise(L"msvcr120.dll", 120));
    CHECK(!exercise(L"ucrtbase.dll", 140));
    CHECK(local(old_local) == on_thread && global(old_global) == on_process);
    CHECK(FreeLibrary(dll));
    puts("PASS legacy_mbcs_pmt");
    return 0;
}
