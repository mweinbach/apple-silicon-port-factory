// Verify the actual ctype virtual used by basic_ios::init on both Win64 DLLs.
// An installed facet widens space differently for each character type.
#undef _WIN32_WINNT
#include "check.h"
#define CLASS(T) "?$basic_ios@" T "U?$char_traits@" T "@std@@@std@@"
#define BIND(R, F, N, ...)                                       \
    R(__cdecl *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F != NULL)
#define NAMES(T)                                                                                 \
    {"?id@?$ctype@" T "@std@@2V0locale@2@A", "??0" CLASS(T) "IEAA@XZ", "??1" CLASS(T) "UEAA@XZ", \
     "?init@" CLASS(T) "IEAAXPEAV?$basic_streambuf@" T "U?$char_traits@" T "@std@@@2@_N@Z",      \
     "?fill@" CLASS(T) "QEBA" T "XZ"}
static const struct names {
    const char *id, *ctor, *dtor, *init, *fill;
} classes[3] = {NAMES("D"), NAMES("G"), NAMES("_W")};
typedef struct {
    void **vtable;
    uint32_t refs;
    unsigned kind;
    unsigned char storage[64];
} Facet;
typedef struct {
    void *reserved;
    Facet *imp;
} Locale;
static volatile int calls[3];
static unsigned char __cdecl widen_char(Facet *this, unsigned char ch) {
    if (this->kind != 0 || ch != ' ')
        return 0;
    calls[0]++;
    return '#';
}
static unsigned short __cdecl widen_wide(Facet *this, unsigned char ch) {
    if ((this->kind != 1 && this->kind != 2) || ch != ' ')
        return 0;
    calls[this->kind]++;
    return (unsigned short)(0x2000 + this->kind);
}
// Equivalent of the inline locale destructor. The final reference owns the
// _Locimp and must release its facet references, including the guest vtables.
static void release_locale(Locale *obj) {
    Facet *imp = obj->imp;
    Facet *(__cdecl * release)(Facet *) = imp->vtable[2];
    Facet *last = release(imp);
    if (last) {
        void *(__cdecl * destroy)(void *, unsigned) = last->vtable[0];
        destroy(last, 1);
    }
    obj->imp = NULL;
}
static int probe(const WCHAR *name) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    BIND(Locale *, make, "?empty@locale@std@@SA?AV12@XZ", Locale *);
    BIND(Locale *, set_global, "?global@locale@std@@SA?AV12@AEBV12@@Z", Locale *, const Locale *);
    BIND(Facet *, construct, "??0facet@locale@std@@IEAA@_K@Z", Facet *, size_t);
    BIND(void, destroy, "??1facet@locale@std@@MEAA@XZ", Facet *);
    BIND(size_t, index, "??Bid@locale@std@@QEAA_KXZ", void *);
    BIND(void, install, "?_Addfac@_Locimp@locale@std@@AEAAXPEAVfacet@23@_K@Z", Facet *, Facet *, size_t);
    BIND(int, state, "?rdstate@ios_base@std@@QEBAHXZ", void *);
    Locale custom, original, restored;
    Facet facets[3];
    void *tables[3][15] = {{0}};
    CHECK(make(&custom) == &custom && custom.imp);
    for (unsigned i = 0; i < 3; i++) {
        calls[i] = 0;
        Facet *facet = &facets[i];
        CHECK(construct(facet, 1) == facet && facet->vtable);
        memcpy(tables[i], facet->vtable, 3 * sizeof(void *));
        if (i == 0)
            tables[i][8] = widen_char;
        else
            tables[i][12] = widen_wide;
        facet->kind = i;
        facet->vtable = tables[i];
        void *key = (void *)GetProcAddress(dll, classes[i].id);
        CHECK(key != NULL && index(key) != 0);
        install(custom.imp, facet, index(key));
        CHECK(facet->refs == 2);
    }
    CHECK(set_global(&original, &custom) == &original && original.imp != custom.imp);
    for (unsigned i = 0; i < 3; i++) {
        const struct names *n = &classes[i];
        BIND(void *, ctor, n->ctor, void *);
        BIND(void, dtor, n->dtor, void *);
        BIND(void, init, n->init, void *, void *, unsigned char);
        BYTE raw[98];
        memset(raw, 0xec, sizeof(raw));
        void *ios = raw + 1;
        CHECK(ctor(ios) == ios);
        init(ios, NULL, 0);
        CHECK(state(ios) == 4);
        if (i == 0) {
            BIND(unsigned char, get, n->fill, void *);
            CHECK(get(ios) == '#');
        } else {
            BIND(unsigned short, get, n->fill, void *);
            CHECK(get(ios) == 0x2000 + i);
        }
        CHECK(calls[i] == 1);
        dtor(ios);
        CHECK(raw[0] == 0xec && raw[97] == 0xec);
    }
    CHECK(set_global(&restored, &original) == &restored && restored.imp == custom.imp);
    release_locale(&original);
    release_locale(&restored);
    release_locale(&custom);
    for (unsigned i = 0; i < 3; i++) {
        CHECK(facets[i].refs == 1 && calls[i] == 1);
        destroy(&facets[i]);
    }
    CHECK(FreeLibrary(dll));
    return 0;
}
int main(void) {
    CHECK(probe(L"msvcp140.dll") == 0);
    CHECK(probe(L"msvcp_win.dll") == 0);
    puts("PASS msvcp_ios_facet");
    return 0;
}
