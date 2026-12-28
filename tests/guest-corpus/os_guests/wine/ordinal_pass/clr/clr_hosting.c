// Verify setup callback ordering, reentrant host startup and exact output widths.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *host_fn)(void);
typedef HRESULT (WINAPI *lock_fn)(host_fn, host_fn *, host_fn *);
typedef HRESULT (WINAPI *start_fn)(DWORD);
typedef HRESULT (WINAPI *version_fn)(HANDLE, LPWSTR, DWORD, DWORD *);
typedef HRESULT (WINAPI *proc_fn)(LPCSTR, FARPROC *);
typedef HRESULT (WINAPI *message_fn)(UINT, LPWSTR, int, int);
typedef HRESULT (WINAPI *latest_fn)(LPCWSTR, BOOL *);
typedef HRESULT (WINAPI *svc_fn)(void **);
typedef HRESULT (WINAPI *info_fn)(LPCWSTR,LPCWSTR,LPCWSTR,DWORD,DWORD,LPWSTR,DWORD,DWORD *,LPWSTR,DWORD,DWORD *);

static host_fn begin_setup, end_setup;
static start_fn start;
static unsigned calls;

static HRESULT WINAPI setup(void) {
    ++calls;
    if (!begin_setup || !end_setup || begin_setup() != S_OK) return E_FAIL;
    if (start(0) != S_OK) return E_FAIL;
    return end_setup();
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    HMODULE runtime = LoadLibraryW(L"mscorwks.dll");
    CHECK(shim && runtime);
    lock_fn install = (lock_fn)(void *)GetProcAddress(shim, "LockClrVersion");
    version_fn version = (version_fn)(void *)GetProcAddress(shim, "GetVersionFromProcess");
    proc_fn resolve = (proc_fn)(void *)GetProcAddress(shim, "GetRealProcAddress");
    latest_fn latest = (latest_fn)(void *)GetProcAddress(shim, "CorIsLatestSvc");
    start = (start_fn)(void *)GetProcAddress(runtime, "CoInitializeEE");
    CHECK(install && start && resolve && version && latest);
    CHECK(latest(NULL, NULL) == E_POINTER);
    svc_fn service = (svc_fn)(void *)GetProcAddress(shim, "CorGetSvc");
    host_fn tickle = (host_fn)(void *)GetProcAddress(shim, "CorTickleSvc");
    info_fn info = (info_fn)(void *)GetProcAddress(shim, "GetRequestedRuntimeInfo");
    CHECK(service && tickle && info);
    BOOL flag[2]={0,0x1234};
    WCHAR selected[260];
    CHECK(info(NULL,NULL,NULL,0,1,NULL,0,NULL,selected,260,NULL)==S_OK);
    CHECK(latest(selected,flag)==S_OK && flag[0]==TRUE && flag[1]==0x1234);
    CHECK(latest(L"v99.99.9",flag)==S_OK && flag[0]==FALSE && flag[1]==0x1234);
    void *svc=(void *)(uintptr_t)5;
    CHECK(service(NULL)==E_POINTER);
    CHECK(service(&svc)==(HRESULT)0x80131701 && (uintptr_t)svc==5);
    CHECK(tickle()==(HRESULT)0x80131701);
    CHECK(install(NULL, &begin_setup, &end_setup) == E_INVALIDARG);
    CHECK(!begin_setup && !end_setup);
    CHECK(start(3) == E_INVALIDARG);
    CHECK(install(setup, &begin_setup, &end_setup) == S_OK);
    CHECK(begin_setup && end_setup && !calls);
    CHECK(start(0) == S_FALSE && calls == 1);
    CHECK(start(2) == S_FALSE && calls == 1);
    CHECK(FAILED(end_setup()));
    WCHAR buf[64] = {0xdead, 0xbeef};
    DWORD n = 0x1234;
    CHECK(version(NULL, buf, 64, &n) == E_INVALIDARG && n == 0x1234);
    CHECK(version(GetCurrentProcess(), NULL, 64, &n) == E_INVALIDARG && n == 0x1234);
    CHECK(version(GetCurrentProcess(), buf, 1, &n) == HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    CHECK(buf[0] == 0xdead && buf[1] == 0xbeef && n > 1 && n < 64);
    buf[n] = 0x1234;
    CHECK(version(GetCurrentProcess(), buf, n, &n) == S_OK);
    CHECK(buf[n] == 0x1234 && wcslen(buf) + 1 == n);
    FARPROC address = (FARPROC)(uintptr_t)0x1234;
    CHECK(resolve("NoSuchRuntimeProc", &address) == (HRESULT)0x80131701);
    CHECK((uintptr_t)address == 0x1234);
    CHECK(resolve("LoadStringRC", &address) == S_OK && address);
    CHECK(((message_fn)(void *)address)(0x80131700u, buf, 64, 0) == S_OK && buf[0]);
    puts("PASS clr_hosting");
    return 0;
}
