// Cross-generation secure CRT validation. No directory-changing calls use
// an actual path. A process callback deliberately re-enters a UCRT path.
#undef _WIN32_WINNT
#include "check.h"
typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Invalid(__cdecl *SetInvalid)(Invalid);
typedef int(__cdecl *Move)(void *, size_t, const void *, size_t);
typedef int(__cdecl *Set)(wchar_t *, size_t, wchar_t, size_t);

static volatile unsigned process_errors, thread_errors, bad, nested;
static Move modern;
static int *(__cdecl *error_slot)(void);
static unsigned long *(__cdecl *dos_slot)(void);
static void __cdecl per_thread(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d,
                               uintptr_t e) {
    if (a || b || c || d || e)
        ++bad;
    ++thread_errors;
}
static void __cdecl per_process(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d,
                                uintptr_t e) {
    if (a || b || c || d || e)
        ++bad;
    ++process_errors;
    if (nested) {
        nested = 0;
        if (modern(NULL, 0, NULL, 1) != 22)
            ++bad;
    }
}
// The Microsoft ABI leaves the high bits of an unsigned short unspecified.
// A tail jump retains the original caller's home slots.
extern int poison(Set, wchar_t *);
__asm__(".text\n.globl poison\npoison:\n"
        "movq %rcx,%rax\nmovq %rdx,%rcx\nmovq $4,%rdx\n"
        "movabsq $0xdeadbeeffedc2603,%r8\nmovq $2,%r9\njmpq *%rax\n");

#define PTR(sym) ((void *)GetProcAddress(lib, sym))
#define ERR(expr, want)                                 \
    do {                                                \
        unsigned p = process_errors, t = thread_errors; \
        *error_slot() = 0;                              \
        CHECK((expr));                                  \
        CHECK(*error_slot() == (want));                 \
        CHECK(process_errors == p + (version != 140));  \
        CHECK(thread_errors == t + (version == 140));   \
        CHECK(!bad);                                    \
    } while (0)
static int check(HMODULE lib, int version) {
    Move copy = PTR("memcpy_s"), move = PTR("memmove_s");
    int(__cdecl * scopy)(char *, size_t, const char *) = PTR("strcpy_s");
    int(__cdecl * scat)(char *, size_t, const char *, size_t) = PTR("strncat_s");
    int(__cdecl * wcopy)(wchar_t *, size_t, const wchar_t *, size_t) = PTR("wcsncpy_s");
    int(__cdecl * wcat)(wchar_t *, size_t, const wchar_t *) = PTR("wcscat_s");
    int(__cdecl * lower)(char *, size_t) = PTR("_strlwr_s");
    int(__cdecl * icmp)(const void *, const void *, size_t) = PTR("_memicmp");
    int(__cdecl * wcmp)(const wchar_t *, const wchar_t *, size_t) = PTR("_wcsnicmp");
    wchar_t *(__cdecl * tokens)(wchar_t *, const wchar_t *, wchar_t **) = PTR("wcstok_s");
    int(__cdecl * directory)(const char *) = PTR("_chdir");
    int(__cdecl * wdirectory)(const wchar_t *) = PTR("_wchdir");
    Set set = PTR("_wcsnset_s");
    CHECK(copy && move && scopy && scat && wcopy && wcat && lower && icmp && wcmp && tokens && directory &&
          wdirectory && set);
    char dest[8] = "ABC";
    unsigned p = process_errors, t = thread_errors;
    CHECK(!copy(NULL, 0, NULL, 0) && !move(NULL, 0, NULL, 0));
    CHECK(!icmp(NULL, NULL, 0) && !wcmp(NULL, NULL, 0));
    CHECK(!lower(dest, 4) && !strcmp(dest, "abc"));
    CHECK(!scat(dest, 5, "Z", 1) && !strcmp(dest, "abcZ"));
    CHECK(scat(dest, 6, "xxx", SIZE_MAX) == 80 && !strcmp(dest, "abcZx"));
    unsigned char wide[10], ctx[10], src[10];
    memset(src, 0xa5, sizeof(src));
    memcpy(src + 1, L"a,b", 8);
    memset(wide, 0xcc, sizeof(wide));
    memset(ctx, 0xcd, sizeof(ctx));
    wchar_t *out = (void *)(wide + 1), *in = (void *)(src + 1);
    wchar_t **state = (void *)(ctx + 1);
    CHECK(!wcopy(out, 4, in, 3) && !memcmp(out, L"a,b", 8));
    CHECK(!poison(set, out) && !memcmp(out, L"☃☃b", 8));
    CHECK(!wcopy(out, 4, in, SIZE_MAX) && !memcmp(out, L"a,b", 8));
    CHECK(tokens(out, L",", state) == out && !memcmp(out, L"a", 4));
    CHECK(tokens(NULL, L",", state) == out + 2);
    CHECK(!tokens(NULL, L",", state));
    CHECK(ctx[0] == 0xcd && ctx[9] == 0xcd && wide[0] == 0xcc && wide[9] == 0xcc);
    CHECK(!wcat(out, 4, L"bc") && !memcmp(out, L"abc", 8));
    CHECK(p == process_errors && t == thread_errors);
    memset(dest, 'X', sizeof(dest));
    ERR(scopy(dest, 3, "abc") == 34, 34);
    CHECK(!memcmp(dest, "\0bcXXXXX", 8));
    CHECK(!scopy(dest, 8, "ab"));
    ERR(scat(dest, 5, "xyz", 3) == 34, 34);
    CHECK(!memcmp(dest, "\0bxyz", 5));
    if (version == 140) {
        CHECK(!scat(NULL, 0, NULL, 0));
    } else {
        ERR(scat(NULL, 0, NULL, 0) == 22, 22);
    }
    ERR(scopy(dest, 8, NULL) == 22, 22);
    CHECK(!dest[0]);
    ERR(scat(dest, 2, NULL, 1) == 22, 22);
    ERR(wcat(out, 4, L"x") == 34, 34);
    CHECK(!wide[1] && !wide[2]);
    ERR(wcopy(out, 4, NULL, 1) == 22, 22);
    ERR(tokens(NULL, L",", NULL) == NULL, 22);
    ERR(icmp(NULL, "x", 1) == INT_MAX, 22);
    ERR(wcmp(NULL, L"x", 1) == INT_MAX, 22);
    memset(dest, 0x7e, sizeof(dest));
    ERR(lower(dest, 3) == 22, 22);
    CHECK(!dest[0]);
    ERR(copy(dest + 1, 3, "abcd", 4) == 34, 34);
    CHECK(!memcmp(dest + 1, "\0\0\0\x7e", 4));
    memset(dest, 0xf1, sizeof(dest));
    ERR(move(dest + 1, 3, "abcd", 4) == 34, 34);
    for (size_t i = 0; i < sizeof(dest); ++i)
        CHECK((unsigned char)dest[i] == 0xf1);
    ERR(move(NULL, 0, NULL, 1) == 22, 22);
    if (version >= 100) {
        int(__cdecl * wc)(wchar_t *, size_t, const wchar_t *, size_t) = PTR("wmemcpy_s");
        int(__cdecl * wm)(wchar_t *, size_t, const wchar_t *, size_t) = PTR("wmemmove_s");
        CHECK(wc && wm);
        CHECK(!wc(out, 4, in, 4) && !memcmp(out, in, 8));
        CHECK(!wm(out + 1, 3, out, 3) && !memcmp(out + 1, in, 6));
        ERR(wc(out, 4, NULL, 1) == 22, 22);
        for (unsigned i = 1; i < 9; ++i)
            CHECK(!wide[i]);
        CHECK(wide[0] == 0xcc && wide[9] == 0xcc);
    }
    p = process_errors;
    t = thread_errors;
    *dos_slot() = 5;
    *error_slot() = 0;
    CHECK(directory(NULL) == -1 && !*dos_slot() && *error_slot() == 22);
    CHECK(wdirectory(NULL) == -1 && !*dos_slot() && *error_slot() == 22);
    CHECK(p + 2 * (version >= 80 && version < 140) == process_errors);
    CHECK(t + 2 * (version == 140) == thread_errors);
    if (version != 140) {
        p = process_errors;
        t = thread_errors;
        nested = 1;
        CHECK(scopy(NULL, 1, NULL) == 22);
        CHECK(!nested && !bad && process_errors == p + 1 && thread_errors == t + 1);
    }
    return 0;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"ucrtbase.dll");
    CHECK(lib);
    SetInvalid proc = PTR("_set_invalid_parameter_handler");
    SetInvalid thr = PTR("_set_thread_local_invalid_parameter_handler");
    modern = PTR("memmove_s");
    error_slot = PTR("_errno");
    dos_slot = PTR("__doserrno");
    CHECK(proc && thr && modern && error_slot && dos_slot);
    Invalid save = proc(per_process), local = thr(per_thread);
    CHECK(!check(LoadLibraryW(L"msvcrt.dll"), 0));
    CHECK(!check(LoadLibraryW(L"msvcr80.dll"), 80));
    CHECK(!check(LoadLibraryW(L"msvcr90.dll"), 90));
    CHECK(!check(LoadLibraryW(L"msvcr100.dll"), 100));
    CHECK(!check(LoadLibraryW(L"msvcr110.dll"), 110));
    CHECK(!check(LoadLibraryW(L"msvcr120.dll"), 120));
    CHECK(!check(lib, 140));
    lib = LoadLibraryW(L"crtdll.dll");
    CHECK(lib);
    int(__cdecl * compare)(const char *, const char *) = PTR("_stricmp");
    int(__cdecl * directory)(const char *) = PTR("_chdir");
    CHECK(compare && directory);
    unsigned p = process_errors, t = thread_errors;
    CHECK(compare(NULL, "x") == INT_MAX && directory(NULL) == -1);
    CHECK(process_errors == p + 1 && thread_errors == t && !bad);
    CHECK(thr(local) == per_thread && proc(save) == per_process);
    puts("legacy_secure ok");
    puts("PASS legacy_secure");
    return 0;
}
