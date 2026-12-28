// Win64 ABI exercise for the exported VC6/8/9 basic_string families.
// The odd storage addresses are intentional. Iterators are passed by
// value to force the compiler to implement the x64 indirect argument.
#undef _WIN32_WINNT
#include "check.h"

#define TRAITS(T) "U?$char_traits@" T "@std@@"
#define PARAM(T) T TRAITS(T) "V?$allocator@" T "@2@@"
#define S(T) "?$basic_string@" PARAM(T) "std@@"
#define ISS(T) "?$basic_istringstream@" PARAM(T) "std@@"
#define FREE_PREFIX(T) T TRAITS(T) "V?$allocator@" T "@1@@std@@"
#define INPUT(T) "YAAEAV?$basic_istream@" T TRAITS(T) "@0@AEAV10@"
#define READSTR(T) INPUT(T) "AEAV?$basic_string@" PARAM(T) "0@"
#define COMPLEX(T) INPUT(T) "AEAV?$complex@N@0@@Z"
#define ITER(T) "QEAA?AV?$_String_iterator@" PARAM(T) "2@"
#define CITER(T) "V?$_String_const_iterator@" PARAM(T) "2@"
#define RESOLVE(R, F, S, ...)                                   \
    R(WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, S); \
    CHECK(F)

typedef struct {
    void *owner;
    unsigned char *pos;
} Iterator;
typedef struct {
    unsigned width;
    const char *ctor, *dtor, *str, *size, *append, *find, *rfind, *sub, *concat, *npos;
    const char *begin6, *begin, *insert6, *insert8, *insert9, *difference;
    const char *stream_ctor, *stream_dtor, *word, *line, *delimited, *complex6, *complex;
    const char *fill6, *fill, *copy_s, *move_s, *allocate, *deallocate, *traits_copy;
} Spec;

#define SPEC(T, W, VC6)                                                                \
    {W,                                                                                \
     "??0" S(T) "QEAA@PEB" T "AEBV?$allocator@" T "@1@@Z",                             \
     "??1" S(T) "QEAA@XZ",                                                             \
     "?c_str@" S(T) "QEBAPEB" T "XZ",                                                  \
     "?size@" S(T) "QEBA_KXZ",                                                         \
     "?append@" S(T) "QEAAAEAV12@PEB" T "_K@Z",                                        \
     "?find@" S(T) "QEBA_KPEB" T "_K1@Z",                                              \
     "?rfind@" S(T) "QEBA_KPEB" T "_K1@Z",                                             \
     "?substr@" S(T) "QEBA?AV12@_K0@Z",                                                \
     "??$?H" FREE_PREFIX(T) "YA?AV?$basic_string@" PARAM(T) "0@AEBV10@0@Z",            \
     "?npos@" S(T) "2_KB",                                                             \
     (VC6 ? "?begin@" S(T) "QEAAPEA" T "XZ" : NULL),                                   \
     "?begin@" S(T) ITER(T) "XZ",                                                      \
     (VC6 ? "?insert@" S(T) "QEAAPEA" T "PEA" T T "@Z" : NULL),                        \
     "?insert@" S(T) ITER(T) "V32@" T "@Z",                                            \
     "?insert@" S(T) ITER(T) CITER(T) T "@Z",                                          \
     "?_Pdif@" S(T) "KA_K" CITER(T) "0@Z",                                             \
     "??0" ISS(T) "QEAA@AEBV?$basic_string@" PARAM(T) "1@H@Z",                         \
     "??_D" ISS(T) "QEAAXXZ",                                                          \
     "??$?5" FREE_PREFIX(T) READSTR(T) "@Z",                                           \
     "??$getline@" PARAM(T) "std@@" READSTR(T) "@Z",                                   \
     "??$getline@" PARAM(T) "std@@" READSTR(T) T "@Z",                                 \
     (VC6 ? "??$?5" T TRAITS(T) "N@std@@" COMPLEX(T) : NULL),                          \
     "??$?5N" T TRAITS(T) "@std@@" COMPLEX(T),                                         \
     (VC6 ? "?assign@?$char_traits@" T "@std@@SAPEA" T "PEA" T "_KAEB" T "@Z" : NULL), \
     "?assign@?$char_traits@" T "@std@@SAPEA" T "PEA" T "_K" T "@Z",                   \
     "?_Copy_s@?$char_traits@" T "@std@@SAPEA" T "PEA" T "_KPEB" T "1@Z",              \
     "?_Move_s@?$char_traits@" T "@std@@SAPEA" T "PEA" T "_KPEB" T "1@Z",              \
     "?allocate@?$allocator@" T "@std@@QEAAPEA" T "_KPEBX@Z",                          \
     "?deallocate@?$allocator@" T "@std@@QEAAXPEA" T "_K@Z",                           \
     "??4?$char_traits@" T "@std@@QEAAAEAU01@AEBU01@@Z"}
static const Spec classes[] = {SPEC("D", 1, 1), SPEC("G", 2, 1), SPEC("_W", 2, 0)};

static void widen(unsigned char *p, unsigned w, const char *src) {
    do {
        p[0] = (unsigned char)*src;
        if (w == 2)
            p[1] = 0;
        p += w;
    } while (*src++);
}
static int matches(const unsigned char *p, unsigned w, const char *src) {
    do {
        if (!p || p[0] != (unsigned char)*src || (w == 2 && p[1]))
            return 0;
        p += w;
    } while (*src++);
    return 1;
}
static unsigned calls;
static void WINAPI on_invalid(const wchar_t *a, const wchar_t *b, const wchar_t *c, unsigned line,
                              uintptr_t arg) {
    (void)a;
    (void)b;
    (void)c;
    (void)line;
    (void)arg;
    ++calls;
}

static int strings(HMODULE dll, int v, const Spec *spec) {
    const unsigned w = spec->width;
    RESOLVE(void *, ctor, spec->ctor, void *, const void *, const void *);
    RESOLVE(void, dtor, spec->dtor, void *);
    RESOLVE(const unsigned char *, str, spec->str, const void *);
    RESOLVE(size_t, size, spec->size, const void *);
    RESOLVE(void *, append, spec->append, void *, const void *, size_t);
    RESOLVE(size_t, find, spec->find, const void *, const void *, size_t, size_t);
    RESOLVE(size_t, rfind, spec->rfind, const void *, const void *, size_t, size_t);
    RESOLVE(void *, sub, spec->sub, const void *, void *, size_t, size_t);
    RESOLVE(void *, concat, spec->concat, void *, const void *, const void *);
    const size_t *npos = (void *)GetProcAddress(dll, spec->npos);
    CHECK(npos && *npos == (size_t)-1);
    unsigned char x[42], y[42], z[42], src[112], alloc = 0;
    memset(x, 0xab, sizeof(x));
    memset(y, 0xab, sizeof(y));
    memset(z, 0xab, sizeof(z));
    void *a = x + 1, *b = y + 1, *c = z + 1;
    widen(src + 1, w, "abcdefghijklmno");
    CHECK(ctor(a, src + 1, &alloc) == a);
    const unsigned char *p = str(a);
    CHECK(size(a) == 15 && matches(p, w, "abcdefghijklmno"));
    CHECK(append(a, p + w, 10) == a);
    CHECK(str(a) != p && matches(str(a), w, "abcdefghijklmnobcdefghijk"));
    CHECK(find(a, str(a) + w, 2, 3) == 15);
    CHECK(rfind(a, str(a) + w, *npos, 3) == 15);
    CHECK(find(a, str(a), 0, *npos) == *npos);
    CHECK(sub(a, b, 1, 4) == b && matches(str(b), w, "bcde"));
    CHECK(concat(c, b, a) == c);
    dtor(a);
    CHECK(matches(str(c), w, "bcdeabcdefghijklmnobcdefghijk"));
    dtor(c);
    if (v == 60) {
        RESOLVE(unsigned char *, begin, spec->begin6, void *);
        unsigned char *at = begin(b) + w;
        if (w == 1) {
            RESOLVE(void *, insert, spec->insert6, void *, void *, unsigned char);
            void *result = insert(b, at, '!');
            CHECK(result == str(b) + w);
        } else {
            RESOLVE(void *, insert, spec->insert6, void *, void *, unsigned short);
            void *result = insert(b, at, '!');
            CHECK(result == str(b) + w);
        }
    } else {
        RESOLVE(Iterator *, begin, spec->begin, void *, Iterator *);
        RESOLVE(size_t, diff, spec->difference, Iterator, Iterator);
        Iterator at, result;
        CHECK(begin(b, &at) == &at && at.owner == b && at.pos == str(b));
        at.pos += w;
        const char *method = v == 80 ? spec->insert8 : spec->insert9;
        if (w == 1) {
            RESOLVE(Iterator *, insert, method, void *, Iterator *, Iterator, unsigned char);
            CHECK(insert(b, &result, at, '!') == &result);
        } else {
            RESOLVE(Iterator *, insert, method, void *, Iterator *, Iterator, unsigned short);
            CHECK(insert(b, &result, at, '!') == &result);
        }
        CHECK(result.owner == b && result.pos == str(b) + w);
        CHECK(begin(b, &at) == &at && diff(result, at) == 1 && diff(at, result) == *npos);
    }
    CHECK(matches(str(b), w, "b!cde"));
    dtor(b);

    RESOLVE(void *, stream_ctor, spec->stream_ctor, void *, const void *, int, int);
    RESOLVE(void, stream_dtor, spec->stream_dtor, void *);
    RESOLVE(void *, word, spec->word, void *, void *);
    RESOLVE(void *, line, spec->line, void *, void *);
    RESOLVE(void *, pair, v == 60 ? spec->complex6 : spec->complex, void *, void *);
    unsigned char stream[290], pairbuf[18];
    memset(pairbuf, 0xcd, sizeof(pairbuf));
    void *in = stream + 1;
    widen(src + 1, w, " \tword part:tail\n (2.5,-3.5) 4!");
    CHECK(ctor(a, src + 1, &alloc) == a);
    CHECK(stream_ctor(in, a, 1, 1) == in);
    CHECK(word(in, a) == in && matches(str(a), w, "word"));
    if (w == 1) {
        RESOLVE(void *, delimited, spec->delimited, void *, void *, unsigned char);
        CHECK(delimited(in, a, ':') == in);
    } else {
        RESOLVE(void *, delimited, spec->delimited, void *, void *, unsigned short);
        CHECK(delimited(in, a, ':') == in);
    }
    CHECK(matches(str(a), w, " part"));
    CHECK(line(in, a) == in && matches(str(a), w, "tail"));
    double values[2];
    CHECK(pair(in, pairbuf + 1) == in);
    memcpy(values, pairbuf + 1, sizeof(values));
    CHECK(values[0] == 2.5 && values[1] == -3.5);
    CHECK(pair(in, pairbuf + 1) == in);
    memcpy(values, pairbuf + 1, sizeof(values));
    CHECK(values[0] == 4 && values[1] == 0);
    CHECK(pairbuf[0] == 0xcd && pairbuf[17] == 0xcd);
    dtor(a);
    stream_dtor(in);
    unsigned end = v == 60 ? 33 : 41;
    CHECK(x[0] == 0xab && y[0] == 0xab && z[0] == 0xab);
    CHECK(x[end] == 0xab && y[end] == 0xab && z[end] == 0xab);
    return 0;
}

static int traits(HMODULE dll, int v, const Spec *spec) {
    const unsigned w = spec->width;
    unsigned char bytes[18], allocator = 0;
    memset(bytes, 0xcc, sizeof(bytes));
    unsigned char *p = bytes + 1;
    RESOLVE(void *, copy_empty, spec->traits_copy, void *, const void *);
    CHECK(copy_empty(p, p + 1) == p && p[0] == 0xcc);
    if (v == 60) {
        RESOLVE(void *, fill, spec->fill6, void *, size_t, const void *);
        p[0] = 0x34;
        p[1] = 0x12;
        CHECK(fill(p, 4, p) == p);
    } else {
        if (w == 1) {
            RESOLVE(void *, fill, spec->fill, void *, size_t, unsigned char);
            CHECK(fill(p, 4, 0x34) == p);
        } else {
            RESOLVE(void *, fill, spec->fill, void *, size_t, unsigned short);
            CHECK(fill(p, 4, 0x1234) == p);
        }
    }
    for (unsigned i = 0; i < 4; i++)
        CHECK(p[i * w] == 0x34 && (w == 1 || p[i * w + 1] == 0x12));
    CHECK(bytes[0] == 0xcc && bytes[1 + 4 * w] == 0xcc);
    if (v == 60)
        return 0;

    RESOLVE(void *, allocate, spec->allocate, void *, size_t, const void *);
    RESOLVE(void, deallocate, spec->deallocate, void *, void *, size_t);
    RESOLVE(void *, copy_s, spec->copy_s, void *, size_t, const void *, size_t);
    RESOLVE(void *, move_s, spec->move_s, void *, size_t, const void *, size_t);
    unsigned char *mem = allocate(&allocator, 6, NULL);
    CHECK(mem && HeapValidate(GetProcessHeap(), 0, mem));
    CHECK(copy_s(mem, 6, p, 4) == mem);
    mem[0] = 0x98;
    CHECK(move_s(mem + w, 5, mem, 4) == mem + w && mem[w] == 0x98 && mem[2 * w] == 0x34);
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    uintptr_t(WINAPI * handler)(uintptr_t) = (void *)GetProcAddress(crt, "_set_invalid_parameter_handler");
    CHECK(handler);
    uintptr_t prior = handler((uintptr_t)on_invalid);
    calls = 0;
    void *returned = copy_s(p, 1, mem, 2);
    CHECK(handler(prior) == (uintptr_t)on_invalid);
    CHECK(returned == p && calls == 1);
    CHECK(p[0] == 0 && (w == 1 || p[1] == 0) && p[w] == 0x34);
    CHECK(FreeLibrary(crt));
    deallocate(&allocator, mem, 6);
    CHECK(!HeapValidate(GetProcessHeap(), 0, mem));
    return 0;
}

int main(void) {
    const WCHAR *libs[] = {L"msvcp60.dll", L"msvcp80.dll", L"msvcp90.dll"};
    const int versions[] = {60, 80, 90};
    for (unsigned i = 0; i < 3; i++) {
        HMODULE dll = LoadLibraryW(libs[i]);
        CHECK(dll);
        for (unsigned k = 0; k < (i ? 3u : 2u); k++) {
            printf("basic_string %d class %u\n", versions[i], k);
            CHECK(!strings(dll, versions[i], classes + k));
            CHECK(!traits(dll, versions[i], classes + k));
        }
        CHECK(FreeLibrary(dll));
    }
    puts("legacy strings ok");
    puts("PASS msvcp_legacy_strings");
    return 0;
}
