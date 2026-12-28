// COMBASE and OLE32 share default apartment context identity and callbacks.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <ctxtcall.h>

typedef HRESULT(WINAPI *Context)(INT, REFIID, void **);
typedef HRESULT(WINAPI *Token)(ULONG_PTR *);
static const GUID iid_callback = {0x1da, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID iid_unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static unsigned entered;
static HRESULT WINAPI inspect(ComCallData *data) {
    ++entered;
    if (!data || data->dwDispid != 17 || data->dwReserved != 0 || !data->pUserDefined)
        return E_INVALIDARG;
    *(ULONG *)data->pUserDefined = 0x13572468;
    return S_FALSE;
}

int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll"), base = LoadLibraryA("combase.dll");
    CHECK(ole && base);
    Context get = (Context)GetProcAddress(base, "CoGetDefaultContext");
    Context forwarded = (Context)GetProcAddress(ole, "CoGetDefaultContext");
    Token token = (Token)GetProcAddress(ole, "CoGetContextToken");
    __typeof__(&CoInitializeEx) init = (void *)GetProcAddress(ole, "CoInitializeEx");
    __typeof__(&CoUninitialize) uninit = (void *)GetProcAddress(ole, "CoUninitialize");
    CHECK(get && forwarded && token && init && uninit);
    IUnknown *ctx = (IUnknown *)1;
    CHECK(get(-1, &iid_unknown, (void **)&ctx) == CO_E_NOTINITIALIZED && !ctx);
    CHECK(init(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    CHECK(get(0, &iid_unknown, (void **)&ctx) == E_INVALIDARG && !ctx);
    CHECK(get(-1, &iid_unknown, (void **)&ctx) == S_OK && ctx);
    ULONG_PTR current = 0;
    CHECK(token(&current) == S_OK && current == (ULONG_PTR)ctx);
    IContextCallback *callback = NULL;
    CHECK(forwarded(3, &iid_callback, (void **)&callback) == S_OK && callback);
    IUnknown *identity = NULL;
    CHECK(IContextCallback_QueryInterface(callback, &iid_unknown, (void **)&identity) == S_OK);
    CHECK(identity == ctx);
    IUnknown_Release(identity);
    ULONG marker = 0;
    ComCallData data = {17, 0, &marker};
    CHECK(IContextCallback_ContextCallback(callback, inspect, &data, &iid_callback, 3, NULL) == S_FALSE);
    CHECK(entered == 1 && marker == 0x13572468);
    IContextCallback_Release(callback);
    CHECK(get(1, &iid_callback, (void **)&callback) == S_OK && callback);
    CHECK(IContextCallback_ContextCallback(callback, inspect, &data, &iid_callback, 3, NULL) ==
          RPC_E_WRONG_THREAD);
    CHECK(entered == 1);
    IContextCallback_Release(callback);
    IUnknown_Release(ctx);
    uninit();
    CHECK(get(-1, &iid_unknown, (void **)&ctx) == CO_E_NOTINITIALIZED && !ctx);
    puts("PASS ole_context");
    return 0;
}
