// Win64 COM apartment identity, shutdown, initialize-spy callbacks and server suspension.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <ole2.h>
#include <roapi.h>

#define LOAD(dll, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(dll, #name); \
    CHECK(p##name)
// The loader synthesizes a per-DLL PE thunk. Test cross-DLL state instead of thunk equality.
#define BOTH(name)                                                             \
    LOAD(com, name);                                                           \
    __typeof__(&name) o##name = (__typeof__(&name))GetProcAddress(ole, #name); \
    CHECK(o##name)

static const GUID iid_spy = {0x34, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID iid_shutdown = {
    0xa2f05a09, 0x27a2, 0x42b5, {0xbc, 0x0e, 0xac, 0x16, 0x3e, 0xf4, 0x9d, 0x9b}};
static const GUID iid_factory = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID item_class = {0x304, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID local_class = {
    0x155b6287, 0xe14c, 0x4270, {0xb9, 0x43, 0x74, 0x9d, 0xd6, 0xb0, 0xac, 0x0c}};
static ULONG refs = 1;
static UINT64 closed;
static ULONG calls;
static ULONG events[12];
static HRESULT last_init;
static HRESULT WINAPI spy_qi(IInitializeSpy *s, REFIID iid, void **out) {
    if (memcmp(iid, &iid_spy, sizeof(GUID)))
        return E_NOINTERFACE;
    *out = s;
    ++refs;
    return S_OK;
}
static ULONG WINAPI spy_add(IInitializeSpy *s) {
    (void)s;
    return ++refs;
}
static ULONG WINAPI spy_release(IInitializeSpy *s) {
    (void)s;
    return --refs;
}
static void record(ULONG bits) {
    if (calls < 12)
        events[calls] = bits;
    ++calls;
}
static HRESULT WINAPI pre(IInitializeSpy *s, DWORD flags, DWORD count) {
    (void)s;
    record(0x30000 | (flags << 8) | count);
    return E_FAIL;
}
static HRESULT WINAPI post(IInitializeSpy *s, HRESULT hr, DWORD flags, DWORD count) {
    (void)s;
    record(0x40000 | (flags << 8) | count);
    last_init = hr;
    return hr;
}
static HRESULT WINAPI pre_exit(IInitializeSpy *s, DWORD count) {
    (void)s;
    record(0x50000 | count);
    return S_OK;
}
static HRESULT WINAPI post_exit(IInitializeSpy *s, DWORD count) {
    (void)s;
    record(0x60000 | count);
    return S_OK;
}
static HRESULT WINAPI shutdown_qi(IApartmentShutdown *s, REFIID iid, void **out) {
    if (memcmp(iid, &iid_shutdown, sizeof(GUID)))
        return E_NOINTERFACE;
    *out = s;
    ++refs;
    return S_OK;
}
static ULONG WINAPI shutdown_add(IApartmentShutdown *s) {
    (void)s;
    return ++refs;
}
static ULONG WINAPI shutdown_release(IApartmentShutdown *s) {
    (void)s;
    return --refs;
}
static void WINAPI on_exit(IApartmentShutdown *s, UINT64 id) {
    (void)s;
    closed = id;
}
static IInitializeSpyVtbl spy_vt = {spy_qi, spy_add, spy_release, pre, post, pre_exit, post_exit};
static IApartmentShutdownVtbl shutdown_vt = {shutdown_qi, shutdown_add, shutdown_release, on_exit};

int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll"), com = LoadLibraryA("combase.dll");
    CHECK(ole && com);
    LOAD(ole, OleInitialize);
    LOAD(ole, OleUninitialize);
    LOAD(ole, CoGetClassObject);
    LOAD(ole, CoRegisterClassObject);
    LOAD(ole, CoRevokeClassObject);
    LOAD(com, CoInitializeEx);
    LOAD(com, CoUninitialize);
    LOAD(com, RoGetApartmentIdentifier);
    LOAD(com, RoRegisterForApartmentShutdown);
    LOAD(com, RoUnregisterForApartmentShutdown);
    BOTH(CoRegisterInitializeSpy);
    BOTH(CoRevokeInitializeSpy);
    BOTH(CoSuspendClassObjects);
    BOTH(CoResumeClassObjects);

    IInitializeSpy spy = {&spy_vt};
    IApartmentShutdown observer = {&shutdown_vt};
    BYTE guard[10] = {0xa1, 0, 0, 0, 0, 0, 0, 0, 0, 0xb2};
    ULARGE_INTEGER cookie;
    CHECK(oCoRegisterInitializeSpy(NULL, &cookie) == E_INVALIDARG);
    CHECK(pCoRegisterInitializeSpy(&spy, (ULARGE_INTEGER *)(guard + 1)) == S_OK);
    CHECK(refs == 2 && guard[0] == 0xa1 && guard[9] == 0xb2);
    memcpy(&cookie, guard + 1, sizeof(cookie));
    CHECK(cookie.HighPart == GetCurrentThreadId());
    CHECK(pOleInitialize(NULL) == S_OK);
    CHECK(calls == 2 && events[0] == 0x30200 && events[1] == 0x40201 && last_init == S_OK);
    CHECK(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    CHECK(calls == 4 && events[2] == 0x30201 && events[3] == 0x40202 && last_init == S_FALSE);
    CHECK(pCoInitializeEx(NULL, COINIT_MULTITHREADED) == RPC_E_CHANGED_MODE);
    CHECK(calls == 6 && events[4] == 0x30002 && events[5] == 0x40002 && last_init == RPC_E_CHANGED_MODE);

    UINT64 id = 0, other = 0;
    APARTMENT_SHUTDOWN_REGISTRATION_COOKIE shutdown = NULL;
    CHECK(pRoGetApartmentIdentifier(&id) == S_OK && id);
    CHECK(pRoRegisterForApartmentShutdown(&observer, &other, &shutdown) == S_OK && other == id && refs == 3);
    CHECK(pRoUnregisterForApartmentShutdown(shutdown) == S_OK && refs == 2);
    CHECK(pRoUnregisterForApartmentShutdown(shutdown) == E_INVALIDARG);
    CHECK(pRoRegisterForApartmentShutdown(&observer, &other, &shutdown) == S_OK && other == id && refs == 3);
    IClassFactory *factory = NULL, *bound = NULL;
    DWORD token = 0;
    CHECK(pCoGetClassObject(&item_class, CLSCTX_INPROC_SERVER, NULL, &iid_factory, (void **)&factory) ==
              S_OK &&
          factory);
    CHECK(pCoRegisterClassObject(&local_class, (IUnknown *)factory, CLSCTX_LOCAL_SERVER,
                                 REGCLS_MULTIPLEUSE | REGCLS_SUSPENDED, &token) == S_OK &&
          token);
    CHECK(pCoGetClassObject(&local_class, CLSCTX_INPROC_SERVER, NULL, &iid_factory, (void **)&bound) ==
              REGDB_E_CLASSNOTREG &&
          !bound);
    CHECK(pCoResumeClassObjects() == S_OK);
    CHECK(pCoGetClassObject(&local_class, CLSCTX_INPROC_SERVER, NULL, &iid_factory, (void **)&bound) ==
              S_OK &&
          bound == factory);
    IClassFactory_Release(bound);
    CHECK(oCoSuspendClassObjects() == S_OK);
    CHECK(pCoGetClassObject(&local_class, CLSCTX_INPROC_SERVER, NULL, &iid_factory, (void **)&bound) ==
              REGDB_E_CLASSNOTREG &&
          !bound);
    CHECK(oCoResumeClassObjects() == S_OK);
    CHECK(pCoGetClassObject(&local_class, CLSCTX_INPROC_SERVER, NULL, &iid_factory, (void **)&bound) ==
              S_OK &&
          bound == factory);
    IClassFactory_Release(bound);
    CHECK(pCoSuspendClassObjects() == S_OK);
    CHECK(pCoRevokeClassObject(token) == S_OK);
    CHECK(pCoResumeClassObjects() == S_OK);
    IClassFactory_Release(factory);

    pCoUninitialize();
    CHECK(calls == 8 && events[6] == 0x50002 && events[7] == 0x60001 && !closed);
    pOleUninitialize();
    CHECK(calls == 10 && events[8] == 0x50001 && events[9] == 0x60000 && closed == id);
    CHECK(refs == 2 && oCoRevokeInitializeSpy(cookie) == S_OK && refs == 1);
    CHECK(pCoRevokeInitializeSpy(cookie) == E_INVALIDARG);
    puts("PASS ole_lifecycle");
    return 0;
}
