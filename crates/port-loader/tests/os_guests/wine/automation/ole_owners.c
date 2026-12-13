// Verify Win64 STGMEDIUM ownership through a guest IUnknown whose Release
// callback checks both publication order and independent IStream lifetimes.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <ole2.h>
#define BIND(mod, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(mod, #symbol); \
    CHECK(symbol != NULL)

static const IID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
struct Owner {
    IUnknown iface;
    LONG refs;
    STGMEDIUM *watch;
    IStream *observer;
    ULONG expected_count;
    IStream *expected_value;
    IUnknown *expected_owner;
    LONG checks;
};
static ULONG WINAPI add(IUnknown *self) {
    return InterlockedIncrement(&((struct Owner *)self)->refs);
}
static ULONG WINAPI release(IUnknown *self) {
    struct Owner *o = (struct Owner *)self;
    if (o->watch) {
        STGMEDIUM *m = o->watch;
        o->watch = NULL;
        int valid = m->tymed == (o->expected_value ? TYMED_ISTREAM : TYMED_NULL) &&
                    m->pstm == o->expected_value && m->pUnkForRelease == o->expected_owner;
        if (o->observer && IStream_Release(o->observer) != o->expected_count)
            valid = 0;
        o->observer = NULL;
        o->checks += valid ? 1 : -100;
    }
    return InterlockedDecrement(&o->refs);
}
static HRESULT WINAPI query(IUnknown *self, REFIID iid, void **out) {
    if (memcmp(iid, &unknown, sizeof(*iid))) {
        *out = NULL;
        return E_NOINTERFACE;
    }
    *out = self;
    add(self);
    return S_OK;
}
static IUnknownVtbl table = {query, add, release};

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    BIND(ole, HRESULT, CreateStreamOnHGlobal, HGLOBAL, BOOL, IStream **);
    BIND(ole, void, ReleaseStgMedium, STGMEDIUM *);
    BIND(ole, ULONG, STGMEDIUM_UserSize, ULONG *, ULONG, STGMEDIUM *);
    BIND(ole, BYTE *, STGMEDIUM_UserMarshal, ULONG *, BYTE *, STGMEDIUM *);
    BIND(ole, BYTE *, STGMEDIUM_UserUnmarshal, ULONG *, BYTE *, STGMEDIUM *);
    BIND(ole, void, STGMEDIUM_UserFree, ULONG *, STGMEDIUM *);
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);

    struct Owner owner = {.iface = {&table}, .refs = 1};
    struct Owner previous = {.iface = {&table}, .refs = 1};
    IStream *stream = NULL, *old = NULL;
    CHECK(CreateStreamOnHGlobal(NULL, TRUE, &stream) == S_OK);
    CHECK(CreateStreamOnHGlobal(NULL, TRUE, &old) == S_OK);
    STGMEDIUM src = {0}, dst = {0};
    src.tymed = TYMED_ISTREAM;
    src.pstm = stream;
    src.pUnkForRelease = &owner.iface;
    dst.tymed = TYMED_ISTREAM;
    dst.pstm = old;
    dst.pUnkForRelease = &previous.iface;
    ULONG flags[8] = {MSHCTX_INPROC};
    DWORD words[44];
    memset(words, 0xcc, sizeof(words));
    BYTE *wire = (BYTE *)words;
    CHECK(STGMEDIUM_UserSize(flags, 1, &src) == 168);
    CHECK(STGMEDIUM_UserMarshal(flags, wire + 1, &src) == wire + 168);
    CHECK(words[0] == 0xcccccccc && words[1] == TYMED_ISTREAM && words[2] && words[3]);
    CHECK(words[4] == 68 && words[5] == 68 && words[6] == 0x574f454d);
    CHECK(words[23] == 68 && words[24] == 68 && words[25] == 0x574f454d);
    CHECK(words[42] == 0xcccccccc && owner.refs == 2);

    owner.watch = &src;
    owner.observer = stream;
    owner.expected_count = 1;
    CHECK(IStream_AddRef(stream) == 3);
    STGMEDIUM_UserFree(flags, &src);
    CHECK(owner.refs == 1 && owner.checks == 1);
    previous.watch = &dst;
    previous.observer = old;
    previous.expected_owner = &owner.iface;
    previous.expected_value = stream;
    CHECK(IStream_AddRef(old) == 2);
    CHECK(STGMEDIUM_UserUnmarshal(flags, wire + 1, &dst) == wire + 168);
    CHECK(previous.refs == 0 && previous.checks == 1);
    CHECK(dst.pstm == stream && dst.pUnkForRelease == &owner.iface && owner.refs == 1);
    owner.watch = &dst;
    owner.observer = stream;
    owner.expected_count = 0;
    CHECK(IStream_AddRef(stream) == 2);
    ReleaseStgMedium(&dst);
    CHECK(owner.refs == 0 && owner.checks == 2);

    struct Owner empty = {.iface = {&table}, .refs = 1};
    src.pUnkForRelease = &empty.iface;
    CHECK(STGMEDIUM_UserSize(flags, 0, &src) == 84);
    CHECK(STGMEDIUM_UserMarshal(flags, wire, &src) == wire + 84);
    CHECK(words[0] == TYMED_NULL && words[1] && words[2] == 68);
    CHECK(STGMEDIUM_UserUnmarshal(flags, wire, &dst) == wire + 84);
    STGMEDIUM_UserFree(flags, &src);
    CHECK(empty.refs == 1 && dst.pUnkForRelease == &empty.iface);
    words[1] = 0;
    CHECK(STGMEDIUM_UserUnmarshal(flags, wire, &dst) == wire + 8);
    CHECK(empty.refs == 1 && dst.pUnkForRelease == &empty.iface);
    STGMEDIUM_UserFree(flags, &dst);
    CHECK(!empty.refs && !dst.pUnkForRelease);

    struct Owner borrowed = {.iface = {&table}, .refs = 1};
    HGLOBAL handle = GlobalAlloc(GMEM_MOVEABLE, 12);
    CHECK(handle);
    src.tymed = TYMED_HGLOBAL;
    src.hGlobal = handle;
    src.pUnkForRelease = &borrowed.iface;
    CHECK(STGMEDIUM_UserSize(flags, 0, &src) == 100);
    CHECK(STGMEDIUM_UserMarshal(flags, wire, &src) == wire + 100);
    CHECK(STGMEDIUM_UserUnmarshal(flags, wire, &dst) == wire + 100);
    CHECK(dst.hGlobal == handle && dst.pUnkForRelease == &borrowed.iface);
    STGMEDIUM_UserFree(flags, &dst);
    STGMEDIUM_UserFree(flags, &src);
    CHECK(!borrowed.refs && GlobalSize(handle) >= 12);
    CHECK(GlobalFree(handle) == NULL);

    CoUninitialize();
    CHECK(FreeLibrary(ole));
    puts("PASS ole_owners");
    return 0;
}
