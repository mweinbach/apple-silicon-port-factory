// Win64 member and static return buffers, per-facet conversion state,
// and adjacent numeric time fields. All stream and object bases are odd.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define RESOLVE(ret, var, symbol, ...)                                   \
    ret(WINAPI *var)(__VA_ARGS__) = (void *)GetProcAddress(dll, symbol); \
    CHECK(var != NULL)

#define TGET "?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@"
#define GET_ARGS "QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@"
#define MONEY "?$money_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@"
#define OUT_ARGS "CA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@"

typedef struct {
    void *stream;
    unsigned char got, byte;
    uint16_t wide;
    uint32_t pad;
} iter;
typedef struct {
    int sec, min, hour, day, month, year, weekday, yearday, isdst;
} win_tm;
typedef struct {
    uint32_t page, mbmax;
    int32_t clocale;
    unsigned char lead[32];
} cvtvec;

static int parse(HMODULE dll) {
    RESOLVE(void *, construct, "??0" TGET "QEAA@_K@Z", void *, size_t);
    RESOLVE(void, destroy, "??1" TGET "MEAA@XZ", void *);
    RESOLVE(iter *, range, "?get@" TGET GET_ARGS "PEBD4@Z", void *, iter *, const iter *, const iter *,
            void *, int *, win_tm *, const char *, const char *);
    unsigned char storage[90], stream[113] = {0}, ios[73] = {0};
    memset(storage, 0xa5, sizeof(storage));
    unsigned char *obj = storage + 1;
    CHECK(construct(obj, 0) == obj);
    const char text[] = "20240229112260%!";
    const char fmt[] = "%Y%m%d%H%M%S";
    const char *next = text;
    const char **cursor = &next;
    int count = (int)sizeof(text) - 1, *remaining = &count, state = 6;
    memcpy(stream + 1 + 56, &cursor, sizeof(cursor));
    memcpy(stream + 1 + 80, &remaining, sizeof(remaining));
    iter first = {stream + 1, 0, 0, 0, 0}, last = {0}, result;
    win_tm tm = {0};
    CHECK(range(obj, &result, &first, &last, ios + 1, &state, &tm, fmt, fmt + sizeof(fmt) - 1) == &result);
    CHECK(state == 0 && count == 2 && *next == '%');
    CHECK(!first.got && result.got && result.byte == '%');
    CHECK(tm.year == 124 && tm.month == 1 && tm.day == 29);
    CHECK(tm.hour == 11 && tm.min == 22 && tm.sec == 60);
    for (unsigned i = 1; i <= 2; ++i) {
        const char malformed[] = "%E";
        first = result;
        CHECK(range(obj, &result, &first, &last, ios + 1, &state, &tm, malformed, malformed + i) == &result);
        CHECK(state == 2 && count == 2 && *next == '%' && result.byte == '%');
    }
    destroy(obj);
    CHECK(storage[0] == 0xa5 && storage[89] == 0xa5);
    return 0;
}

static int conversion(HMODULE dll) {
    RESOLVE(void *, construct, "??0?$ctype@_W@std@@QEAA@_K@Z", void *, size_t);
    RESOLVE(void, destroy, "??1?$ctype@_W@std@@MEAA@XZ", void *);
    RESOLVE(uint16_t, widen, "?_Dowiden@?$ctype@_W@std@@IEBA_WD@Z", const void *, unsigned char);
    RESOLVE(unsigned char, narrow, "?_Donarrow@?$ctype@_W@std@@IEBAD_WD@Z", const void *, uint16_t,
            unsigned char);
    unsigned char storage[98];
    memset(storage, 0xa5, sizeof(storage));
    unsigned char *obj = storage + 1;
    CHECK(construct(obj, 0) == obj);
    cvtvec snapshot = {1252, 1, 1, {0}};
    memcpy(obj + 48, &snapshot, sizeof(snapshot));
    CHECK(widen(obj, 0x80) == 0x80);
    snapshot.clocale = 0;
    memcpy(obj + 48, &snapshot, sizeof(snapshot));
    CHECK(widen(obj, 0x80) == 0x20ac && narrow(obj, 0x20ac, '?') == 0x80);
    snapshot.page = 65001;
    snapshot.mbmax = 4;
    memcpy(obj + 48, &snapshot, sizeof(snapshot));
    CHECK(widen(obj, 0xc3) == 0xffff && narrow(obj, 0xe9, '!') == '!');
    CHECK(narrow(obj, 'x', '?') == 'x');
    destroy(obj);
    CHECK(storage[0] == 0xa5 && storage[97] == 0xa5);
    return 0;
}

static int legacy(HMODULE dll, unsigned version) {
    const char *sym = version == 60
                          ? "?_Put@" MONEY OUT_ARGS "PEBD_K@Z"
                          : "?_Put@" MONEY OUT_ARGS
                            "V?$_String_const_iterator@DU?$char_traits@D@std@@V?$allocator@D@2@@2@_K@Z";
    RESOLVE(void *, put, sym, void *, const void *, const void *, size_t);
    RESOLVE(void *, rep, "?_Rep@" MONEY OUT_ARGS "D_K@Z", void *, const void *, unsigned char, size_t);
    // VC6 lacks the extra mutex pointer. VC8 has an iterator base prefix.
    size_t shift = version == 60 ? 0 : 8, prefix = version == 80 ? 8 : 0;
    unsigned char raw[74], stream[114] = {0}, output[7];
    memset(raw, 0x77, sizeof(raw));
    memset(output, 0x55, sizeof(output));
    unsigned char *buf = stream + 1, *next = output + 1, **cursor = &next;
    int remaining = 5, *count = &remaining;
    memcpy(buf + shift + 64, &cursor, 8);
    memcpy(buf + shift + 88, &count, 8);
    unsigned char *first = raw + 1, *second = first + 24, *third = second + 24;
    first[prefix] = 0;
    memcpy(first + prefix + 8, &buf, 8);
    const char text[] = {'A', 0, 'B'};
    const void *src[2] = {text, text};
    CHECK(put(second, first, version == 60 ? (const void *)text : (const void *)src, 3) == second);
    CHECK(!first[prefix] && !second[prefix] && remaining == 2);
    CHECK(rep(third, second, 0xe5, 3) == third);
    CHECK(!second[prefix] && third[prefix] == 1 && remaining == 0 && next == output + 6);
    CHECK(!memcmp(third + prefix + 8, &buf, 8));
    const unsigned char expected[] = {0x55, 'A', 0, 'B', 0xe5, 0xe5, 0x55};
    CHECK(!memcmp(output, expected, sizeof(expected)));
    CHECK(raw[0] == 0x77 && third[prefix + 16] == 0x77);
    if (prefix)
        CHECK(!memcmp(third, first, prefix));
    return 0;
}

static int run(const wchar_t *name, unsigned version) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    if (version == 140) {
        CHECK(conversion(dll) == 0);
        CHECK(parse(dll) == 0);
    } else {
        CHECK(legacy(dll, version) == 0);
    }
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(sizeof(iter) == 16 && sizeof(win_tm) == 36 && sizeof(cvtvec) == 44);
    CHECK(run(L"msvcp60.dll", 60) == 0);
    CHECK(run(L"msvcp80.dll", 80) == 0);
    CHECK(run(L"msvcp90.dll", 90) == 0);
    CHECK(run(L"msvcp140.dll", 140) == 0);
    CHECK(run(L"msvcp_win.dll", 140) == 0);
    puts("msvcp_facet_edges ok");
    puts("PASS msvcp_facet_edges");
    return 0;
}
