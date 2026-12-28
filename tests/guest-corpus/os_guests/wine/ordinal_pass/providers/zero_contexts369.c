#include "check.h"
#include <stddef.h>

typedef struct {
    volatile DWORD cRemoteCalls;
    volatile DWORD cChannels;
    volatile DWORD cProxies;
    volatile DWORD cClasses;
    volatile DWORD cObjAlloc;
    volatile DWORD cContexts;
} PERF_CONTEXTS;

typedef PERF_CONTEXTS *(WINAPI *perf_ctx_fn)(void);
typedef HRESULT (WINAPI *host_cb_fn)(void);
typedef HRESULT (WINAPI *lock_clr_fn)(host_cb_fn, host_cb_fn *, host_cb_fn *);
typedef HRESULT (WINAPI *version_proc_fn)(HANDLE, LPWSTR, DWORD, DWORD *);
typedef HRESULT (WINAPI *real_proc_fn)(LPCSTR, FARPROC *);
typedef HRESULT (WINAPI *bind_ex_fn)(LPCWSTR, LPCWSTR, DWORD, const GUID *, const GUID *, void **);

typedef struct SimpleUnk SimpleUnk;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(SimpleUnk *, const GUID *, void **);
    ULONG (WINAPI *AddRef)(SimpleUnk *);
    ULONG (WINAPI *Release)(SimpleUnk *);
} SimpleUnkVtbl;
struct SimpleUnk {
    const SimpleUnkVtbl *lpVtbl;
};

typedef struct CorHost CorHost;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(CorHost *, const GUID *, void **);
    ULONG (WINAPI *AddRef)(CorHost *);
    ULONG (WINAPI *Release)(CorHost *);
    HRESULT (WINAPI *CreateLogicalThreadState)(CorHost *);
    HRESULT (WINAPI *DeleteLogicalThreadState)(CorHost *);
    HRESULT (WINAPI *SwitchInLogicalThreadState)(CorHost *, const DWORD *);
    HRESULT (WINAPI *SwitchOutLogicalThreadState)(CorHost *, DWORD **);
    HRESULT (WINAPI *LocksHeldByLogicalThread)(CorHost *, DWORD *);
    HRESULT (WINAPI *MapFile)(CorHost *, HANDLE, void **);
    HRESULT (WINAPI *GetConfiguration)(CorHost *, void **);
    HRESULT (WINAPI *Start)(CorHost *);
    HRESULT (WINAPI *Stop)(CorHost *);
    HRESULT (WINAPI *CreateDomain)(CorHost *, LPCWSTR, void *, void **);
    HRESULT (WINAPI *GetDefaultDomain)(CorHost *, void **);
    HRESULT (WINAPI *EnumDomains)(CorHost *, void **);
    HRESULT (WINAPI *NextDomain)(CorHost *, void *, void **);
    HRESULT (WINAPI *CloseEnum)(CorHost *, void *);
    HRESULT (WINAPI *CreateDomainEx)(CorHost *, LPCWSTR, void *, void *, void **);
    HRESULT (WINAPI *CreateDomainSetup)(CorHost *, void **);
    HRESULT (WINAPI *CreateEvidence)(CorHost *, void **);
    HRESULT (WINAPI *UnloadDomain)(CorHost *, void *);
    HRESULT (WINAPI *CurrentDomain)(CorHost *, void **);
} CorHostVtbl;
struct CorHost {
    const CorHostVtbl *lpVtbl;
};

static const GUID kClsidCorRuntimeHost = {
    0xCB2F6723u, 0xAB3Au, 0x11D2u, { 0x9Cu, 0x40u, 0x00u, 0xC0u, 0x4Fu, 0xA3u, 0x0Au, 0x3Eu }
};
static const GUID kIidCorRuntimeHost = {
    0xCB2F6722u, 0xAB3Au, 0x11D2u, { 0x9Cu, 0x40u, 0x00u, 0xC0u, 0x4Fu, 0xA3u, 0x0Au, 0x3Eu }
};

static perf_ctx_fn g_wks_get;
static perf_ctx_fn g_shim_get;
static host_cb_fn g_begin_setup;
static host_cb_fn g_end_setup;
static PERF_CONTEXTS *g_expected_ptr;
static unsigned g_setup_calls;

static HRESULT WINAPI lock_setup_cb(void) {
    ++g_setup_calls;
    if (!g_begin_setup || !g_end_setup) return E_FAIL;
    if (g_shim_get() != NULL) return E_FAIL;
    if (g_begin_setup() != S_OK) return E_FAIL;
    if (g_shim_get() != g_expected_ptr) return E_FAIL;
    return g_end_setup();
}

static DWORD WINAPI worker_check_shared(void *param) {
    PERF_CONTEXTS *expected = (PERF_CONTEXTS *)param;
    PERF_CONTEXTS *p_wks = g_wks_get();
    PERF_CONTEXTS *p_shim = g_shim_get();
    if (p_wks != expected || p_shim != expected) return 1;
    if (p_wks->cRemoteCalls != 11 || p_wks->cChannels != 22 || p_wks->cProxies != 33 ||
        p_wks->cClasses != 44 || p_wks->cObjAlloc != 55 || p_wks->cContexts != 103) {
        return 2;
    }
    p_shim->cRemoteCalls = 12;
    return 0;
}

int main(void) {
    CHECK(sizeof(PERF_CONTEXTS) == 24 && offsetof(PERF_CONTEXTS, cContexts) == 20);
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE core = LoadLibraryW(L"mscorwks.dll");
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    CHECK(core && is_port_builtin(core));
    CHECK(shim && is_port_builtin(shim));

    g_wks_get = (perf_ctx_fn)(void *)GetProcAddress(core, "GetPrivateContextsPerfCounters");
    g_shim_get = (perf_ctx_fn)(void *)GetProcAddress(shim, "GetPrivateContextsPerfCounters");
    lock_clr_fn lock_clr = (lock_clr_fn)(void *)GetProcAddress(shim, "LockClrVersion");
    version_proc_fn ver_proc = (version_proc_fn)(void *)GetProcAddress(shim, "GetVersionFromProcess");
    real_proc_fn real_proc = (real_proc_fn)(void *)GetProcAddress(shim, "GetRealProcAddress");
    bind_ex_fn bind_ex = (bind_ex_fn)(void *)GetProcAddress(shim, "CorBindToRuntimeEx");
    CHECK(g_wks_get && g_shim_get && lock_clr && ver_proc && real_proc && bind_ex);

    // mscorwks returns the borrowed shared Perf_Contexts block immediately without binding mscoree.
    PERF_CONTEXTS *pwks = g_wks_get();
    CHECK(pwks && pwks == g_wks_get());
    CHECK(HeapSize(GetProcessHeap(), 0, pwks) == sizeof(PERF_CONTEXTS));
    CHECK(!HeapFree(GetProcessHeap(), 0, pwks));
    CHECK(pwks->cRemoteCalls == 0 && pwks->cChannels == 0 && pwks->cProxies == 0 &&
          pwks->cClasses == 0 && pwks->cObjAlloc == 0 && pwks->cContexts == 0);

    WCHAR ver_buf[64] = {0};
    DWORD ver_len = 0;
    CHECK(ver_proc(GetCurrentProcess(), ver_buf, 64, &ver_len) == E_INVALIDARG);

    // mscoree binds via legacy::bind first, then returns the exact same shared block.
    g_expected_ptr = pwks;
    CHECK(lock_clr(lock_setup_cb, &g_begin_setup, &g_end_setup) == S_OK);
    CHECK(g_begin_setup && g_end_setup && g_setup_calls == 0);
    PERF_CONTEXTS *pshim = g_shim_get();
    CHECK(g_setup_calls == 1 && pshim == pwks);
    CHECK(ver_proc(GetCurrentProcess(), ver_buf, 64, &ver_len) == S_OK && ver_len > 1);
    CHECK(pshim->cContexts == 0);

    FARPROC resolved = NULL;
    CHECK(real_proc("GetPrivateContextsPerfCounters", &resolved) == S_OK && resolved);
    CHECK(((perf_ctx_fn)(void *)resolved)() == pwks);

    // Drive actual AppDomain lifecycle via ICorRuntimeHost.
    CorHost *host = NULL;
    CHECK(bind_ex(NULL, NULL, 0, &kClsidCorRuntimeHost, &kIidCorRuntimeHost, (void **)&host) == S_OK);
    CHECK(host && pwks->cContexts == 0);

    CHECK(host->lpVtbl->Start(host) == S_OK);
    CHECK(pwks->cContexts == 1);

    SimpleUnk *def_dom = NULL;
    CHECK(host->lpVtbl->GetDefaultDomain(host, (void **)&def_dom) == S_OK && def_dom);
    CHECK(pwks->cContexts == 1);

    SimpleUnk *dom_a = NULL;
    SimpleUnk *dom_b = NULL;
    SimpleUnk *dom_c = NULL;
    CHECK(host->lpVtbl->CreateDomain(host, L"WorkerA", NULL, (void **)&dom_a) == S_OK && dom_a);
    CHECK(pwks->cContexts == 2);
    CHECK(host->lpVtbl->CreateDomainEx(host, L"WorkerB", NULL, NULL, (void **)&dom_b) == S_OK && dom_b);
    CHECK(pwks->cContexts == 3);
    CHECK(pwks->cRemoteCalls == 0 && pwks->cChannels == 0 && pwks->cProxies == 0 &&
          pwks->cClasses == 0 && pwks->cObjAlloc == 0);

    // Shared writes through mscoree pointer are visible through mscorwks and another thread,
    // and CLR domain unload/create applies atomic deltas without clobbering guest values.
    pshim->cRemoteCalls = 11;
    pshim->cChannels = 22;
    pshim->cProxies = 33;
    pshim->cClasses = 44;
    pshim->cObjAlloc = 55;
    InterlockedExchangeAdd((volatile LONG *)&pshim->cContexts, 100);
    CHECK(pwks->cRemoteCalls == 11 && pwks->cChannels == 22 && pwks->cProxies == 33 &&
          pwks->cClasses == 44 && pwks->cObjAlloc == 55 && pwks->cContexts == 103);

    HANDLE thread = CreateThread(NULL, 0, worker_check_shared, pwks, 0, NULL);
    CHECK(thread && WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD exit_code = 99;
    CHECK(GetExitCodeThread(thread, &exit_code) && exit_code == 0);
    CHECK(CloseHandle(thread));
    CHECK(pwks->cRemoteCalls == 12);

    CHECK(host->lpVtbl->UnloadDomain(host, dom_a) == S_OK);
    CHECK(pwks->cContexts == 102);
    CHECK(host->lpVtbl->UnloadDomain(host, dom_a) == E_INVALIDARG);
    CHECK(pwks->cContexts == 102);

    CHECK(host->lpVtbl->CreateDomain(host, L"WorkerC", NULL, (void **)&dom_c) == S_OK && dom_c);
    CHECK(pwks->cContexts == 103);
    CHECK(host->lpVtbl->UnloadDomain(host, dom_b) == S_OK);
    CHECK(pwks->cContexts == 102);
    CHECK(host->lpVtbl->UnloadDomain(host, dom_c) == S_OK);
    CHECK(pwks->cContexts == 101);

    InterlockedExchangeAdd((volatile LONG *)&pshim->cContexts, -100);
    CHECK(pwks->cContexts == 1);

    // Neither a copied vtable nor a valid default-domain wrapper can retire
    // the initial context. Only the VM owns that lifetime.
    SimpleUnk fake = { def_dom->lpVtbl };
    CHECK(host->lpVtbl->UnloadDomain(host, &fake) == E_INVALIDARG);
    CHECK(host->lpVtbl->UnloadDomain(host, def_dom) == (HRESULT)0x80131015);
    CHECK(pwks->cContexts == 1);
    CHECK(pwks->cRemoteCalls == 12 && pwks->cChannels == 22 && pwks->cProxies == 33 &&
          pwks->cClasses == 44 && pwks->cObjAlloc == 55);

    dom_a->lpVtbl->Release(dom_a);
    dom_b->lpVtbl->Release(dom_b);
    dom_c->lpVtbl->Release(dom_c);
    def_dom->lpVtbl->Release(def_dom);
    host->lpVtbl->Release(host);

    CHECK(FreeLibrary(core));
    CHECK(FreeLibrary(shim));
    puts("PASS zero_contexts369");
    return 0;
}
