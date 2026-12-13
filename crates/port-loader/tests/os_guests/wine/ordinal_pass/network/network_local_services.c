#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *reach_a)(LPCSTR, DWORD *);
typedef BOOL (WINAPI *reach_w)(LPCWSTR, DWORD *);
typedef DWORD (WINAPI *reg_fn)(void *, ULONG);
typedef void (WINAPI *unreg_fn)(DWORD);
typedef INT (WINAPI *provider_fn)(const GUID *, LPCWSTR, const BYTE *, DWORD, INT *);
typedef INT (WINAPI *remove_fn)(const GUID *, INT *);
typedef INT (WINAPI *install_ns)(LPCWSTR, LPCWSTR, DWORD, DWORD, const GUID *);
typedef INT (WINAPI *enable_ns)(const GUID *, BOOL);
typedef INT (WINAPI *remove_ns)(const GUID *);
typedef INT (WINAPI *complete_fn)(UINT_PTR, OVERLAPPED *, DWORD, DWORD, INT *);

static int calls;
static DWORD WINAPI callback(LPWSTR server, LPWSTR realm, DWORD schemes, DWORD flags,
                             void *creds, void *next, void *release) {
    (void)server; (void)realm; (void)schemes; (void)flags;
    (void)creds; (void)next; (void)release;
    ++calls;
    return ERROR_CANCELLED;
}

#define GET(handle, type, name) type name = (type)(void *)GetProcAddress(handle, #name); CHECK(name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE sens = LoadLibraryW(L"sensapi.dll");
    HMODULE dav = LoadLibraryW(L"davclnt.dll");
    HMODULE ws = LoadLibraryW(L"ws2_32.dll");
    CHECK(sens && dav && ws);
    GET(sens, reach_a, IsDestinationReachableA);
    GET(sens, reach_w, IsDestinationReachableW);
    GET(dav, reg_fn, DavRegisterAuthCallback);
    GET(dav, unreg_fn, DavUnregisterAuthCallback);
    BYTE b[18];
    memset(b, 0x5a, sizeof(b));
    DWORD *qoc = (DWORD *)(b + 1);
    CHECK(!IsDestinationReachableW(L"localhost", qoc) && GetLastError() == ERROR_INVALID_PARAMETER);
    for (unsigned i = 0; i < sizeof(b); ++i) CHECK(b[i] == 0x5a);
    DWORD size = 16;
    memcpy(qoc, &size, 4);
    CHECK(!IsDestinationReachableA(NULL, qoc));
    CHECK(!IsDestinationReachableA("not-a-local-host.invalid", qoc));
    CHECK(b[5] == 0x5a && b[16] == 0x5a);
    CHECK(IsDestinationReachableA("https://127.0.0.1:443/path", qoc) && b[1] == 16);
    CHECK(IsDestinationReachableW(L"\\\\localhost\\test", qoc) && b[0] == 0x5a && b[17] == 0x5a);
    CHECK(!DavRegisterAuthCallback(NULL, 0));
    DWORD a = DavRegisterAuthCallback((void *)callback, 0);
    DWORD c = DavRegisterAuthCallback((void *)callback, 0);
    CHECK(a && c && a != c && !calls);
    DavUnregisterAuthCallback(a);
    DavUnregisterAuthCallback(a);
    DavUnregisterAuthCallback(c);
    CHECK(!calls);
    GET(ws, provider_fn, WSCInstallProvider);
    GET(ws, provider_fn, WSCInstallProvider64_32);
    GET(ws, provider_fn, WSCUpdateProvider);
    GET(ws, remove_fn, WSCDeinstallProvider);
    GET(ws, complete_fn, WPUCompleteOverlappedRequest);
    GET(ws, install_ns, WSCInstallNameSpace);
    GET(ws, enable_ns, WSCEnableNSProvider);
    GET(ws, remove_ns, WSCUnInstallNameSpace);
    GUID id = {0};
    INT error = 0;
    SetLastError(0x2345);
    CHECK(WSCInstallProvider(NULL, NULL, NULL, 0, &error) == -1 && error == 10014);
    CHECK(WSCInstallProvider64_32(&id, NULL, NULL, 0, &error) == -1 && error == 10022);
    CHECK(WSCUpdateProvider(&id, NULL, NULL, 0, &error) == -1 && error == 10022);
    CHECK(WSCDeinstallProvider(NULL, &error) == -1 && error == 10014);
    OVERLAPPED ov;
    memset(&ov, 0x5a, sizeof(ov));
    CHECK(WPUCompleteOverlappedRequest((UINT_PTR)-1, &ov, 0, 5, &error) == -1 && error == 10022);
    CHECK(GetLastError() == 0x2345 && ((BYTE *)&ov)[0] == 0x5a && ((BYTE *)&ov)[31] == 0x5a);
    CHECK(WSCInstallNameSpace(NULL, NULL, 0, 0, &id) == -1 && GetLastError() == 10022);
    CHECK(WSCEnableNSProvider(NULL, FALSE) == -1 && GetLastError() == 10014);
    CHECK(WSCUnInstallNameSpace(&id) == -1 && GetLastError() == 10022);
    puts("PASS network_local_services");
    return 0;
}
