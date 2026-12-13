// Numeric facet helpers in the Win64 MSVC 8 through 10 ABI. VC8 output
// iterators carry one extra word. Input iterators have identical layouts.
#undef _WIN32_WINNT
#include "check.h"
#include <stdlib.h>
#define BIND(R, F, N, ...)                                      \
    R(WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F)
#define STREAM(F, T, S) "?" F "@?$basic_streambuf@" T "U?$char_traits@" T "@std@@@std@@" S
#define OUTPUT(F, T, S)                                                   \
    "?" F "@?$num_put@" T "V?$ostreambuf_iterator@" T "U?$char_traits@" T \
    "@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@" T "U?$char_traits@" T "@std@@@2@V32@" S
#define INPUT(F, T, S)                                                    \
    "?" F "@?$num_get@" T "V?$istreambuf_iterator@" T "U?$char_traits@" T \
    "@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@" T "U?$char_traits@" T "@std@@@2@1" S
#define LOAD(T, U)                                                                                          \
    do {                                                                                                    \
        BIND(void, init, STREAM("_Init", T, "IEAAXXZ"), void *);                                            \
        BIND(void, setp, STREAM("setp", T, "IEAAXPEA" T "0@Z"), void *, U *, U *);                          \
        BIND(void, setg, STREAM("setg", T, "IEAAXPEA" T "00@Z"), void *, U *, U *, U *);                    \
        BIND(int64_t, avail, STREAM("_Pnavail", T, "IEBA_JXZ"), const void *);                              \
        BIND(int64_t, left, STREAM("_Gnavail", T, "IEBA_JXZ"), const void *);                               \
        BIND(void *, group, OUTPUT("_Putgrouped", T, "PEBD_K" T "@Z"), const void *, void *, const void *,  \
             const char *, size_t, U);                                                                      \
        BIND(void *, rep, OUTPUT("_Rep", T, T "_K@Z"), const void *, void *, const void *, U, size_t);      \
        BIND(void *, putc1, OUTPUT("_Putc", T, "PEBD_K@Z"), const void *, void *, const void *,             \
             const char *, size_t);                                                                         \
        BIND(void *, put, OUTPUT("_Put", T, "PEB" T "_K@Z"), const void *, void *, const void *, const U *, \
             size_t);                                                                                       \
        BIND(int, field, INPUT("_Getifld", T, "HAEBVlocale@2@@Z"), const void *, char *, void *,            \
             const void *, int, const void *);                                                              \
        BYTE storage[114] = {0}, facet[26] = {0}, text[50], dest[26], source[26], input[18], end[18] = {0}; \
        BYTE *buf = storage + 1, *it = source + 1, *result = dest + 1;                                      \
        memset(dest, 0xac, sizeof dest);                                                                    \
        memset(source, 0, sizeof source);                                                                   \
        memset(text, 0x39, sizeof text);                                                                    \
        uint64_t marker = UINT64_C(0x1122334455667788);                                                     \
        if (prefix)                                                                                         \
            memcpy(it, &marker, 8);                                                                         \
        memcpy(it + prefix + 8, &buf, 8);                                                                   \
        init(buf);                                                                                          \
        U *data = (U *)(text + 1);                                                                          \
        setp(buf, data, data + 20);                                                                         \
        U delim = (U)(sizeof(U) == 1 ? 0xe9 : 0x202f);                                                      \
        CHECK(group(facet + 1, result, it,                                                                  \
                    "1\0\0"                                                                                 \
                    "23\0x",                                                                                \
                    7, delim) == result);                                                                   \
        CHECK(!result[prefix] && !memcmp(result + prefix + 8, &buf, 8) && !it[prefix]);                     \
        if (prefix)                                                                                         \
            CHECK(!memcmp(result, &marker, 8));                                                             \
        CHECK(avail(buf) == 13 && dest[0] == 0xac && dest[17 + prefix] == 0xac);                            \
        U expected[] = {'1', delim, delim, '2', '3', delim, 'x', '7', '8', 'A', 'B', '!', '!', 'z'};        \
        CHECK(group(facet + 1, result, it,                                                                  \
                    "\0"                                                                                    \
                    "7\0"                                                                                   \
                    "8\0",                                                                                  \
                    5, 0) == result);                                                                       \
        CHECK(putc1(facet + 1, result, it, "AB", 2) == result);                                             \
        CHECK(rep(facet + 1, result, it, '!', 2) == result);                                                \
        CHECK(put(facet + 1, result, it, expected + 13, 1) == result);                                      \
        CHECK(!memcmp(text + 1, expected, sizeof expected) && avail(buf) == 6);                             \
        CHECK(text[0] == 0x39 && text[1 + sizeof expected] == 0x39);                                        \
        setp(buf, data, data + 2);                                                                          \
        CHECK(group(facet + 1, result, it, "1\0x", 3, delim) == result && result[prefix] == 1 &&            \
              !avail(buf));                                                                                 \
        CHECK(!it[prefix] && dest[0] == 0xac && dest[17 + prefix] == 0xac);                                 \
        U units[] = {'-', '0', 'x', '0', 'a', 'B', '!'};                                                    \
        memcpy(text + 1, units, sizeof units);                                                              \
        setg(buf, data, data, data + 7);                                                                    \
        memset(input, 0, sizeof input);                                                                     \
        memcpy(input + 1, &buf, 8);                                                                         \
        char spelling[34];                                                                                  \
        memset(spelling, 0x49, sizeof spelling);                                                            \
        CHECK(field(facet + 1, spelling + 1, input + 1, end + 1, 0, classic()) == 16);                      \
        CHECK(!strcmp(spelling + 1, "-aB") && spelling[0] == 0x49 && spelling[33] == 0x49);                 \
        CHECK(input[9] == 1 && input[sizeof(U) == 1 ? 10 : 11] == '!' && left(buf) == 1);                   \
        CHECK(field(facet + 1, spelling + 1, input + 1, end + 1, 0x200, classic()) == 10);                  \
        CHECK(!spelling[1] && left(buf) == 1 && !storage[0] && !storage[113]);                              \
        BIND(void *, iput, OUTPUT("_Iput", T, "AEAVios_base@2@" T "PEAD_K@Z"), const void *, void *,        \
             const void *, void *, U, const char *, size_t);                                                \
        BYTE io[74] = {0};                                                                                  \
        io[0] = 0x41;                                                                                       \
        io[73] = 0x92;                                                                                      \
        const void *loc = classic();                                                                        \
        memcpy(io + 65, &loc, 8);                                                                           \
        U inserted[] = {'4', '2', '7'};                                                                     \
        setp(buf, data, data + 3);                                                                          \
        CHECK(iput(facet + 1, result, it, io + 1, (U)' ', "427", 3) == result);                             \
        CHECK(!result[prefix] && !avail(buf) && !memcmp(text + 1, inserted, sizeof inserted));              \
        if (!prefix) {                                                                                      \
            const char *float_name = dll_name[5] == '9' ? INPUT("_Getffldx", T, "AEAVios_base@2@PEAH@Z")    \
                                                        : INPUT("_Getffld", T, "AEAVios_base@2@PEAH@Z");    \
            BIND(int, getfloat, float_name, const void *, char *, void *, const void *, void *, int *);     \
            U floating[] = {'1', '.', '2', '5', '!'};                                                       \
            memcpy(text + 1, floating, sizeof floating);                                                    \
            setg(buf, data, data, data + 5);                                                                \
            memset(input, 0, sizeof input);                                                                 \
            memcpy(input + 1, &buf, 8);                                                                     \
            int scale = 99;                                                                                 \
            memset(spelling, 0x4d, sizeof spelling);                                                        \
            CHECK(!getfloat(facet + 1, spelling + 1, input + 1, end + 1, io + 1, &scale));                  \
            CHECK(spelling[0] == 0x4d && spelling[33] == 0x4d && scale == 99 && left(buf) == 1);            \
            char *trail = 0;                                                                                \
            CHECK(strtod(spelling + 1, &trail) == 1.25 && trail && !*trail);                                \
        }                                                                                                   \
        CHECK(io[0] == 0x41 && io[73] == 0x92 && !memcmp(io + 65, &loc, 8));                                \
    } while (0)

static int run(const char *dll_name, int prefix) {
    HMODULE dll = LoadLibraryA(dll_name);
    CHECK(dll);
    BIND(const void *, classic, "?classic@locale@std@@SAAEBV12@XZ", void);
    CHECK(classic());
    LOAD("D", BYTE);
    LOAD("G", WORD);
    LOAD("_W", WCHAR);
    return 0;
}
int main(void) {
    CHECK(!run("msvcp80.dll", 8));
    CHECK(!run("msvcp90.dll", 0));
    CHECK(!run("msvcp100.dll", 0));
    puts("msvcp_fields ok");
    puts("PASS msvcp_fields");
    return 0;
}
