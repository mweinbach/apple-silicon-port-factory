// Exercise both directions of the Win64 bridge. A guest ctype<unsigned short>
// narrows the pattern, then the range overload dispatches to an overridden
// time_put::do_put with a hidden return and a separate iterator copy.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define RESOLVE(lib, ret, var, symbol, ...)                              \
    ret(WINAPI *var)(__VA_ARGS__) = (void *)GetProcAddress(lib, symbol); \
    CHECK(var != NULL)
#define BUF "?$basic_streambuf@GU?$char_traits@G@std@@@std@@"
#define PUT "?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@"
#define METHOD \
    "?put@" PUT "QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBUtm@@"
typedef struct {
    int sec, min, hour, mday, mon, year, wday, yday, isdst;
} win_tm;
static const win_tm sunday = {0, 4, 16, 2, 0, 100, 0, 1, 0};

static void *pointer(const void *object, size_t offset) {
    void *result;
    memcpy(&result, (const unsigned char *)object + offset, sizeof(result));
    return result;
}

static void write_pointer(void *object, size_t offset, const void *value) {
    memcpy((unsigned char *)object + offset, &value, sizeof(value));
}

static void *want_type, *want_time, *want_base, *want_buffer, *want_src;
static unsigned calls, errors, narrowed;

static unsigned char WINAPI narrow(void *self, unsigned short unit, unsigned char fallback) {
    if (self != want_type || fallback)
        errors |= 1;
    if (unit == 0x2603) {
        narrowed |= 1;
        return '%';
    }
    if (unit == 0x2604) {
        narrowed |= 2;
        return 'Y';
    }
    return unit < 256 ? (unsigned char)unit : fallback;
}

static void *WINAPI derived(void *self, void *out, void *arg, void *base, uint64_t fill, const win_tm *tm,
                            uint64_t spec, uint64_t modifier) {
    const char expected[] = "OEQ#";
    if (self != want_time || base != want_base || tm != &sunday)
        errors |= 2;
    if (fill != 0xabcd || spec != 'Y' || calls >= 4 || modifier != (unsigned)expected[calls])
        errors |= 4;
    if (!out || !arg || out == arg || arg == want_src || ((uintptr_t)arg & 15)) {
        errors |= 8;
        return NULL;
    }
    if (*(unsigned char *)arg || pointer(arg, 8) != want_buffer)
        errors |= 16;
    memcpy(out, arg, 16);
    memset(arg, 0x5a, 16); // modifying the by-value argument must leave the source intact
    ++calls;
    return out;
}

static int runtime(const char *name) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    RESOLVE(dll, void *, new_imp, "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z", unsigned char);
    RESOLVE(dll, void, add, "?_Addfac@_Locimp@locale@std@@AEAAXPEAVfacet@23@_K@Z", void *, void *, size_t);
    RESOLVE(dll, size_t, id, "??Bid@locale@std@@QEAA_KXZ", void *);
    RESOLVE(dll, void *, facet, "??0facet@locale@std@@IEAA@_K@Z", void *, size_t);
    RESOLVE(dll, void, release, "??1facet@locale@std@@MEAA@XZ", void *);
    RESOLVE(dll, void, time_ctor, "??_F" PUT "QEAAXXZ", void *);
    RESOLVE(dll, void, time_dtor, "??1" PUT "MEAA@XZ", void *);
    RESOLVE(dll, int, state, "?rdstate@ios_base@std@@QEBAHXZ", void *);
    RESOLVE(dll, void *, construct, "??0" BUF "IEAA@XZ", void *);
    RESOLVE(dll, void, init, "?_Init@" BUF "IEAAXPEAPEAG0PEAH001@Z", void *, void *, void *, int *, void *,
            void *, int *);
    RESOLVE(dll, void, destroy, "??1" BUF "UEAA@XZ", void *);
    // Deliberately poison the upper bits of the narrow Win64 slots.
    RESOLVE(dll, void *, range, METHOD "PEBG3@Z", void *, void *, void *, void *, uint64_t, const win_tm *,
            const unsigned short *, const unsigned short *);
    RESOLVE(dll, void *, direct, METHOD "DD@Z", void *, void *, void *, void *, uint64_t, const win_tm *,
            uint64_t, uint64_t);
    void *key = (void *)GetProcAddress(dll, "?id@?$ctype@G@std@@2V0locale@2@A");
    CHECK(key && id(key));
    unsigned char ctype[18] = {0}, time[26] = {0}, stream[114] = {0}, ios[98] = {0};
    unsigned char from[18] = {0}, result[18] = {0}, bytes[66] = {0};
    void *type = ctype + 1, *clock = time + 1, *buffer = stream + 1, *base = ios + 1;
    void *src = from + 1, *out = result + 1;
    void *imp = new_imp(0);
    CHECK(imp && facet(type, 1) == type);
    void *type_slots[15] = {0};
    memcpy(type_slots, pointer(type, 0), 3 * sizeof(void *));
    type_slots[14] = (void *)narrow;
    write_pointer(type, 0, type_slots);
    add(imp, type, id(key));
    void *locale[2] = {NULL, imp};
    write_pointer(base, 64, locale);
    CHECK(construct(buffer) == buffer);
    void *get = NULL, *gnext = NULL, *put = bytes + 1, *next = put;
    int input = 0, room = 32;
    init(buffer, &get, &gnext, &input, &put, &next, &room);
    write_pointer(src, 8, buffer);
    time_ctor(clock);
    void **vtable = pointer(clock, 0);
    CHECK(vtable && vtable[3] && state(base) == 0);
    want_type = type;
    want_time = clock;
    want_base = base;
    want_buffer = buffer;
    want_src = src;
    narrowed = errors = calls = 0;
    const uint64_t fill = UINT64_C(0xf12345678901abcd);
    win_tm bad_month = sunday;
    bad_month.mon = 12;
    static const unsigned short pattern[] = {0x2603, 0x2604, ' ', '%', 'J', ' ', '%',
                                             '%',    ' ',    '%', 'm', ' ', '%', 'E'};
    CHECK(range(clock, out, src, base, fill, &bad_month, pattern, pattern + 14) == out);
    CHECK(!errors && narrowed == 3 && !result[1] && !from[1] && state(base) == 0);
    CHECK(direct(clock, out, src, base, fill, &sunday, 0xabcd006d, 0xdddd004f) == out);
    static const WCHAR expected[] = L"2000 %J % ? %E01";
    CHECK(!memcmp(put, expected, sizeof(expected) - 2));
    CHECK(next == bytes + sizeof(expected) - 1 && room == 32 - (int)(sizeof(expected) / 2 - 1));
    CHECK(direct(clock, out, src, base, fill, &bad_month, 'm', 0) == out);
    CHECK(state(base) == 4 && next == bytes + sizeof(expected) - 1 && !result[1]);
    void *slots[4];
    memcpy(slots, vtable, sizeof(slots));
    slots[3] = (void *)derived;
    write_pointer(clock, 0, slots);
    static const unsigned short alternate[] = {'%', 'O', 'Y', '%', 'E', 'Y', '%', 'Q', 'Y', '%', '#', 'Y'};
    CHECK(range(clock, out, src, base, fill, &sunday, alternate, alternate + 12) == out);
    CHECK(calls == 4 && !errors && !result[1] && !from[1]);
    CHECK(pointer(out, 8) == buffer && pointer(src, 8) == buffer);
    CHECK(!result[0] && !result[17] && !from[0] && !from[17]);
    write_pointer(clock, 0, vtable);
    time_dtor(clock);
    destroy(buffer);
    void *(WINAPI * delete_imp)(void *, unsigned) = pointer(pointer(imp, 0), 0);
    CHECK(delete_imp && delete_imp(imp, 1) == imp);
    uint32_t refs;
    memcpy(&refs, ctype + 9, sizeof(refs));
    CHECK(refs == 1);
    release(type);
    CHECK(!ctype[0] && !ctype[17] && !time[0] && !time[25]);
    CHECK(!ios[0] && !ios[97] && !stream[0] && !stream[113] && !bytes[0] && !bytes[65]);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(sizeof(win_tm) == 36 && sizeof(void *) == 8);
    CHECK(runtime("msvcp140.dll") == 0);
    CHECK(runtime("msvcp_win.dll") == 0);
    puts("PASS msvcp_locale_timefmt");
    return 0;
}
