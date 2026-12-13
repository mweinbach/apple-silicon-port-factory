// A temporary from getloc() keeps the selected ctype alive across a
// reentrant imbue. The user's last reference vanishes inside the virtual.
#undef _WIN32_WINNT
#include "check.h"
#define CLASS(T) "?$basic_ios@" T "U?$char_traits@" T "@std@@@std@@"
#define BIND(R, F, N, ...)                                       \
    R(__cdecl *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F != NULL)
#define SPELLINGS(T)                                                                        \
    {"?id@?$ctype@" T "@std@@2V0locale@2@A",                                                \
     "??0" CLASS(T) "IEAA@XZ",                                                              \
     "??1" CLASS(T) "UEAA@XZ",                                                              \
     "?init@" CLASS(T) "IEAAXPEAV?$basic_streambuf@" T "U?$char_traits@" T "@std@@@2@_N@Z", \
     "?narrow@" CLASS(T) "QEBAD" T "D@Z",                                                   \
     "?widen@" CLASS(T) "QEBA" T "D@Z"}
static const struct Names {
    const char *id, *ctor, *dtor, *init, *narrow, *widen;
} spellings[] = {SPELLINGS("D"), SPELLINGS("_W"), SPELLINGS("G")};
typedef struct {
    void **vtable;
    uint32_t refs;
    BYTE storage[68];
} Facet;
typedef struct {
    void *word;
    Facet *imp;
} Locale;
static volatile int stage;
static Locale *(__cdecl *imbue)(void *, Locale *, const Locale *);
static void *stream;
static Facet *active;
static Locale home;

static void release(Locale *obj) {
    Facet *imp = obj->imp;
    Facet *(__cdecl * decref)(Facet *) = imp->vtable[2];
    Facet *last = decref(imp);
    if (last) {
        void *(__cdecl * destroy)(void *, unsigned) = last->vtable[0];
        destroy(last, 1);
    }
    obj->imp = NULL;
}

static void *__cdecl observe(Facet *self, unsigned deleting) {
    if (self == active && deleting == 1 && self->refs == 0 && stage == 2)
        stage = 3;
    else
        stage = -3;
    return self;
}
static int restore(Facet *self) {
    if (stage != 0 || self != active || self->refs != 1)
        return 0;
    stage = 1;
    Locale replaced;
    if (imbue(stream, &replaced, &home) != &replaced || !replaced.imp)
        return 0;
    release(&replaced);
    if (stage != 1 || self->refs != 1)
        return 0;
    stage = 2;
    return 1;
}
static BYTE __cdecl widen_char(Facet *self, BYTE ch) {
    return ch == 'A' && restore(self) ? 'X' : 0;
}
static uint16_t __cdecl widen_wide(Facet *self, BYTE ch) {
    return ch == 'A' && restore(self) ? 0x3412 : 0;
}
static BYTE __cdecl narrow_char(Facet *self, BYTE ch, BYTE unused) {
    return ch == 'A' && unused == '-' && restore(self) ? 'Y' : 0;
}
static BYTE __cdecl narrow_wide(Facet *self, uint16_t ch, BYTE unused) {
    return ch == 0x3412 && unused == '-' && restore(self) ? 'Z' : 0;
}

static int probe(const WCHAR *name) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll);
    BIND(Locale *, make, "?empty@locale@std@@SA?AV12@XZ", Locale *);
    BIND(Facet *, construct, "??0facet@locale@std@@IEAA@_K@Z", Facet *, size_t);
    BIND(size_t, index, "??Bid@locale@std@@QEAA_KXZ", void *);
    BIND(void, install, "?_Addfac@_Locimp@locale@std@@AEAAXPEAVfacet@23@_K@Z", Facet *, Facet *, size_t);
    imbue = (void *)GetProcAddress(dll, "?imbue@ios_base@std@@QEAA?AVlocale@2@AEBV32@@Z");
    CHECK(imbue);
    for (unsigned i = 0; i < 3; i++) {
        const struct Names *n = &spellings[i];
        BIND(void *, ctor, n->ctor, void *);
        BIND(void, dtor, n->dtor, void *);
        BIND(void, init, n->init, void *, void *, BYTE);
        void *key = (void *)GetProcAddress(dll, n->id);
        CHECK(key && index(key) != 0);
        for (unsigned narrow = 0; narrow < 2; ++narrow) {
            Facet facet;
            Locale custom;
            void *table[15] = {0};
            BYTE raw[98];
            memset(raw, 0xbb, sizeof(raw));
            stream = raw + 1;
            CHECK(ctor(stream) == stream);
            init(stream, NULL, 0);
            CHECK(construct(&facet, 0) == &facet && facet.vtable);
            memcpy(table, facet.vtable, 3 * sizeof(void *));
            table[0] = observe;
            if (i == 0) {
                table[8] = widen_char;
                table[10] = narrow_char;
            } else {
                table[12] = widen_wide;
                table[14] = narrow_wide;
            }
            facet.vtable = table;
            CHECK(make(&custom) == &custom && custom.imp);
            install(custom.imp, &facet, index(key));
            CHECK(facet.refs == 1);
            CHECK(imbue(stream, &home, &custom) == &home && home.imp != custom.imp);
            release(&custom);
            active = &facet;
            stage = 0;
            if (i == 0 && !narrow) {
                BIND(BYTE, convert, n->widen, void *, BYTE);
                CHECK(convert(stream, 'A') == 'X');
            } else if (i == 0) {
                BIND(BYTE, convert, n->narrow, void *, BYTE, BYTE);
                CHECK(convert(stream, 'A', '-') == 'Y');
            } else if (!narrow) {
                BIND(uint16_t, convert, n->widen, void *, BYTE);
                CHECK(convert(stream, 'A') == 0x3412);
            } else {
                BIND(BYTE, convert, n->narrow, void *, uint16_t, BYTE);
                CHECK(convert(stream, 0x3412, '-') == 'Z');
            }
            CHECK(stage == 3 && facet.refs == 0);
            release(&home);
            dtor(stream);
            CHECK(raw[0] == 0xbb && raw[97] == 0xbb);
        }
    }
    CHECK(FreeLibrary(dll));
    return 0;
}
int main(void) {
    CHECK(probe(L"msvcp140.dll") == 0);
    CHECK(probe(L"msvcp_win.dll") == 0);
    puts("PASS msvcp_facet_lifetime");
    return 0;
}
