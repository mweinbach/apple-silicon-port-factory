// IMallocSpy callbacks and the common OLE32/COMBASE task allocator.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#define LOAD(dll, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(dll, #name); \
    CHECK(p##name)

static const GUID spy_iid = {0x1d, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static volatile ULONG refs = 1, calls;
static volatile HRESULT reentrant;
static __typeof__(&CoRevokeMallocSpy) revoke_spy;
static HRESULT WINAPI qi(IMallocSpy *s, REFIID iid, void **out) {
    if (memcmp(iid, &spy_iid, sizeof(GUID)))
        return E_NOINTERFACE;
    *out = s;
    ++refs;
    return S_OK;
}
static ULONG WINAPI add(IMallocSpy *s) {
    (void)s;
    return ++refs;
}
static ULONG WINAPI release(IMallocSpy *s) {
    (void)s;
    return --refs;
}
static SIZE_T WINAPI before_alloc(IMallocSpy *s, SIZE_T size) {
    (void)s;
    calls |= 1u << 3;
    return size == 13 ? 0 : size + 16;
}
static void *WINAPI after_alloc(IMallocSpy *s, void *p) {
    (void)s;
    calls |= 1u << 4;
    return p ? (BYTE *)p + 16 : NULL;
}
static void *WINAPI before_free(IMallocSpy *s, void *p, BOOL tracked) {
    (void)s;
    calls |= 1u << 5;
    if (tracked)
        reentrant = revoke_spy();
    return tracked ? (BYTE *)p - 16 : p;
}
static void WINAPI after_free(IMallocSpy *s, BOOL tracked) {
    (void)s;
    calls |= 1u << 6;
    if (!tracked)
        calls |= 1u << 15;
}
static SIZE_T WINAPI before_resize(IMallocSpy *s, void *p, SIZE_T size, void **actual, BOOL tracked) {
    (void)s;
    calls |= 1u << 7;
    *actual = tracked ? (BYTE *)p - 16 : p;
    return size == 13 ? 0 : size + 16;
}
static void *WINAPI after_resize(IMallocSpy *s, void *p, BOOL tracked) {
    (void)s;
    if (tracked)
        calls |= 1u << 8;
    return p ? (BYTE *)p + 16 : NULL;
}
static void *WINAPI before_size(IMallocSpy *s, void *p, BOOL tracked) {
    (void)s;
    calls |= 1u << 9;
    return tracked ? (BYTE *)p - 16 : p;
}
static SIZE_T WINAPI after_size(IMallocSpy *s, SIZE_T n, BOOL tracked) {
    (void)s;
    calls |= 1u << 10;
    return tracked ? n - 16 : n;
}
static void *WINAPI before_did(IMallocSpy *s, void *p, BOOL tracked) {
    (void)s;
    calls |= 1u << 11;
    return tracked ? (BYTE *)p - 16 : p;
}
static int WINAPI after_did(IMallocSpy *s, void *p, BOOL tracked, int actual) {
    (void)s;
    (void)p;
    if (tracked)
        calls |= 1u << 12;
    return actual;
}
static void WINAPI before_min(IMallocSpy *s) {
    (void)s;
    calls |= 1u << 13;
}
static void WINAPI after_min(IMallocSpy *s) {
    (void)s;
    calls |= 1u << 14;
}
static IMallocSpyVtbl vtable = {qi,          add,        release,       before_alloc, after_alloc,
                                before_free, after_free, before_resize, after_resize, before_size,
                                after_size,  before_did, after_did,     before_min,   after_min};

int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll"), com = LoadLibraryA("combase.dll");
    CHECK(ole && com);
    LOAD(ole, CoGetMalloc);
    LOAD(ole, CoTaskMemFree);
    LOAD(com, CoTaskMemAlloc);
    LOAD(com, CoTaskMemRealloc);
    LOAD(com, CoRegisterMallocSpy);
    LOAD(ole, CoRevokeMallocSpy);
    __typeof__(&CoRegisterMallocSpy) register_ole = (void *)GetProcAddress(ole, "CoRegisterMallocSpy");
    __typeof__(&CoRevokeMallocSpy) revoke_com = (void *)GetProcAddress(com, "CoRevokeMallocSpy");
    CHECK(register_ole && revoke_com);
    revoke_spy = pCoRevokeMallocSpy;

    IMallocSpy spy = {&vtable};
    IMalloc *heap = NULL;
    void *old = pCoTaskMemAlloc(7);
    CHECK(old);
    CHECK(pCoRevokeMallocSpy() == CO_E_OBJNOTREG);
    CHECK(pCoRegisterMallocSpy(NULL) == E_INVALIDARG);
    CHECK(pCoRegisterMallocSpy(&spy) == S_OK && refs == 2);
    CHECK(register_ole(&spy) == CO_E_OBJISREG);
    CHECK(pCoGetMalloc(MEMCTX_TASK, &heap) == S_OK && heap);
    IMalloc_Free(heap, NULL);
    CHECK(!calls && IMalloc_DidAlloc(heap, NULL) == -1);
    CHECK(IMalloc_GetSize(heap, old) == 7);
    pCoTaskMemFree(old);
    CHECK(!pCoTaskMemAlloc(13));
    BYTE *p = pCoTaskMemAlloc(24);
    CHECK(p && IMalloc_GetSize(heap, p) == 24 && IMalloc_DidAlloc(heap, p) == 1);
    p[0] = 0xca;
    p[23] = 0x57;
    CHECK(!pCoTaskMemRealloc(p, 13));
    CHECK(IMalloc_GetSize(heap, p) == 24 && p[0] == 0xca && p[23] == 0x57);
    CHECK(pCoRevokeMallocSpy() == E_ACCESSDENIED);
    p = IMalloc_Realloc(heap, p, 61);
    CHECK(p && IMalloc_GetSize(heap, p) == 61 && p[0] == 0xca && p[23] == 0x57);
    p[60] = 0x82;
    IMalloc_HeapMinimize(heap);
    IMalloc_Free(heap, p);
    CHECK(calls == 0xfff8 && refs == 1 && reentrant == E_ACCESSDENIED);
    CHECK(pCoRevokeMallocSpy() == CO_E_OBJNOTREG);
    CHECK(register_ole(&spy) == S_OK);
    CHECK(revoke_com() == S_OK && refs == 1);
    IMalloc_Release(heap);
    puts("PASS ole_spy");
    return 0;
}
