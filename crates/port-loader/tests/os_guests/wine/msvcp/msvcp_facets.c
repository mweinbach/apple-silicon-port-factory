// MSVC x64 ctype and time_get. The latter passes both 16-byte iterators
// indirectly and a hidden result buffer immediately after this.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define RESOLVE(ret, var, symbol, ...)                                   \
    ret(WINAPI *var)(__VA_ARGS__) = (void *)GetProcAddress(dll, symbol); \
    CHECK(var != NULL)

#define TGET "?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@"
#define GET_ARGS "QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@"

typedef struct {
    void *stream;
    unsigned char got, byte;
    uint16_t wide;
    uint32_t pad;
} iter;
typedef struct {
    int sec, min, hour, day, month, year, weekday, yearday, isdst;
} win_tm;

static unsigned char WINAPI guest_lower(void *self, unsigned char c) {
    return self && c == 'Q' ? '!' : 0;
}

static iter *WINAPI guest_get(void *self, iter *out, const iter *first, const iter *last, void *ios,
                              int *state, win_tm *tm, unsigned char fmt, unsigned char modifier) {
    if (!self || !first || !last || !ios || !state || !tm || !out)
        return NULL;
    *out = *first;
    tm->year = ((int)modifier << 8) | fmt;
    return out;
}

static int classify(HMODULE dll, unsigned version) {
    RESOLVE(void *, construct, "??0?$ctype@D@std@@QEAA@PEBF_N_K@Z", void *, const void *, unsigned char,
            size_t);
    RESOLVE(void, destroy, (version == 60 ? "??1?$ctype@D@std@@UEAA@XZ" : "??1?$ctype@D@std@@MEAA@XZ"),
            void *);
    RESOLVE(unsigned char, is, "?is@?$ctype@D@std@@QEBA_NFD@Z", void *, uint16_t, unsigned char);
    RESOLVE(unsigned char, lower, "?tolower@?$ctype@D@std@@QEBADD@Z", void *, unsigned char);
    RESOLVE(unsigned char, base_lower, "?do_tolower@?$ctype@D@std@@MEBADD@Z", void *, unsigned char);
    unsigned char masks[514] = {0}, storage[50];
    unsigned char *obj = storage + 1;
    uint16_t mask = 0x1234;
    memcpy(masks + 1 + 255 * sizeof(mask), &mask, sizeof(mask));
    memset(storage, 0xa5, sizeof(storage));
    CHECK(construct(obj, masks + 1, 0, UINT64_C(0x100000007)) == obj);
    uint64_t refs;
    memcpy(&refs, obj + 8, sizeof(refs));
    CHECK(refs == (version >= 110 ? 7 : UINT64_C(0x100000007)));
    CHECK(is(obj, 0x1000, 255) && !is(obj, 1, 255));
    CHECK(lower(obj, 'Q') == 'q');
    void **vtable, *slots[11] = {0};
    memcpy(&vtable, obj, sizeof(vtable));
    CHECK(vtable != NULL);
    size_t count = (version == 60 || version == 100) ? 9 : 11;
    memcpy(slots, vtable, count * sizeof(*slots));
    slots[version >= 110 ? 4 : 2] = (void *)guest_lower;
    vtable = slots;
    memcpy(obj, &vtable, sizeof(vtable));
    CHECK(lower(obj, 'Q') == '!');
    CHECK(base_lower(obj, 'Q') == 'q');
    destroy(obj);
    CHECK(storage[0] == 0xa5 && storage[version >= 110 ? 49 : 41] == 0xa5);
    CHECK(masks[511] == 0x34 && masks[512] == 0x12);
    return 0;
}

static int parse(HMODULE dll, unsigned version) {
    RESOLVE(void *, construct, "??0" TGET "QEAA@_K@Z", void *, size_t);
    RESOLVE(void, destroy, "??1" TGET "MEAA@XZ", void *);
    RESOLVE(iter *, range, "?get@" TGET GET_ARGS "PEBD4@Z", void *, iter *, const iter *, const iter *,
            void *, int *, win_tm *, const char *, const char *);
    RESOLVE(iter *, field, "?get@" TGET GET_ARGS "DD@Z", void *, iter *, const iter *, const iter *, void *,
            int *, win_tm *, unsigned char, unsigned char);
    unsigned char storage[90], stream[113] = {0}, ios[73] = {0};
    memset(storage, 0xa5, sizeof(storage));
    unsigned char *obj = storage + 1;
    CHECK(construct(obj, 0) == obj);
    const char text[] = "Thu 2024-02-29 12:08:00 AM %!";
    const char format[] = "%a %F %r %%";
    const char *next = text;
    const char **cursor = &next;
    int count = (int)sizeof(text) - 1, *remaining = &count, state = 0;
    size_t shift = version == 100 ? 8 : 0;
    memcpy(stream + 1 + shift + 56, &cursor, sizeof(cursor));
    memcpy(stream + 1 + shift + 80, &remaining, sizeof(remaining));
    iter first = {stream + 1, 0, 0, 0, 0}, last = {0}, result;
    win_tm tm = {0};
    CHECK(range(obj, &result, &first, &last, ios + 1, &state, &tm, format, format + sizeof(format) - 1) ==
          &result);
    CHECK(state == 0 && count == 1 && *next == '!');
    CHECK(!first.got && result.got && result.byte == '!');
    CHECK(tm.weekday == 4 && tm.year == 124 && tm.month == 1 && tm.day == 29);
    CHECK(tm.hour == 0 && tm.min == 8 && tm.sec == 0);
    first = result;
    CHECK(field(obj, &result, &first, &last, ios + 1, &state, &tm, 'Y', 0) == &result);
    CHECK(state == 2 && count == 1 && tm.year == 124);
    void **vtable, *slots[10] = {0};
    memcpy(&vtable, obj, sizeof(vtable));
    CHECK(vtable != NULL);
    size_t n = version == 100 ? 8 : 10;
    memcpy(slots, vtable, n * sizeof(*slots));
    slots[n - 1] = (void *)guest_get;
    vtable = slots;
    memcpy(obj, &vtable, sizeof(vtable));
    state = 0;
    CHECK(field(obj, &result, &first, &last, ios + 1, &state, &tm, 'd', 'O') == &result);
    CHECK(state == 0 && tm.year == 0x4f64 && result.byte == '!');
    destroy(obj);
    CHECK(storage[0] == 0xa5 && storage[version == 100 ? 57 : 89] == 0xa5);
    return 0;
}

static int runtime(const wchar_t *name, unsigned version) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    CHECK(classify(dll, version) == 0);
    if (version >= 100)
        CHECK(parse(dll, version) == 0);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(sizeof(iter) == 16 && sizeof(win_tm) == 36);
    CHECK(runtime(L"msvcp140.dll", 140) == 0);
    CHECK(runtime(L"msvcp_win.dll", 140) == 0);
    CHECK(runtime(L"msvcp120.dll", 120) == 0);
    CHECK(runtime(L"msvcp110.dll", 110) == 0);
    CHECK(runtime(L"msvcp100.dll", 100) == 0);
    CHECK(runtime(L"msvcp90.dll", 90) == 0);
    CHECK(runtime(L"msvcp80.dll", 80) == 0);
    CHECK(runtime(L"msvcp60.dll", 60) == 0);
    puts("msvcp_facets ok");
    puts("PASS msvcp_facets");
    return 0;
}
