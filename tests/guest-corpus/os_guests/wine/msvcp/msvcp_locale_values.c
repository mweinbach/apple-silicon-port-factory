// Win64 locale calls across the VC6, VC8-VC12, VC14 and inbox DLLs.
// The library owns the snapshots and facets. Guest buffers are unaligned.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define RESOLVE(lib, ret, var, symbol, ...)                              \
    ret(WINAPI *var)(__VA_ARGS__) = (void *)GetProcAddress(lib, symbol); \
    CHECK(var != NULL)
#define STREAMBUF "?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
#define TIMEPUT "?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@"
#define RANGE "?put@" TIMEPUT "QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@"
#define END "PEBUtm@@PEBD3@Z"
#define MAKE "?_Makeloc@_Locimp@locale@std@@CAPEAV123@AEBV_Locinfo@3@HPEAV123@PEBV23@@Z"
typedef struct {
    int sec, min, hour, mday, mon, year, wday, yday, isdst;
} win_tm;
static const win_tm sunday = {0, 4, 16, 2, 0, 100, 0, 1, 0};

static void *pointer(const void *base, size_t offset) {
    void *p;
    memcpy(&p, (const unsigned char *)base + offset, sizeof(p));
    return p;
}

static int format_time(HMODULE dll, unsigned version, void *timeput) {
    RESOLVE(dll, void *, construct, "??0" STREAMBUF "IEAA@XZ", void *);
    RESOLVE(dll, void, init, "?_Init@" STREAMBUF "IEAAXPEAPEAD0PEAH001@Z", void *, void *, void *, int *,
            void *, void *, int *);
    RESOLVE(dll, void, destruct, "??1" STREAMBUF "UEAA@XZ", void *);
    unsigned char object[114], first[26], last[26], bytes[40];
    const int prefix = version == 80 ? 8 : 0;
    void *buffer = object + 1;
    memset(object, 0xa5, sizeof(object));
    CHECK(construct(buffer) == buffer);
    char *getfirst = NULL, *gnext = NULL;
    int available = 0;
    memset(bytes, 0xa5, sizeof(bytes));
    unsigned char *base = bytes + 1, *next = base;
    int count = sizeof(bytes) - 2;
    init(buffer, &getfirst, &gnext, &available, &base, &next, &count);
    memset(first, 0xa5, sizeof(first));
    memset(last, 0xa5, sizeof(last));
    unsigned char *src = first + 1, *out = last + 1;
    src[prefix] = 0;
    memcpy(src + prefix + 8, &buffer, sizeof(buffer));
    static const char fmt[] = "%a %Y-%m-%d %H:%M";
    static const char expected[] = "Sun 2000-01-02 16:04";
    for (int trial = 0; trial < 2; ++trial) {
        if (trial)
            count = 0; // default streambuf::overflow returns EOF
        void *result;
        if (version == 60) {
            RESOLVE(dll, void *, put, RANGE END, void *, void *, void *, void *, const win_tm *, const char *,
                    const char *);
            result = put(timeput, out, src, NULL, &sunday, fmt, fmt + sizeof(fmt) - 1);
        } else {
            RESOLVE(dll, void *, put, RANGE "D" END, void *, void *, void *, void *, unsigned char,
                    const win_tm *, const char *, const char *);
            result = put(timeput, out, src, NULL, ' ', &sunday, fmt, fmt + sizeof(fmt) - 1);
        }
        CHECK(result == out && pointer(out, prefix + 8) == buffer);
        CHECK(src[prefix] == 0 && out[prefix] == trial);
        CHECK(next == base + sizeof(expected) - 1);
        CHECK(memcmp(base, expected, sizeof(expected) - 1) == 0);
        CHECK(bytes[0] == 0xa5 && *next == 0xa5);
        CHECK(last[0] == 0xa5 && last[prefix + 17] == 0xa5);
    }
    destruct(buffer);
    CHECK(object[0] == 0xa5 && object[113] == 0xa5);
    return 0;
}

static int vc6_comparison(HMODULE dll, void *loc) {
#define STR "?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@"
    RESOLVE(dll, void *, copy_id, "??4id@locale@std@@QEAAAEAV012@AEBV012@@Z", void *, const void *);
    RESOLVE(dll, size_t, category, "?_Getcat@?$collate@D@std@@SA_KXZ", void);
    RESOLVE(dll, void *, make_string, "??0" STR "QEAA@PEBD_KAEBV?$allocator@D@1@@Z", void *, const char *,
            size_t, const void *);
    RESOLVE(dll, void, release, "??1" STR "QEAA@XZ", void *);
    RESOLVE(dll, unsigned char, less,
            "??Rlocale@std@@QEBA_NAEBV?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@1@0@Z",
            const void *, const void *, const void *);
    unsigned char first[34], second[34];
    memset(first, 0xa5, sizeof(first));
    memset(second, 0xa5, sizeof(second));
    void *a = first + 1, *b = second + 1;
    const size_t id = 0x100000003ull;
    CHECK(copy_id(a, &id) == a && memcmp(a, &id, sizeof(id)) == 0 && first[9] == 0xa5);
    CHECK(category() == 1);
    CHECK(make_string(a, "x\0a", 3, NULL) == a);
    CHECK(make_string(b, "x\0b", 3, NULL) == b);
    CHECK(less(loc, a, b) == 1 && less(loc, b, a) == 0 && less(loc, b, b) == 0);
    release(a);
    release(b);
    CHECK(first[0] == 0xa5 && first[33] == 0xa5);
    CHECK(second[0] == 0xa5 && second[33] == 0xa5);
    return 0;
}

static int runtime(const char *name, const char *crtname, unsigned version) {
    HMODULE dll = LoadLibraryA(name), crt = LoadLibraryA(crtname);
    CHECK(dll != NULL && crt != NULL);
    RESOLVE(dll, void *, info_ctor, "??0_Locinfo@std@@QEAA@PEBD@Z", void *, const char *);
    RESOLVE(dll, void, info_dtor, "??1_Locinfo@std@@QEAA@XZ", void *);
    RESOLVE(dll, void *, snapshot, "?_Gettnames@_Locinfo@std@@QEBA?AV_Timevec@2@XZ", void *, void *);
    RESOLVE(dll, void *, getptr, "?_Getptr@_Timevec@std@@QEBAPEAXXZ", void *);
    RESOLVE(dll, void, release, "??1_Timevec@std@@QEAA@XZ", void *);
    RESOLVE(dll, size_t, getid, "??Bid@locale@std@@QEAA_KXZ", void *);
    RESOLVE(crt, size_t, format, "_Strftime", char *, size_t, const char *, const win_tm *, const void *);
    unsigned char rawinfo[170], timevec[10], rawimp[82], rawlocale[10];
    const int info_size = version == 60 ? 136 : version <= 90 ? 168 : version == 100 ? 72 : 104;
    const int imp_size = version <= 90 ? 80 : 56;
    void *info = rawinfo + 1, *value = timevec + 1, *loc = rawlocale + 1, *imp = NULL;
    memset(rawinfo, 0xa5, sizeof(rawinfo));
    memset(timevec, 0xa5, sizeof(timevec));
    memset(rawimp, 0xa5, sizeof(rawimp));
    memset(rawlocale, 0xa5, sizeof(rawlocale));
    CHECK(info_ctor(info, "C") == info);
    CHECK(snapshot(info, value) == value);
    if (version == 60) {
        RESOLVE(dll, void *, named, "??0locale@std@@QEAA@PEBDH@Z", void *, const char *, int);
        CHECK(named(loc, "C", 0x3f) == loc);
        imp = pointer(loc, 0);
    } else {
        if (version < 140) {
            RESOLVE(dll, void *, ctor, "??0_Locimp@locale@std@@AEAA@_N@Z", void *, unsigned char);
            imp = ctor(rawimp + 1, 0);
            CHECK(imp == rawimp + 1);
        } else {
            RESOLVE(dll, void *, fresh, "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z", unsigned char);
            imp = fresh(0);
        }
        CHECK(imp != NULL);
        RESOLVE(dll, void *, make, MAKE, void *, int, void *, void *);
        CHECK(make(info, 0x3f, imp, NULL) == imp);
    }
    info_dtor(info);
    CHECK(rawinfo[0] == 0xa5 && rawinfo[info_size + 1] == 0xa5);
    const void *table = getptr(value);
    CHECK(table != NULL);
    char text[5] = {0, 0, 0, 0, '!'};
    CHECK(format(text, 4, "%a", &sunday, table) == 3);
    CHECK(memcmp(text, "Sun\0!", 5) == 0);
    release(value);
    CHECK(timevec[0] == 0xa5 && timevec[9] == 0xa5);
    if (version >= 110) {
        RESOLVE(dll, void *, snapshot_w, "?_W_Gettnames@_Locinfo@std@@QEBA?AV_Timevec@2@XZ", void *, void *);
        RESOLVE(crt, size_t, format_w, "_Wcsftime", WCHAR *, size_t, const WCHAR *, const win_tm *,
                const void *);
        CHECK(info_ctor(info, "C") == info);
        CHECK(snapshot_w(info, value) == value);
        info_dtor(info);
        const void *wide = getptr(value);
        CHECK(wide != NULL && pointer(wide, 352) != NULL);
        WCHAR day[5] = {0, 0, 0, 0, '!'};
        CHECK(format_w(day, 4, L"%a", &sunday, wide) == 3);
        CHECK(memcmp(day, L"Sun\0!", sizeof(day)) == 0);
        release(value);
        CHECK(timevec[0] == 0xa5 && timevec[9] == 0xa5);
        CHECK(rawinfo[0] == 0xa5 && rawinfo[info_size + 1] == 0xa5);
    }
    CHECK(imp != NULL);
    void *facets = pointer(imp, 16);
    size_t count;
    int mask;
    memcpy(&count, (unsigned char *)imp + 24, sizeof(count));
    memcpy(&mask, (unsigned char *)imp + 32, sizeof(mask));
    CHECK(facets && mask == 0x3f);
    void *time_id = (void *)GetProcAddress(dll, "?id@" TIMEPUT "2V0locale@2@A");
    void *punct_id = (void *)GetProcAddress(dll, "?id@?$numpunct@D@std@@2V0locale@2@A");
    CHECK(time_id && punct_id);
    size_t time_slot = getid(time_id), punct_slot = getid(punct_id);
    CHECK(time_slot && punct_slot && time_slot < count && punct_slot < count && time_slot != punct_slot);
    void *timeput = pointer(facets, time_slot * sizeof(void *));
    void *punct = pointer(facets, punct_slot * sizeof(void *));
    CHECK(timeput && punct);
    unsigned char(WINAPI * decimal)(void *) =
        pointer(pointer(punct, 0), (version < 110 ? 1 : 3) * sizeof(void *));
    CHECK(decimal && decimal(punct) == '.');
    CHECK(format_time(dll, version, timeput) == 0);
    if (version == 60) {
        RESOLVE(dll, void, dtor, "??1locale@std@@QEAA@XZ", void *);
        CHECK(vc6_comparison(dll, loc) == 0);
        dtor(loc);
        CHECK(rawlocale[0] == 0xa5 && rawlocale[9] == 0xa5);
    } else if (version < 140) {
        RESOLVE(dll, void, dtor, "??1_Locimp@locale@std@@MEAA@XZ", void *);
        dtor(imp);
        CHECK(rawimp[0] == 0xa5 && rawimp[imp_size + 1] == 0xa5);
    } else {
        void *(WINAPI * deleting_dtor)(void *, unsigned) = pointer(pointer(imp, 0), 0);
        CHECK(deleting_dtor && deleting_dtor(imp, 1) == imp);
    }
    CHECK(FreeLibrary(crt) && FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(sizeof(win_tm) == 36 && sizeof(void *) == 8);
    CHECK(runtime("msvcp140.dll", "ucrtbase.dll", 140) == 0);
    CHECK(runtime("msvcp_win.dll", "ucrtbase.dll", 140) == 0);
    CHECK(runtime("msvcp120.dll", "msvcr120.dll", 120) == 0);
    CHECK(runtime("msvcp110.dll", "msvcr110.dll", 110) == 0);
    CHECK(runtime("msvcp100.dll", "msvcr100.dll", 100) == 0);
    CHECK(runtime("msvcp90.dll", "msvcr90.dll", 90) == 0);
    CHECK(runtime("msvcp80.dll", "msvcr80.dll", 80) == 0);
    CHECK(runtime("msvcp60.dll", "msvcrt.dll", 60) == 0);
    puts("PASS msvcp_locale_values");
    return 0;
}
