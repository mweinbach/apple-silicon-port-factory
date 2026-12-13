// Check the forwarding module's ABI and provider state across DLL boundaries.
#include "check.h"

#define BIND(dll, name, ret, ...)                                                  \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(dll, #name);         \
    CHECK(p##name)

static ULONG WINAPI trace_change(ULONG request, void *context, ULONG *size, void *buffer) {
    (void)request;
    (void)context;
    (void)size;
    (void)buffer;
    return 0;
}

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE base = LoadLibraryW(L"combase.dll");
    CHECK(adv && nt && ole && base);
    BIND(adv, EventWrite, ULONG, ULONGLONG, const void *, ULONG, const void *);
    BIND(nt, EtwEventRegister, ULONG, const GUID *, void *, void *, ULONGLONG *);
    BIND(nt, EtwEventUnregister, ULONG, ULONGLONG);
    BIND(adv, RegisterTraceGuidsW, ULONG, __typeof__(&trace_change), void *, const GUID *, ULONG, void *,
         LPCWSTR, LPCWSTR, ULONGLONG *);
    BIND(adv, UnregisterTraceGuids, ULONG, ULONGLONG);
    BIND(nt, EtwUnregisterTraceGuids, ULONG, ULONGLONG);
    const GUID provider = {0x8b3b0d32, 2, 3, {4, 5, 6, 7, 8, 9, 10, 11}};
    BYTE event[17] = {0};
    ULONGLONG handle = 0;
    CHECK(pEtwEventRegister(&provider, NULL, NULL, &handle) == 0 && handle);
    CHECK(pEventWrite(handle, event + 1, 1, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pEventWrite(handle, event + 1, 0, NULL) == 0);
    CHECK(pEtwEventUnregister(handle) == 0);
    CHECK(pEventWrite(handle, event + 1, 0, NULL) == ERROR_INVALID_HANDLE);
    handle = 0;
    CHECK(!pRegisterTraceGuidsW(trace_change, NULL, &provider, 0, NULL, NULL, NULL, &handle) && handle);
    CHECK(!pEtwUnregisterTraceGuids(handle));
    CHECK(pUnregisterTraceGuids(handle) == ERROR_INVALID_PARAMETER);
    CHECK(!pRegisterTraceGuidsW(trace_change, NULL, &provider, 0, NULL, NULL, NULL, &handle));
    CHECK(!pUnregisterTraceGuids(handle));

    BIND(ole, CoGetApartmentType, HRESULT, int *, int *);
    BIND(base, CoInitializeEx, HRESULT, void *, DWORD);
    BIND(base, CoUninitialize, void, void);
    BIND(ole, RoGetAgileReference, HRESULT, DWORD, const GUID *, void *, void **);
    int apartment = -1, qualifier = -1;
    CHECK(pCoInitializeEx(NULL, 0) == S_OK);
    CHECK(pCoGetApartmentType(&apartment, &qualifier) == S_OK && apartment == 1 && !qualifier);
    CHECK(pCoGetApartmentType(NULL, &qualifier) == E_INVALIDARG);
    void *ref = (void *)1;
    CHECK(pRoGetAgileReference(2, NULL, NULL, &ref) == E_INVALIDARG && !ref);
    CHECK(pRoGetAgileReference(0, NULL, NULL, NULL) == E_POINTER);
    pCoUninitialize();

    // Invalid arguments must reach the underlying provider and preserve
    // the output buffer. No host account or system secret is involved.
    BIND(adv, SystemFunction003, LONG, const void *, void *);
    BIND(adv, SystemFunction006, LONG, const void *, void *);
    BIND(adv, SystemFunction007, LONG, const void *, void *);
    BIND(adv, SystemFunction008, LONG, const void *, const void *, void *);
    BIND(adv, SystemFunction009, LONG, const void *, const void *, void *);
    BYTE out[32];
    memset(out, 0xa7, sizeof(out));
    CHECK(pSystemFunction003(NULL, out + 1) < 0);
    CHECK(pSystemFunction006(NULL, out + 1) < 0);
    CHECK(pSystemFunction007(NULL, out + 1) < 0);
    CHECK(pSystemFunction008(NULL, NULL, out + 1) < 0);
    CHECK(pSystemFunction009(NULL, NULL, out + 1) < 0);
    for (unsigned i = 0; i < sizeof(out); i++) CHECK(out[i] == 0xa7);
    puts("PASS advapi_com_forwards");
    return 0;
}
