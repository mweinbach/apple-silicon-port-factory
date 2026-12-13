// Exercise the decorated constructors through the PE export tables. The
// selected classes use global names in MSVCRT and std:: names in VC8–12.
#undef _WIN32_WINNT
#include "check.h"

typedef void *(__cdecl *DefaultCtor)(void *);
typedef void *(__cdecl *TextCtor)(void *, const char *const *);
typedef void *(__cdecl *Borrow)(void *, const char *const *, int);
typedef void *(__cdecl *FromOther)(void *, const void *);
typedef const char *(__cdecl *What)(const void *);
typedef void *(__cdecl *DeletingDtor)(void *, unsigned);
typedef const unsigned char *(__cdecl *TypeId)(void *);
typedef void *(__cdecl *Cast)(void *, int, const void *, const void *, int);
typedef void(__cdecl *Destroy)(void *);

static void *load_ptr(const void *p) {
    void *v;
    memcpy(&v, p, sizeof(v));
    return v;
}
static int ownership(const unsigned char *p) {
    int n;
    memcpy(&n, p + 16, sizeof(n));
    return n;
}

static int one(const WCHAR *dll, int global) {
    HMODULE crt = LoadLibraryW(dll);
    CHECK(crt);
#define CXX(a, b) ((void *)GetProcAddress(crt, global ? a : b))
    DefaultCtor bad_cast = CXX("??_Fbad_cast@@QEAAXXZ", "??_Fbad_cast@std@@QEAAXXZ");
    DefaultCtor bad_typeid = CXX("??_Fbad_typeid@@QEAAXXZ", "??_Fbad_typeid@std@@QEAAXXZ");
    DefaultCtor empty = CXX("??0exception@@QEAA@XZ", "??0exception@std@@QEAA@XZ");
    TextCtor construct = CXX("??0exception@@QEAA@AEBQEBD@Z", "??0exception@std@@QEAA@AEBQEBD@Z");
    Borrow borrow = CXX("??0exception@@QEAA@AEBQEBDH@Z", "??0exception@std@@QEAA@AEBQEBDH@Z");
    FromOther copy = CXX("??0exception@@QEAA@AEBV0@@Z", "??0exception@std@@QEAA@AEBV01@@Z");
    FromOther assign = CXX("??4exception@@QEAAAEAV0@AEBV0@@Z", "??4exception@std@@QEAAAEAV01@AEBV01@@Z");
    Destroy dtor = CXX("??1exception@@UEAA@XZ", "??1exception@std@@UEAA@XZ");
    void **vt = CXX("??_7exception@@6B@", "??_7exception@std@@6B@");
    void **badvt = CXX("??_7bad_cast@@6B@", "??_7bad_cast@std@@6B@");
    void **typevt = CXX("??_7bad_typeid@@6B@", "??_7bad_typeid@std@@6B@");
    What direct = CXX("?what@exception@@UEBAPEBDXZ", "?what@exception@std@@UEBAPEBDXZ");
    TypeId typeid_fn = (void *)GetProcAddress(crt, "__RTtypeid");
    Cast cast = (void *)GetProcAddress(crt, "__RTDynamicCast");
    CHECK(bad_cast && bad_typeid && empty && construct && borrow && copy && assign && dtor);
    CHECK(vt && badvt && typevt && direct && typeid_fn && cast);
    unsigned char storage[50], indirect[10];
    memset(storage, 0x7d, sizeof(storage));
    memset(indirect, 0x9c, sizeof(indirect));
    unsigned char *a = storage + 1, *b = storage + 25;
    const char *text = "borrowed";
    memcpy(indirect + 1, &text, sizeof(text));
    const char *const *message = (void *)(indirect + 1);
    CHECK(borrow(a, message, 1) == a && !ownership(a));
    CHECK(copy(b, a) == b && load_ptr(b + 8) == text && !ownership(b));
    CHECK(load_ptr(a) == vt && load_ptr(b) == vt);
    dtor(a);
    CHECK(construct(a, message) == a && ownership(a) == 1 && load_ptr(a + 8) != text);
    CHECK(assign(b, a) == b && ownership(b) == 1);
    CHECK(load_ptr(a + 8) != load_ptr(b + 8));
    CHECK(assign(b, b) == b);
    dtor(a);
    CHECK(!strcmp(direct(b), "borrowed"));
    CHECK(((DeletingDtor)vt[0])(b, 0) == b);
    CHECK(!ownership(b) && !load_ptr(b + 8));
    CHECK(empty(a) == a && !strcmp(((What)vt[1])(a), "Unknown exception"));
    const unsigned char *base = typeid_fn(a);
    CHECK(base && !strcmp((const char *)base + 16, global ? ".?AVexception@@" : ".?AVexception@std@@"));
    dtor(a);
    CHECK(bad_cast(a) == a && bad_typeid(b) == b);
    CHECK(load_ptr(a) == badvt && load_ptr(b) == typevt && badvt != typevt);
    CHECK(ownership(a) == 1 && ownership(b) == 1);
    CHECK(!strcmp(((What)badvt[1])(a), "bad cast"));
    CHECK(!strcmp(((What)typevt[1])(b), "bad typeid"));
    const unsigned char *derived = typeid_fn(a), *other = typeid_fn(b);
    CHECK(derived && other && derived != other);
    CHECK(!strcmp((const char *)derived + 16, global ? ".?AVbad_cast@@" : ".?AVbad_cast@std@@"));
    CHECK(cast(a, 0, base, derived, 0) == a && !cast(a, 0, base, other, 0));
    CHECK(((DeletingDtor)badvt[0])(a, 0) == a);
    CHECK(((DeletingDtor)typevt[0])(b, 0) == b);
    CHECK(storage[0] == 0x7d && storage[49] == 0x7d);
    CHECK(indirect[0] == 0x9c && indirect[9] == 0x9c);

    unsigned char data[82] = {0};
    unsigned char *x = data + 1, *y = data + 41;
    memcpy(x + 16, ".?AVtest1@@", 12);
    memcpy(y + 16, "??AVtest1@@", 12);
    What raw = (void *)GetProcAddress(crt, "?raw_name@type_info@@QEBAPEBDXZ");
    Destroy info_dtor = (void *)GetProcAddress(crt, "??1type_info@@UEAA@XZ");
    CHECK(raw && info_dtor && !strcmp(raw(x), ".?AVtest1@@"));
    const char *cached;
    if (global) {
        int(__cdecl * same)(void *, void *) = (void *)GetProcAddress(crt, "??8type_info@@QEBAHAEBV0@@Z");
        int(__cdecl * before)(void *, void *) =
            (void *)GetProcAddress(crt, "?before@type_info@@QEBAHAEBV1@@Z");
        What name = (void *)GetProcAddress(crt, "?name@type_info@@QEBAPEBDXZ");
        CHECK(same && before && name && same(x, y) == 1 && !before(x, y));
        y[24] = '2';
        CHECK(!same(x, y) && before(x, y) == 1);
        cached = name(x);
        CHECK(name(x) == cached);
    } else {
        unsigned char(__cdecl * same)(void *, void *) =
            (void *)GetProcAddress(crt, "??8type_info@@QEBA_NAEBV0@@Z");
        const char *(__cdecl * name)(void *, void *) =
            (void *)GetProcAddress(crt, "?name@type_info@@QEBAPEBDPEAU__type_info_node@@@Z");
        CHECK(same && name && same(x, y) == 1);
        cached = name(x, NULL);
        CHECK(name(x, NULL) == cached);
    }
    CHECK(cached && !strcmp(cached, "class test1") && load_ptr(x + 8) == cached);
    info_dtor(x);
    CHECK(!load_ptr(x + 8));
    CHECK(FreeLibrary(crt));
    return 0;
}
int main(void) {
    CHECK(!one(L"msvcrt.dll", 1));
    CHECK(!one(L"msvcr80.dll", 0));
    CHECK(!one(L"msvcr120.dll", 0));
    puts("PASS legacy_classes");
    return 0;
}
