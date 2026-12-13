// An actual guest facet's deleting destructor observes ios_base::copyfmt.
// Erase sees the old iword. The facet runs with old formatting but no words.
// The copied callback sees the source's formatting with the original mask.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R, F, N, ...)                                       \
    R(__cdecl *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F != NULL)

typedef struct {
    void **vtable;
    unsigned refs;
    unsigned pad;
} Facet;
typedef struct {
    void *unused;
    Facet *imp;
} Locale;
typedef void(__cdecl *Callback)(int, void *, int);
static int(__cdecl *flags)(void *);
static int64_t(__cdecl *prec)(void *);
static int(__cdecl *mask)(void *);
static LONG *(__cdecl *word)(void *, int);
static void *target;
static Facet *attached;
static volatile int progress;

static void release(Locale *loc) {
    Facet *(__cdecl * decref)(Facet *) = loc->imp->vtable[2];
    Facet *last = decref(loc->imp);
    if (last) {
        void *(__cdecl * destroy)(void *, unsigned) = last->vtable[0];
        destroy(last, 1);
    }
    loc->imp = NULL;
}

static void __cdecl event(int what, void *stream, int key) {
    if (!target)
        return;
    if (target != stream || mask(stream) != 0) {
        progress = -1;
    } else if (what == 0 && progress == 0 && key == 18 && flags(stream) == 0x400 && prec(stream) == 17 &&
               *word(stream, 9) == -1) {
        progress = 1;
    } else if (what == 2 && progress == 2 && key == 20 && flags(stream) == 0x800 && prec(stream) == 31 &&
               *word(stream, 9) == 45) {
        progress = 3;
    } else {
        progress = -2;
    }
}

static void *__cdecl observe(Facet *self, unsigned deleting) {
    void *arr;
    memcpy(&arr, (const BYTE *)target + 0x30, sizeof(arr));
    if (progress == 1 && self == attached && deleting == 1 && self->refs == 0 && flags(target) == 0x400 &&
        prec(target) == 17 && mask(target) == 0 && !arr) {
        progress = 2;
    } else {
        progress = -3;
    }
    return self;
}

static int probe(const WCHAR *name) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    BIND(void *, ctor, "??0ios_base@std@@IEAA@XZ", void *);
    BIND(void, init, "?_Init@ios_base@std@@IEAAXXZ", void *);
    BIND(void, dtor, "??1ios_base@std@@UEAA@XZ", void *);
    BIND(int, setflags, "?flags@ios_base@std@@QEAAHH@Z", void *, int);
    BIND(int64_t, setprec, "?precision@ios_base@std@@QEAA_J_J@Z", void *, int64_t);
    BIND(void, setmask, "?exceptions@ios_base@std@@QEAAXH@Z", void *, int);
    BIND(void, reg, "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z", void *, Callback,
         int);
    BIND(void *, copyfmt, "?copyfmt@ios_base@std@@QEAAAEAV12@AEBV12@@Z", void *, void *);
    BIND(Locale *, imbue, "?imbue@ios_base@std@@QEAA?AVlocale@2@AEBV32@@Z", void *, Locale *, const Locale *);
    BIND(Locale *, make, "?empty@locale@std@@SA?AV12@XZ", Locale *);
    BIND(Facet *, construct, "??0facet@locale@std@@IEAA@_K@Z", Facet *, size_t);
    BIND(void, install, "?_Addfac@_Locimp@locale@std@@AEAAXPEAVfacet@23@_K@Z", Facet *, Facet *, size_t);
    flags = (void *)GetProcAddress(dll, "?flags@ios_base@std@@QEBAHXZ");
    prec = (void *)GetProcAddress(dll, "?precision@ios_base@std@@QEBA_JXZ");
    mask = (void *)GetProcAddress(dll, "?exceptions@ios_base@std@@QEBAHXZ");
    word = (void *)GetProcAddress(dll, "?iword@ios_base@std@@QEAAAEAJH@Z");
    CHECK(flags && prec && mask && word);
    BYTE a[74], b[74];
    memset(a, 0xa5, sizeof(a));
    memset(b, 0x5a, sizeof(b));
    void *dst = &a[1], *src = &b[1];
    CHECK(ctor(dst) == dst && ctor(src) == src);
    init(dst);
    init(src);
    setflags(dst, 0x400);
    setflags(src, 0x800);
    setprec(dst, 17);
    setprec(src, 31);
    setmask(src, 4);
    *word(dst, 9) = -1;
    *word(src, 9) = 45;
    Facet facet;
    Locale custom, old;
    void *slots[3];
    CHECK(construct(&facet, 0) == &facet && facet.vtable);
    memcpy(slots, facet.vtable, sizeof(slots));
    slots[0] = observe;
    facet.vtable = slots;
    CHECK(make(&custom) == &custom && custom.imp);
    install(custom.imp, &facet, 4);
    CHECK(facet.refs == 1);
    CHECK(imbue(dst, &old, &custom) == &old);
    release(&old);
    release(&custom);
    reg(dst, event, 18);
    reg(src, event, 20);
    target = dst;
    attached = &facet;
    progress = 0;
    CHECK(copyfmt(dst, dst) == dst && progress == 0);
    CHECK(copyfmt(dst, src) == dst && progress == 3);
    CHECK(mask(dst) == 4 && word(dst, 9) != word(src, 9));
    target = NULL;
    attached = NULL;
    dtor(src);
    CHECK(*word(dst, 9) == 45);
    dtor(dst);
    CHECK(a[0] == 0xa5 && a[73] == 0xa5 && b[0] == 0x5a && b[73] == 0x5a);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(probe(L"msvcp140.dll") == 0);
    CHECK(probe(L"msvcp_win.dll") == 0);
    puts("PASS msvcp_copyfmt");
    return 0;
}
