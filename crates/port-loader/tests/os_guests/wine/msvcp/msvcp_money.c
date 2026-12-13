// Win64 locale monetary facets. Verify that the six national/international
// IDs and the six stream iterator IDs resolve through _Makeloc. Exercise a
// guest override, an indirect result and a binary64 seventh stack argument.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define RESOLVE(ret, var, symbol, ...)                                   \
    ret(WINAPI *var)(__VA_ARGS__) = (void *)GetProcAddress(dll, symbol); \
    CHECK(var != NULL)
#define PREFIX "?id@?$money_"
#define END "@std@@@std@@@std@@2V0locale@2@A"
#define KEYS(tag)                                                                                        \
    "?id@?$moneypunct@" tag "$0A@@std@@2V0locale@2@A", "?id@?$moneypunct@" tag "$00@std@@2V0locale@2@A", \
        PREFIX "get@" tag "V?$istreambuf_iterator@" tag "U?$char_traits@" tag END,                       \
        PREFIX "put@" tag "V?$ostreambuf_iterator@" tag "U?$char_traits@" tag END
#define FLAGS(tag) "?intl@?$moneypunct@" tag "$0A@@std@@2_NB", "?intl@?$moneypunct@" tag "$00@std@@2_NB"
typedef struct {
    char bytes[16];
    size_t len, cap;
} text;
typedef struct {
    void *buffer;
    unsigned char got, value;
    unsigned short wide;
    unsigned pad;
} input;
typedef struct {
    unsigned char failed;
    void *buffer;
} output;
typedef struct {
    char part[4];
} pattern;

static void *pointer(const void *p, size_t offset) {
    void *value;
    memcpy(&value, (const unsigned char *)p + offset, sizeof(value));
    return value;
}
static void store(unsigned char *p, size_t offset, const void *x) {
    memcpy(p + offset, &x, sizeof(x));
}
static int WINAPI fraction(void *self) {
    return self ? 2 : 0;
}
static unsigned char WINAPI point(void *self) {
    return self ? ',' : 0;
}
static unsigned char WINAPI separator(void *self) {
    return self ? '.' : 0;
}
static text *WINAPI grouping(void *self, text *out) {
    if (!self || !out)
        return NULL;
    *out = (text){{3, 0}, 1, 15};
    return out;
}
static text *WINAPI currency(void *self, text *out) {
    if (!self || !out)
        return NULL;
    *out = (text){"USD", 3, 15};
    return out;
}
static text *WINAPI negative(void *self, text *out) {
    if (!self || !out)
        return NULL;
    *out = (text){"()", 2, 15};
    return out;
}
static pattern *WINAPI shape(void *self, pattern *out) {
    if (!self || !out)
        return NULL;
    memcpy(out, "+$ v", 4);
    return out;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"msvcp_win.dll");
    CHECK(dll != NULL);
    RESOLVE(void *, info_ctor, "??0_Locinfo@std@@QEAA@PEBD@Z", void *, const char *);
    RESOLVE(void, info_dtor, "??1_Locinfo@std@@QEAA@XZ", void *);
    RESOLVE(void *, fresh, "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z", unsigned char);
    RESOLVE(void *, make, "?_Makeloc@_Locimp@locale@std@@CAPEAV123@AEBV_Locinfo@3@HPEAV123@PEBV23@@Z", void *,
            int, void *, void *);
    RESOLVE(size_t, index_of, "??Bid@locale@std@@QEAA_KXZ", void *);
    unsigned char info[106];
    memset(info, 0x5a, sizeof(info));
    CHECK(info_ctor(info + 1, "C") == info + 1);
    void *imp = fresh(0);
    CHECK(imp && make(info + 1, 6, imp, NULL) == imp);
    info_dtor(info + 1);
    CHECK(info[0] == 0x5a && info[105] == 0x5a);
    void *slots = pointer(imp, 16), *facets[12];
    size_t count;
    memcpy(&count, (unsigned char *)imp + 24, 8);
    CHECK(slots != NULL);
    static const char *keys[] = {KEYS("D"), KEYS("G"), KEYS("_W")};
    static const char *flags[] = {FLAGS("D"), FLAGS("G"), FLAGS("_W")};
    for (unsigned i = 0; i < 6; ++i) {
        const unsigned char *flag = (const unsigned char *)GetProcAddress(dll, flags[i]);
        CHECK(flag && *flag == (i & 1));
    }
    for (unsigned i = 0; i < 12; ++i) {
        void *key = (void *)GetProcAddress(dll, keys[i]);
        CHECK(key != NULL);
        size_t index = index_of(key);
        CHECK(index && index < count);
        facets[i] = pointer(slots, index * 8);
        CHECK(facets[i] && pointer(facets[i], 0));
        for (unsigned j = 0; j < i; ++j)
            CHECK(facets[i] != facets[j]);
    }

    void *original = pointer(facets[0], 0), *custom[12];
    memcpy(custom, original, sizeof(custom));
    custom[3] = (void *)point;
    custom[4] = (void *)separator;
    custom[5] = (void *)grouping;
    custom[6] = (void *)currency;
    custom[8] = (void *)negative;
    custom[9] = (void *)fraction;
    custom[11] = (void *)shape;
    store(facets[0], 0, custom);
    output *(WINAPI * write_money)(void *, output *, const output *, unsigned char, void *, unsigned char,
                                   double) = pointer(pointer(facets[3], 0), 32);
    input *(WINAPI * read_money)(void *, input *, const input *, const input *, unsigned char, void *, int *,
                                 double *) = pointer(pointer(facets[2], 0), 32);
    CHECK(write_money && read_money);
    void *loc[2] = {NULL, imp};
    unsigned char ios_raw[98] = {0}, stream_raw[106] = {0}, bytes[34];
    unsigned char *ios = ios_raw + 1, *stream = stream_raw + 1;
    int fmt = 0x108;
    int64_t width = 16;
    memcpy(ios + 24, &fmt, 4);
    memcpy(ios + 40, &width, 8);
    store(ios, 64, loc);
    memset(bytes, '!', sizeof(bytes));
    unsigned char *next = bytes + 1;
    int left = 32;
    store(stream, 64, &next);
    store(stream, 88, &left);
    output dst = {0, stream}, returned;
    CHECK(write_money(facets[3], &returned, &dst, 0, ios, ' ', -123456.0) == &returned);
    CHECK(!returned.failed && returned.buffer == stream && !dst.failed && dst.buffer == stream);
    memcpy(&width, ios + 40, 8);
    CHECK(width == 0 && next == bytes + 17 && left == 16);
    CHECK(memcmp(bytes, "!(USD   1.234,56)!", 18) == 0);

    next = bytes + 1;
    left = 17;
    store(stream, 56, &next);
    store(stream, 80, &left);
    input first = {stream, 0, 0, 0, 0}, last = {0}, result;
    int state = 0;
    double value = 0;
    CHECK(read_money(facets[2], &result, &first, &last, 0, ios, &state, &value) == &result);
    CHECK(value == -123456.0 && state == 0 && !first.got && !last.got);
    CHECK(result.got && result.value == '!' && left == 1);
    next = bytes + 1;
    left = 14;
    state = 0;
    value = 99;
    CHECK(read_money(facets[2], &result, &first, &last, 0, ios, &state, &value) == &result);
    CHECK(value == 99 && state == 3 && left == 0 && result.buffer == NULL);
    store(facets[0], 0, original);
    void *(WINAPI * destroy)(void *, unsigned) = pointer(pointer(imp, 0), 0);
    CHECK(destroy && destroy(imp, 1) == imp);
    CHECK(FreeLibrary(dll));
    puts("msvcp_money ok");
    puts("PASS msvcp_money");
    return 0;
}
