// The last stream reference to the selected num_put can be replaced
// from a reentrant do_put. Release its temporary getloc() after return.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R, F, N, ...)                                       \
    R(__cdecl *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F != NULL)
#define BUF "?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
#define OST "?$basic_ostream@DU?$char_traits@D@std@@@std@@"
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
typedef struct {
    BYTE failed;
    void *buf;
} Output;
static void *streambuf;
static Output *__cdecl put_long(Facet *self, Output *out, const Output *first, void *ios, BYTE fill,
                                LONG value) {
    if (!out || !first || first->failed || first->buf != streambuf || ios != stream || fill != ' ' ||
        value != -1234 || !restore(self))
        return NULL;
    out->failed = 0;
    out->buf = first->buf;
    return out;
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
    BIND(void *, buffer_ctor, "??0" BUF "IEAA@XZ", void *);
    BIND(void, buffer_dtor, "??1" BUF "UEAA@XZ", void *);
    BIND(void *, ctor, "??0" OST "QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N@Z", void *, void *,
         BYTE, int);
    BIND(void, dtor, "??_D" OST "QEAAXXZ", void *);
    BIND(void *, write_long, "??6" OST "QEAAAEAV01@J@Z", void *, LONG);
    void *key = (void *)GetProcAddress(
        dll, "?id@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A");
    CHECK(key && index(key) != 0);
    BYTE raw[114], buffer[106];
    memset(raw, 0xb5, sizeof raw);
    memset(buffer, 0x71, sizeof buffer);
    streambuf = buffer + 1;
    CHECK(buffer_ctor(streambuf) == streambuf && ctor(raw + 1, streambuf, 0, 1) == raw + 1);
    stream = raw + 17;
    void *table[14] = {0};
    Facet facet;
    Locale custom;
    CHECK(construct(&facet, 0) == &facet && facet.vtable);
    memcpy(table, facet.vtable, 3 * sizeof(void *));
    table[0] = observe;
    table[9] = put_long;
    facet.vtable = table;
    CHECK(make(&custom) == &custom && custom.imp);
    install(custom.imp, &facet, index(key));
    CHECK(facet.refs == 1);
    CHECK(imbue(stream, &home, &custom) == &home && home.imp != custom.imp);
    release(&custom);
    active = &facet;
    stage = 0;
    CHECK(write_long(raw + 1, -1234) == raw + 1);
    CHECK(stage == 3 && facet.refs == 0);
    release(&home);
    dtor(raw + 1);
    buffer_dtor(streambuf);
    CHECK(raw[0] == 0xb5 && raw[113] == 0xb5 && buffer[0] == 0x71 && buffer[105] == 0x71);
    return 0;
}
int main(void) {
    CHECK(probe(L"msvcp140.dll") == 0);
    CHECK(probe(L"msvcp_win.dll") == 0);
    puts("PASS msvcp_num_lifetime");
    return 0;
}
