// Win64 compatibility aliases of Wine i386 CRTs. Every tested name is in
// all four specs. The odd buffers verify LLP64 writes through the real ABI.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#define GET(type, symbol) ((type)(void *)GetProcAddress(crt, symbol))
enum { marker = 0xa5 };
static int64_t read64(const void *p) {
    int64_t x;
    memcpy(&x, p, sizeof(x));
    return x;
}
static uint32_t read32(const void *p) {
    uint32_t x;
    memcpy(&x, p, sizeof(x));
    return x;
}
static uint16_t read16(const void *p) {
    uint16_t x;
    memcpy(&x, p, sizeof(x));
    return x;
}

static int date_checks(HMODULE crt) {
    typedef int64_t(__cdecl * Time)(void *);
    typedef void(__cdecl * Ftime)(void *);
    typedef double(__cdecl * Difftime)(int64_t, int64_t);
    typedef const int *(__cdecl * Gmtime)(const void *);
    Time now = GET(Time, "time");
    Ftime stamp = GET(Ftime, "_ftime");
    Difftime difference = GET(Difftime, "difftime");
    Gmtime utc = GET(Gmtime, "gmtime");
    CHECK(now && stamp && difference && utc);
    uint8_t bytes[18];
    memset(bytes, marker, sizeof(bytes));
    int64_t value = now(bytes + 1);
    CHECK(value > 0 && read64(bytes + 1) == value);
    CHECK(bytes[0] == marker && bytes[9] == marker);
    memset(bytes, marker, sizeof(bytes));
    stamp(bytes + 1);
    CHECK(read64(bytes + 1) > 0 && read64(bytes + 1) < INT64_C(8589934592));
    CHECK(read16(bytes + 9) < 1000 && read16(bytes + 13) <= 1);
    CHECK(bytes[0] == marker && bytes[17] == marker);
    value = INT64_C(4294967296);
    CHECK(difference(value, 1) == 4294967295.0);
    CHECK(difference(0, value) == -4294967296.0);
    memcpy(bytes + 1, &value, sizeof(value));
    const int *tm = utc(bytes + 1);
    CHECK(tm && tm[5] == 206 && tm[4] == 1 && tm[3] == 7);
    CHECK(tm[2] == 6 && tm[1] == 28 && tm[0] == 16);
    return 0;
}

static volatile unsigned comparisons;
static volatile unsigned initialized;
static int __cdecl compare(const void *a, const void *b) {
    uint32_t x = read32(a), y = read32(b);
    ++comparisons;
    return (x > y) - (x < y);
}
static void __cdecl first_init(void) {
    initialized = initialized * 10 + 1;
}
static void __cdecl second_init(void) {
    initialized = initialized * 10 + 2;
}
static int __cdecl exit_callback(void) {
    return 0;
}
static int callback_checks(HMODULE crt) {
    typedef int(__cdecl * Compare)(const void *, const void *);
    typedef void(__cdecl * Sort)(void *, size_t, size_t, Compare);
    typedef void *(__cdecl * Search)(const void *, const void *, size_t, size_t, Compare);
    typedef void *(__cdecl * Linear)(const void *, void *, void *, unsigned, Compare);
    typedef void(__cdecl * Init)(void);
    typedef void(__cdecl * InitTerm)(const void *, const void *);
    typedef int(__cdecl * Onexit)(void);
    typedef Onexit(__cdecl * DllOnExit)(Onexit, void *, void *);
    typedef void *(__cdecl * Allocate)(size_t);
    typedef void(__cdecl * Free)(void *);
    Sort sort = GET(Sort, "qsort");
    Search search = GET(Search, "bsearch");
    Linear find = GET(Linear, "_lfind");
    Linear append = GET(Linear, "_lsearch");
    InitTerm run = GET(InitTerm, "_initterm");
    DllOnExit push = GET(DllOnExit, "__dllonexit");
    Allocate alloc = GET(Allocate, "malloc");
    Free release = GET(Free, "free");
    CHECK(sort && search && find && append && run && push && alloc && release);
    uint32_t values[6] = {13, 19, 5, 7, 0, 0xabcdef01};
    comparisons = 0;
    sort(values, 4, 4, compare);
    CHECK(comparisons > 0 && values[0] == 5 && values[1] == 7 && values[2] == 13 && values[3] == 19);
    uint32_t key = 13;
    CHECK(search(&key, values, 4, 4, compare) == &values[2]);
    uint8_t count[10] = {marker, 4, 0, 0, 0, marker, marker, marker, marker, marker};
    CHECK(find(&key, values, count + 1, 4, compare) == &values[2]);
    key = 23;
    CHECK(!find(&key, values, count + 1, 4, compare));
    CHECK(append(&key, values, count + 1, 4, compare) == &values[4]);
    CHECK(read32(count + 1) == 5 && values[4] == 23 && values[5] == 0xabcdef01);
    CHECK(count[0] == marker && read32(count + 5) == 0xa5a5a5a5);
    Init list[3] = {first_init, NULL, second_init};
    uint8_t odd[sizeof(list) + 2];
    memcpy(odd + 1, list, sizeof(list));
    initialized = 0;
    run(odd + 1, odd + 1 + sizeof(list));
    CHECK(initialized == 12);
    // DLL-local pointer table. This does not add a process exit callback.
    Onexit *table = alloc(sizeof(*table));
    CHECK(table);
    uint8_t begin[10], end[10];
    memset(begin, marker, sizeof(begin));
    memset(end, marker, sizeof(end));
    memcpy(begin + 1, &table, sizeof(table));
    memcpy(end + 1, &table, sizeof(table));
    Onexit result = push(exit_callback, begin + 1, end + 1);
    Onexit *last;
    memcpy(&table, begin + 1, sizeof(table));
    memcpy(&last, end + 1, sizeof(last));
    int correct = result == exit_callback && last == table + 1 && table[0] == exit_callback;
    release(table);
    CHECK(correct && begin[0] == marker && begin[9] == marker && end[0] == marker && end[9] == marker);
    return 0;
}

static int stat_fields(const uint8_t *guarded, int large) {
    const uint8_t *p = guarded + 1;
    CHECK(guarded[0] == marker && p[large ? 56 : 48] == marker);
    CHECK((read16(p + 6) & 0xf000) == 0x8000);
    CHECK(large ? read64(p + 24) == 7 : read32(p + 20) == 7);
    int64_t modified = read64(p + (large ? 40 : 32));
    CHECK(modified > 0 && modified < INT64_C(8589934592));
    return 0;
}
static int inspect_file(HMODULE crt, const char *name) {
    typedef void *(__cdecl * Open)(const char *, const char *);
    typedef size_t(__cdecl * Write)(const void *, size_t, size_t, void *);
    typedef int(__cdecl * Stream)(void *);
    typedef int(__cdecl * Fstat)(int, void *);
    typedef int(__cdecl * Stat)(const void *, void *);
    typedef intptr_t(__cdecl * Find)(const void *, void *);
    typedef int(__cdecl * Next)(intptr_t, void *);
    typedef int(__cdecl * FindCloseFn)(intptr_t);
    Open open_file = GET(Open, "fopen");
    Write write_file = GET(Write, "fwrite");
    Stream flush = GET(Stream, "fflush"), descriptor = GET(Stream, "_fileno"),
           close_file = GET(Stream, "fclose");
    Fstat small = GET(Fstat, "_fstat"), large = GET(Fstat, "_fstati64");
    FindCloseFn done = GET(FindCloseFn, "_findclose");
    CHECK(open_file && write_file && flush && descriptor && close_file && small && large && done);
    uint8_t a[50], b[58];
    memset(a, marker, sizeof(a));
    memset(b, marker, sizeof(b));
    void *fp = open_file(name, "w+b");
    CHECK(fp);
    int fd = descriptor(fp);
    int ok = fd >= 0 && write_file("Win64!!", 1, 7, fp) == 7 && flush(fp) == 0 && small(fd, a + 1) == 0 &&
             large(fd, b + 1) == 0;
    int closed = close_file(fp);
    CHECK(ok && closed == 0);
    CHECK(!stat_fields(a, 0) && !stat_fields(b, 1));
    wchar_t wide_name[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_ACP, 0, name, -1, wide_name, MAX_PATH));
    const char *base = strrchr(name, '\\');
    const wchar_t *wide_base = wcsrchr(wide_name, L'\\');
    CHECK(base && wide_base);
    ++base;
    ++wide_base;
    const char *stats[] = {"_stat", "_stati64", "_wstat", "_wstati64"};
    const char *finds[] = {"_findfirst", "_findfirsti64", "_wfindfirst", "_wfindfirsti64"};
    const char *nexts[] = {"_findnext", "_findnexti64", "_wfindnext", "_wfindnexti64"};
    for (unsigned i = 0; i < 4; ++i) {
        int is_wide = i >= 2, is_large = i & 1;
        const void *pattern = is_wide ? (const void *)wide_name : (const void *)name;
        Stat stat_file = GET(Stat, stats[i]);
        Find find = GET(Find, finds[i]);
        Next next = GET(Next, nexts[i]);
        CHECK(stat_file && find && next);
        uint8_t buf[562];
        memset(buf, marker, sizeof(buf));
        CHECK(!stat_file(pattern, buf + 1) && !stat_fields(buf, is_large));
        memset(buf, marker, sizeof(buf));
        intptr_t handle = find(pattern, buf + 1);
        CHECK(handle != -1);
        uint8_t scratch[562];
        int exhausted = next(handle, scratch + 1);
        int finished = done(handle);
        CHECK(exhausted == -1 && !finished);
        size_t length = is_wide ? 560 : is_large ? 304 : 296;
        CHECK(buf[0] == marker && buf[1 + length] == marker);
        const uint8_t *p = buf + 1;
        CHECK(is_large ? read64(p + 32) == 7 : read32(p + 32) == 7);
        CHECK(read64(p + 24) > 0 && read64(p + 24) < INT64_C(8589934592));
        const uint8_t *found = p + (is_large ? 40 : 36);
        if (is_wide)
            CHECK(!memcmp(found, wide_base, (wcslen(wide_base) + 1) * 2));
        else
            CHECK(!memcmp(found, base, strlen(base) + 1));
    }
    return 0;
}
static int file_checks(HMODULE crt) {
    char path[MAX_PATH], name[MAX_PATH];
    DWORD n = GetTempPathA(MAX_PATH, path);
    CHECK(n > 0 && n < MAX_PATH);
    CHECK(GetTempFileNameA(path, "abi", 0, name));
    int status = inspect_file(crt, name);
    CHECK(DeleteFileA(name));
    return status;
}

static int verify(const wchar_t *dll) {
    HMODULE crt = LoadLibraryW(dll);
    CHECK(crt);
    CHECK(!date_checks(crt));
    CHECK(!callback_checks(crt));
    CHECK(!file_checks(crt));
    CHECK(FreeLibrary(crt));
    return 0;
}
int main(void) {
    CHECK(!verify(L"msvcrt.dll"));
    CHECK(!verify(L"msvcr70.dll"));
    CHECK(!verify(L"msvcr71.dll"));
    CHECK(!verify(L"msvcrtd.dll"));
    CHECK(!verify(L"msvcrt40.dll"));
    puts("PASS legacy_pre80_abi");
    return 0;
}
