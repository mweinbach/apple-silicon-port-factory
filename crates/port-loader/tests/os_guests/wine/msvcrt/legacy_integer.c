// Integer parser boundaries, DLL-specific callbacks, and partially filled
// buffers. All parser and formatter calls are through Win64 GetProcAddress.
#undef _WIN32_WINNT
#include "check.h"
typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Invalid(__cdecl *SetInvalid)(Invalid);
typedef long(__cdecl *Read)(const char *, char **, int);
typedef int(__cdecl *Format)(int, char *, size_t, int);
static volatile unsigned process, thread, bad, nested;
static Read modern;
static int *(__cdecl *error_slot)(void);
static void __cdecl local(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    if (a || b || c || d || e)
        ++bad;
    ++thread;
}
static void __cdecl global(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned d, uintptr_t e) {
    if (a || b || c || d || e)
        ++bad;
    ++process;
    if (nested) {
        nested = 0;
        if (modern(NULL, NULL, 10) || *error_slot() != 22)
            ++bad;
    }
}
extern int dirty_format(Format, char *);
__asm__(".text\n.globl dirty_format\ndirty_format:\n"
        "movq %rcx,%rax\nmovabsq $0xdeadbeefffffffff,%rcx\nmovq $9,%r8\n"
        "movabsq $0xdeadbeef00000010,%r9\njmpq *%rax\n");
#define GET(n) ((void *)GetProcAddress(lib, n))
#define FAIL(expr, code, callback)                           \
    do {                                                     \
        unsigned p = process, t = thread;                    \
        *error_slot() = 0;                                   \
        CHECK((expr));                                       \
        CHECK(*error_slot() == (code));                      \
        CHECK(process == p + ((callback) && version < 140)); \
        CHECK(thread == t + ((callback) && version == 140)); \
        CHECK(!bad);                                         \
    } while (0)
static int run(HMODULE lib, unsigned version) {
    CHECK(lib);
    Read parse = GET("strtol");
    unsigned long(__cdecl * uns)(const wchar_t *, wchar_t **, int) = GET("wcstoul");
    int(__cdecl * plain)(const char *) = GET("atoi");
    long(__cdecl * other)(const char *) = GET("atol");
    CHECK(parse && uns && plain && other);
    unsigned p = process, t = thread;
    *error_slot() = 7;
    CHECK(plain("4294967296") == ((version >= 80) ? INT32_MAX : 0));
    CHECK(other("-4294967297") == ((version >= 80) ? INT32_MIN : -1));
    CHECK(*error_slot() == ((version >= 80) ? 34 : 7));
    const char *prefix = "-0x";
    unsigned char slots[10];
    memset(slots, 0xfa, sizeof(slots));
    char **end = (void *)(slots + 1), *next = NULL;
    CHECK(!parse(prefix, end, 0));
    memcpy(&next, end, 8);
    CHECK(next == prefix + (version == 140 ? 2 : 0));
    CHECK(parse("2147483647!", end, 10) == INT32_MAX);
    memcpy(&next, end, 8);
    CHECK(*next == '!');
    unsigned char data[56];
    memset(data, 0xb3, sizeof(data));
    wchar_t *digits = (void *)(data + 1);
    wchar_t **wend = (void *)(slots + 1), *wnext = NULL;
    memcpy(digits, L"-4294967296!", 26);
    *error_slot() = 0;
    CHECK(uns(digits, wend, 10) == (version == 140 ? UINT32_MAX : 1u));
    memcpy(&wnext, wend, 8);
    CHECK(wnext == digits + 11 && *error_slot() == 34);
    CHECK(slots[0] == 0xfa && slots[9] == 0xfa);
    CHECK(p == process && t == thread);
    memset(slots + 1, 0, 8);
    FAIL(!parse(prefix, end, 1), 22, 1);
    memcpy(&next, end, 8);
    CHECK(next == (version == 140 ? prefix : NULL));
    FAIL(!parse(NULL, NULL, 10), 22, 1);
    FAIL(!uns(NULL, NULL, 10), 22, 1);
    FAIL(!plain(NULL), version >= 80 ? 22 : 0, version >= 80);
    if (version == 20)
        return 0;
    Format format = GET("_itoa_s");
    int(__cdecl * wide)(int64_t, wchar_t *, size_t, int) = GET("_i64tow_s");
    int(__cdecl * uformat)(unsigned long, char *, size_t, int) = GET("_ultoa_s");
    int(__cdecl * big)(uint64_t, char *, size_t, int) = GET("_ui64toa_s");
    int64_t(__cdecl * parse64)(const wchar_t *, wchar_t **, int) = GET("_wcstoi64");
    CHECK(format && wide && uformat && big && parse64);
    char buf[13];
    memset(buf, 'X', sizeof(buf));
    CHECK(!dirty_format(format, buf) && !strcmp(buf, "ffffffff") && buf[9] == 'X');
    CHECK(!wide(INT64_MIN, digits, 21, 10));
    CHECK(!memcmp(digits, L"-9223372036854775808", 42) && data[0] == 0xb3 && data[43] == 0xb3);
    CHECK(parse64(digits, wend, 10) == INT64_MIN);
    memcpy(&wnext, wend, 8);
    CHECK(wnext == digits + 20);
    memset(buf, 'X', sizeof(buf));
    FAIL(format(12345678, buf, 4, 10) == 34, 34, 1);
    CHECK(!memcmp(buf, "\000765X", 5));
    FAIL(format(-12345678, buf, 9, 10) == 34, 34, 1);
    CHECK(!memcmp(buf, "\00087654321X", 10));
    memset(buf, 'X', sizeof(buf));
    FAIL(big(44, buf, 2, 10) == (version == 140 ? 34 : 22), version == 140 ? 34 : 22, 1);
    CHECK(buf[0] == (version == 140 ? 0 : 'X') && buf[2] == 'X');
    FAIL(uformat(1, NULL, 0, 10) == 22, 22, version == 140);
    FAIL(format(1, buf, 1, 1) == (version == 140 ? 34 : 22), version == 140 ? 34 : 22, 1);
    if (version < 140) {
        p = process;
        t = thread;
        nested = 1;
        CHECK(!parse(prefix, NULL, 37));
        CHECK(!bad && !nested && process == p + 1 && thread == t + 1);
    }
    return 0;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"ucrtbase.dll");
    CHECK(lib);
    modern = GET("strtol");
    error_slot = GET("_errno");
    SetInvalid set = GET("_set_invalid_parameter_handler"),
               tls = GET("_set_thread_local_invalid_parameter_handler");
    CHECK(modern && error_slot && set && tls);
    Invalid before = set(global), prev = tls(local);
    CHECK(!run(LoadLibraryW(L"crtdll.dll"), 20));
    CHECK(!run(LoadLibraryW(L"msvcrt.dll"), 0));
    CHECK(!run(LoadLibraryW(L"msvcr80.dll"), 80));
    CHECK(!run(LoadLibraryW(L"msvcr90.dll"), 90));
    CHECK(!run(LoadLibraryW(L"msvcr100.dll"), 100));
    CHECK(!run(LoadLibraryW(L"msvcr110.dll"), 110));
    CHECK(!run(LoadLibraryW(L"msvcr120.dll"), 120));
    CHECK(!run(lib, 140));
    CHECK(tls(prev) == local && set(before) == global);
    puts("legacy_integer ok");
    puts("PASS legacy_integer");
    return 0;
}
