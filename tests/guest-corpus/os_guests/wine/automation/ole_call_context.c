// Guest-owned, test-only COM interfaces. These callbacks only verify call
// shape, argument order, HRESULT propagation and reference lifetime.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#define LOAD(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

static const GUID iid_srv = {0x13e, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID iid_cli = {0x13d, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static ULONG server_refs = 1, client_refs = 1, sequence;
static HRESULT WINAPI server_qi(IServerSecurity *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &iid_srv, sizeof *iid))
        return E_NOINTERFACE;
    ++server_refs;
    *out = self;
    return S_OK;
}
static ULONG WINAPI server_add(IServerSecurity *self) {
    (void)self;
    return ++server_refs;
}
static ULONG WINAPI server_drop(IServerSecurity *self) {
    (void)self;
    return --server_refs;
}
static HRESULT WINAPI server_read(IServerSecurity *self, DWORD *a, DWORD *b, OLECHAR **c, DWORD *d, DWORD *e,
                                  void **f, DWORD *g) {
    if (server_refs != 2 || !a || b || c || d || e || !f || !g)
        return E_INVALIDARG;
    *a = 19;
    *f = self;
    *g = 0x89abcdef;
    sequence = 1;
    return S_FALSE;
}
static HRESULT WINAPI server_four(IServerSecurity *self) {
    (void)self;
    if (sequence != 1 || server_refs != 2)
        return E_INVALIDARG;
    sequence = 2;
    return E_ABORT;
}
static HRESULT WINAPI server_five(IServerSecurity *self) {
    (void)self;
    if (sequence != 2 || server_refs != 2)
        return E_INVALIDARG;
    sequence = 3;
    return S_FALSE;
}
static BOOL WINAPI server_six(IServerSecurity *self) {
    (void)self;
    return FALSE;
}
static IServerSecurityVtbl server_table = {server_qi,   server_add,  server_drop, server_read,
                                           server_four, server_five, server_six};
static HRESULT WINAPI client_qi(IClientSecurity *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &iid_cli, sizeof *iid))
        return E_NOINTERFACE;
    ++client_refs;
    *out = self;
    return S_OK;
}
static ULONG WINAPI client_add(IClientSecurity *self) {
    (void)self;
    return ++client_refs;
}
static ULONG WINAPI client_drop(IClientSecurity *self) {
    (void)self;
    return --client_refs;
}
static HRESULT WINAPI client_read(IClientSecurity *self, IUnknown *p, DWORD *a, DWORD *b, OLECHAR **c,
                                  DWORD *d, DWORD *e, void **f, DWORD *g) {
    if (client_refs != 2 || p != (IUnknown *)self || !a || !b || c || !d || !e || !f || !g)
        return E_INVALIDARG;
    *a = 1;
    *b = 2;
    *d = 4;
    *e = 5;
    *f = self;
    *g = 0x89abcdef;
    return S_OK;
}
static HRESULT WINAPI client_write(IClientSecurity *self, IUnknown *p, DWORD a, DWORD b, OLECHAR *c, DWORD d,
                                   DWORD e, void *f, DWORD g) {
    if (client_refs != 2 || p != (IUnknown *)self || a != 1 || b != 2 || c || d != 4 || e != 5 || f != self ||
        g != 0x89abcdef)
        return E_INVALIDARG;
    return S_FALSE;
}
static HRESULT WINAPI client_copy(IClientSecurity *self, IUnknown *src, IUnknown **out) {
    if (client_refs != 2 || src != (IUnknown *)self || !out)
        return E_INVALIDARG;
    *out = NULL;
    return E_ABORT;
}
static IClientSecurityVtbl client_table = {client_qi,   client_add,   client_drop,
                                           client_read, client_write, client_copy};

int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll"), base = LoadLibraryA("combase.dll");
    CHECK(ole && base);
    LOAD(ole, CoSwitchCallContext);
    LOAD(base, CoQueryClientBlanket);
    LOAD(ole, CoImpersonateClient);
    LOAD(base, CoRevertToSelf);
    LOAD(base, CoQueryProxyBlanket);
    LOAD(ole, CoSetProxyBlanket);
    LOAD(ole, CoCopyProxy);
    IServerSecurity server = {&server_table};
    IClientSecurity client = {&client_table};
    IUnknown *prior = (IUnknown *)1;
    CHECK(pCoImpersonateClient() == RPC_E_CALL_COMPLETE);
    CHECK(pCoSwitchCallContext((IUnknown *)&server, &prior) == S_OK && !prior);
    DWORD a = 0, b = 0, d = 0, e = 0, g = 0;
    void *f = NULL;
    CHECK(pCoQueryClientBlanket(&a, NULL, NULL, NULL, NULL, &f, &g) == S_FALSE);
    CHECK(a == 19 && f == &server && g == 0x89abcdef && server_refs == 1);
    CHECK(pCoImpersonateClient() == E_ABORT && server_refs == 1);
    CHECK(pCoRevertToSelf() == S_FALSE && server_refs == 1 && sequence == 3);
    CHECK(pCoSwitchCallContext(NULL, &prior) == S_OK && prior == (IUnknown *)&server);
    CHECK(pCoRevertToSelf() == RPC_E_CALL_COMPLETE);
    CHECK(pCoQueryProxyBlanket((IUnknown *)&client, &a, &b, NULL, &d, &e, &f, &g) == S_OK);
    CHECK(client_refs == 1 && f == &client && g == 0x89abcdef);
    CHECK(pCoSetProxyBlanket((IUnknown *)&client, a, b, NULL, d, e, f, g) == S_FALSE && client_refs == 1);
    CHECK(pCoCopyProxy((IUnknown *)&client, &prior) == E_ABORT && !prior && client_refs == 1);
    puts("PASS ole_call_context");
    return 0;
}
