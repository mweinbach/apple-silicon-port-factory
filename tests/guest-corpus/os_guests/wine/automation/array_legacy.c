// Exercise the fourth IID argument and three legacy Automation ordinals.
// The requested interface lives at a different address from IUnknown.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <ole2.h>
#include <oleauto.h>

#define BIND(mod, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(mod, #symbol); \
    CHECK(symbol != NULL)
#define ORD(symbol, ordinal) CHECK((void *)symbol == (void *)GetProcAddress(aut, MAKEINTRESOURCEA(ordinal)))

static const IID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID requested = {0x15e782ab, 0x8276, 0x4c1d, {0xaa, 0xd0, 0x54, 0xb2, 0xe9, 0xf1, 0x4c, 0x23}};
static IUnknown primary, secondary;
static volatile LONG refs = 1;
static volatile ULONG queried, lock_errors;
static SAFEARRAY *volatile active;
static HRESULT(WINAPI *destroy)(SAFEARRAY *);

static ULONG WINAPI add_ref(IUnknown *self) {
    (void)self;
    return InterlockedIncrement(&refs);
}
static ULONG WINAPI release(IUnknown *self) {
    (void)self;
    return InterlockedDecrement(&refs);
}
static HRESULT WINAPI query(IUnknown *self, REFIID iid, void **out) {
    (void)self;
    if (active) {
        if (active->cLocks != 2 || destroy(active) != DISP_E_ARRAYISLOCKED)
            ++lock_errors;
    }
    if (!memcmp(iid, &unknown, sizeof(IID)))
        *out = &primary;
    else if (!memcmp(iid, &requested, sizeof(IID))) {
        ++queried;
        *out = &secondary;
    } else {
        *out = NULL;
        return E_NOINTERFACE;
    }
    add_ref(*out);
    return S_OK;
}
static IUnknownVtbl vt = {query, add_ref, release};
static IUnknown primary = {&vt}, secondary = {&vt};

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll"), aut = LoadLibraryW(L"oleaut32.dll");
    CHECK(ole && aut);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    BIND(aut, SAFEARRAY *, SafeArrayCreateVector, VARTYPE, LONG, ULONG);
    BIND(aut, HRESULT, SafeArrayLock, SAFEARRAY *);
    BIND(aut, HRESULT, SafeArrayUnlock, SAFEARRAY *);
    BIND(aut, HRESULT, SafeArrayGetIID, SAFEARRAY *, GUID *);
    BIND(aut, ULONG, LPSAFEARRAY_Size, ULONG *, ULONG, SAFEARRAY **, const IID *);
    BIND(aut, BYTE *, LPSAFEARRAY_Marshal, ULONG *, BYTE *, SAFEARRAY **, const IID *);
    BIND(aut, BYTE *, LPSAFEARRAY_Unmarshal, ULONG *, BYTE *, SAFEARRAY **, const IID *);
    ORD(LPSAFEARRAY_Size, 295);
    ORD(LPSAFEARRAY_Marshal, 296);
    ORD(LPSAFEARRAY_Unmarshal, 297);
    destroy = (void *)GetProcAddress(aut, "SafeArrayDestroy");
    CHECK(destroy && CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    DWORD flags[8] = {MSHCTX_INPROC};
    DWORD words[38];
    BYTE *wire = (BYTE *)words;
    memset(wire, 0xcc, sizeof(words));
    SAFEARRAY *src = NULL, *dest = NULL;
    CHECK(LPSAFEARRAY_Size(flags, 1, &src, NULL) == 8);
    CHECK(LPSAFEARRAY_Marshal(flags, wire + 1, &src, NULL) == wire + 8);
    CHECK(LPSAFEARRAY_Unmarshal(flags, wire + 1, &dest, NULL) == wire + 8 && !dest);

    src = SafeArrayCreateVector(VT_UI2, -42, 3);
    CHECK(src && src->pvData);
    const USHORT values[3] = {5, 257, 0xfeab};
    memcpy(src->pvData, values, sizeof(values));
    CHECK(LPSAFEARRAY_Size(flags, 1, &src, &requested) == 54);
    CHECK(LPSAFEARRAY_Marshal(flags, wire + 1, &src, &requested) == wire + 54);
    CHECK(LPSAFEARRAY_Unmarshal(flags, wire + 1, &dest, &requested) == wire + 54);
    CHECK(dest && dest->pvData != src->pvData && dest->rgsabound[0].lLbound == -42);
    CHECK(!memcmp(dest->pvData, values, sizeof(values)));
    CHECK(destroy(src) == S_OK && destroy(dest) == S_OK);

    src = SafeArrayCreateVector(VT_UNKNOWN, -3, 2);
    dest = NULL;
    CHECK(src && src->pvData && SafeArrayLock(src) == S_OK);
    ((IUnknown **)src->pvData)[0] = &primary;
    active = src;
    BYTE packed[18];
    memcpy(packed + 1, &requested, sizeof(IID));
    const IID *hint = (const IID *)(packed + 1);
    CHECK(LPSAFEARRAY_Size(flags, 1, &src, hint) == 148);
    CHECK(queried && !lock_errors && src->cLocks == 1 && refs == 1);
    queried = 0;
    CHECK(LPSAFEARRAY_Marshal(flags, wire + 1, &src, hint) == wire + 148);
    CHECK(queried && !lock_errors && src->cLocks == 1 && refs == 2);
    CHECK(words[0] == 0xcccccccc && words[5] == 1 && words[37] == 0xcccccccc);
    CHECK(!memcmp(wire + 36, &requested, sizeof(IID)));
    CHECK(!memcmp(wire + 84, &requested, sizeof(IID)));
    IID iid;
    CHECK(SafeArrayGetIID(src, &iid) == S_OK && !memcmp(&iid, &unknown, sizeof(IID)));
    active = NULL;
    CHECK(SafeArrayUnlock(src) == S_OK && destroy(src) == S_OK && refs == 1);
    queried = 0;
    CHECK(LPSAFEARRAY_Unmarshal(flags, wire + 1, &dest, hint) == wire + 148);
    CHECK(queried && dest && dest->cLocks == 0 && refs == 1);
    CHECK(SafeArrayGetIID(dest, &iid) == S_OK && !memcmp(&iid, &requested, sizeof(IID)));
    CHECK(((IUnknown **)dest->pvData)[0] == &secondary && !((IUnknown **)dest->pvData)[1]);
    CHECK(destroy(dest) == S_OK && !refs);
    CoUninitialize();
    CHECK(FreeLibrary(aut) && FreeLibrary(ole));
    puts("PASS array_legacy");
    return 0;
}
