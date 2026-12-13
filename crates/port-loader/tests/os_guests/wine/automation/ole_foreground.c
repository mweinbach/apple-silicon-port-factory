// IForegroundTransfer dispatch remains local to this synthetic COM object.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
static const GUID transfer_iid = {0x145, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static IForegroundTransfer proxy;
static ULONG references = 1, transfers, queries;
static BOOL available;
static ULONG WINAPI add(IForegroundTransfer *p) {
    return p == &proxy ? ++references : 0;
}
static ULONG WINAPI drop(IForegroundTransfer *p) {
    return p == &proxy ? --references : 0;
}
static HRESULT WINAPI allow(IForegroundTransfer *p, void *reserved) {
    if (p != &proxy || reserved || references != 2)
        return E_INVALIDARG;
    return ++transfers == 1 ? E_ACCESSDENIED : S_OK;
}
static HRESULT WINAPI query(IUnknown *p, REFIID id, void **out) {
    *out = NULL;
    queries++;
    if (!available || !p || memcmp(id, &transfer_iid, 16))
        return E_NOINTERFACE;
    add(&proxy);
    *out = &proxy;
    return S_OK;
}
static IUnknownVtbl base = {query, NULL, NULL};
static IForegroundTransferVtbl methods = {NULL, add, drop, allow};
int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole);
    __typeof__(&CoAllowSetForegroundWindow) grant = (void *)GetProcAddress(ole, "CoAllowSetForegroundWindow");
    CHECK(grant);
    proxy.lpVtbl = &methods;
    IUnknown input = {&base};
    CHECK(grant(&input, &proxy) == E_INVALIDARG && !queries);
    CHECK(grant(&input, NULL) == E_NOINTERFACE && queries == 1);
    available = TRUE;
    CHECK(grant(&input, NULL) == E_ACCESSDENIED && references == 1 && transfers == 1);
    CHECK(grant(&input, NULL) == S_OK && references == 1 && transfers == 2);
    puts("PASS ole_foreground");
    return 0;
}
