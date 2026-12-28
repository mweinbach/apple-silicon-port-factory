// Isolated Win64 guest test for cryptui.dll!EnrollmentCOMObjectFactory_getInstance:
//   HRESULT WINAPI EnrollmentCOMObjectFactory_getInstance(
//       BOOL *pfCoInit,
//       REFCLSID rclsid,
//       REFIID riid,
//       IUnknown **ppCached,
//       void **ppvOut
//   );
//
// Win7 SP1 AMD64 reference: cryptui.dll RVA 0x028fd8..0x029088 (matched cryptui.pdb):
// - If ppvOut == NULL, returns E_INVALIDARG immediately without touching *pfCoInit,
//   *ppCached, or thread COM initialization state.
// - If *pfCoInit == 0, calls CoInitialize(NULL); on hr >= 0 sets *pfCoInit = 1;
//   on FAILED(hr) jumps to failure cleanup (Releases non-null *ppCached, sets
//   *ppCached = NULL, leaves *ppvOut unchanged, returns hr).
// - If *ppCached == NULL, calls CoCreateInstance(rclsid, NULL, CLSCTX_INPROC_SERVER (1),
//   riid, ppCached) and requires hr == S_OK; any non-S_OK HRESULT (including S_FALSE
//   or error) jumps to failure cleanup (Releases non-null *ppCached, clears *ppCached,
//   leaves *ppvOut unchanged, returns hr).
// - On success, calls (*ppCached)->AddRef(), writes *ppCached into *ppvOut, and returns
//   hr (propagating CoInitialize's S_FALSE when *ppCached was already populated).
// - Generic local COM only; no certificate/enrollment logic.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stddef.h>

typedef struct Z_IUnknown Z_IUnknown;
typedef struct Z_IUnknownVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_IUnknown *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_IUnknown *self);
    ULONG   (WINAPI *Release)(Z_IUnknown *self);
} Z_IUnknownVtbl;

struct Z_IUnknown {
    const Z_IUnknownVtbl *lpVtbl;
};

typedef struct Z_IClassFactory Z_IClassFactory;
typedef struct Z_IClassFactoryVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_IClassFactory *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_IClassFactory *self);
    ULONG   (WINAPI *Release)(Z_IClassFactory *self);
    HRESULT (WINAPI *CreateInstance)(Z_IClassFactory *self, IUnknown *pUnkOuter, const GUID *riid, void **ppvObject);
    HRESULT (WINAPI *LockServer)(Z_IClassFactory *self, BOOL fLock);
} Z_IClassFactoryVtbl;

struct Z_IClassFactory {
    const Z_IClassFactoryVtbl *lpVtbl;
};

typedef struct Z_ISynchronize Z_ISynchronize;
typedef struct Z_ISynchronizeVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_ISynchronize *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_ISynchronize *self);
    ULONG   (WINAPI *Release)(Z_ISynchronize *self);
    HRESULT (WINAPI *Wait)(Z_ISynchronize *self, DWORD dwFlags, DWORD dwMilliseconds);
    HRESULT (WINAPI *Signal)(Z_ISynchronize *self);
    HRESULT (WINAPI *Reset)(Z_ISynchronize *self);
} Z_ISynchronizeVtbl;

struct Z_ISynchronize {
    const Z_ISynchronizeVtbl *lpVtbl;
};

typedef struct Z_ISynchronizeHandle Z_ISynchronizeHandle;
typedef struct Z_ISynchronizeHandleVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_ISynchronizeHandle *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_ISynchronizeHandle *self);
    ULONG   (WINAPI *Release)(Z_ISynchronizeHandle *self);
    HRESULT (WINAPI *GetHandle)(Z_ISynchronizeHandle *self, HANDLE *ph);
} Z_ISynchronizeHandleVtbl;

struct Z_ISynchronizeHandle {
    const Z_ISynchronizeHandleVtbl *lpVtbl;
};

_Static_assert(sizeof(Z_IUnknownVtbl) == 0x18, "IUnknownVtbl size");
_Static_assert(offsetof(Z_IUnknownVtbl, QueryInterface) == 0x00, "IUnknown::QI");
_Static_assert(offsetof(Z_IUnknownVtbl, AddRef) == 0x08, "IUnknown::AddRef");
_Static_assert(offsetof(Z_IUnknownVtbl, Release) == 0x10, "IUnknown::Release");

_Static_assert(sizeof(Z_IClassFactoryVtbl) == 0x28, "IClassFactoryVtbl size");
_Static_assert(offsetof(Z_IClassFactoryVtbl, CreateInstance) == 0x18, "IClassFactory::CreateInstance");
_Static_assert(offsetof(Z_IClassFactoryVtbl, LockServer) == 0x20, "IClassFactory::LockServer");

_Static_assert(sizeof(Z_ISynchronizeVtbl) == 0x30, "ISynchronizeVtbl size");
_Static_assert(offsetof(Z_ISynchronizeVtbl, Wait) == 0x18, "ISynchronize::Wait");
_Static_assert(offsetof(Z_ISynchronizeVtbl, Signal) == 0x20, "ISynchronize::Signal");
_Static_assert(offsetof(Z_ISynchronizeVtbl, Reset) == 0x28, "ISynchronize::Reset");

_Static_assert(sizeof(Z_ISynchronizeHandleVtbl) == 0x20, "ISynchronizeHandleVtbl size");
_Static_assert(offsetof(Z_ISynchronizeHandleVtbl, GetHandle) == 0x18, "ISynchronizeHandle::GetHandle");

typedef HRESULT (WINAPI *PFN_EnrollmentCOMObjectFactory_getInstance)(
    BOOL *pfCoInit,
    REFCLSID rclsid,
    REFIID riid,
    IUnknown **ppCached,
    void **ppvOut
);

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};

static const GUID kIID_IClassFactory = {
    0x00000001u, 0x0000u, 0x0000u,
    { 0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};

// Builtin ole32 local COM class (crates/win32-rt/src/misc/ole32/builtin.rs):
// CLSID_ManualResetEvent -> IID_ISynchronize / IID_ISynchronizeHandle / IID_IUnknown.
static const GUID kCLSID_ManualResetEvent = {
    0x0000032Cu, 0x0000u, 0x0000u,
    { 0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};

static const GUID kIID_ISynchronize = {
    0x00000030u, 0x0000u, 0x0000u,
    { 0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};

static const GUID kIID_ISynchronizeHandle = {
    0x00000031u, 0x0000u, 0x0000u,
    { 0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};

static const GUID kCLSID_Unknown598 = {
    0x59801111u, 0x2222u, 0x4598u,
    { 0x85u, 0x98u, 0x01u, 0x02u, 0x03u, 0x04u, 0x05u, 0x06u }
};

static const GUID kIID_Unknown598 = {
    0x5980AAAAu, 0xBBBBu, 0x4598u,
    { 0x85u, 0x98u, 0x10u, 0x20u, 0x30u, 0x40u, 0x50u, 0x60u }
};

static const GUID kCLSID_GuestFactory598 = {
    0x59803333u, 0x4444u, 0x4598u,
    { 0x95u, 0x98u, 0xAAu, 0xBBu, 0xCCu, 0xDDu, 0xEEu, 0x01u }
};

static const GUID kCLSID_LocalOnly598 = {
    0x59805555u, 0x6666u, 0x4598u,
    { 0x95u, 0x98u, 0xAAu, 0xBBu, 0xCCu, 0xDDu, 0xEEu, 0x02u }
};

static const GUID kIID_Mock598 = {
    0x59807777u, 0x8888u, 0x4598u,
    { 0x95u, 0x98u, 0x11u, 0x22u, 0x33u, 0x44u, 0x55u, 0x66u }
};

static int g_sentinel = 598;

typedef struct MockUnk {
    Z_IUnknown base;
    volatile LONG refs;
    volatile LONG qi_calls;
    volatile LONG addref_calls;
    volatile LONG release_calls;
} MockUnk;

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT WINAPI mock_unk_qi(Z_IUnknown *self, const GUID *riid, void **ppv) {
    MockUnk *m = (MockUnk *)self;
    InterlockedIncrement(&m->qi_calls);
    if (ppv == NULL) {
        return E_POINTER;
    }
    *ppv = NULL;
    if (guid_eq(riid, &kIID_IUnknown) || guid_eq(riid, &kIID_Mock598)) {
        InterlockedIncrement(&m->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mock_unk_addref(Z_IUnknown *self) {
    MockUnk *m = (MockUnk *)self;
    InterlockedIncrement(&m->addref_calls);
    return (ULONG)InterlockedIncrement(&m->refs);
}

static ULONG WINAPI mock_unk_release(Z_IUnknown *self) {
    MockUnk *m = (MockUnk *)self;
    InterlockedIncrement(&m->release_calls);
    return (ULONG)InterlockedDecrement(&m->refs);
}

static const Z_IUnknownVtbl kMockUnkVtbl = {
    mock_unk_qi,
    mock_unk_addref,
    mock_unk_release,
};

static void init_mock_unk(MockUnk *m, LONG initial_refs) {
    memset(m, 0, sizeof(*m));
    m->base.lpVtbl = &kMockUnkVtbl;
    m->refs = initial_refs;
}

typedef struct MockFactory {
    Z_IClassFactory base;
    volatile LONG refs;
    volatile LONG create_calls;
    IUnknown *last_outer;
    GUID last_riid;
    HRESULT next_hr;
    MockUnk *next_obj;
} MockFactory;

static HRESULT WINAPI mock_cf_qi(Z_IClassFactory *self, const GUID *riid, void **ppv) {
    MockFactory *f = (MockFactory *)self;
    if (ppv == NULL) {
        return E_POINTER;
    }
    *ppv = NULL;
    if (guid_eq(riid, &kIID_IUnknown) || guid_eq(riid, &kIID_IClassFactory)) {
        InterlockedIncrement(&f->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mock_cf_addref(Z_IClassFactory *self) {
    MockFactory *f = (MockFactory *)self;
    return (ULONG)InterlockedIncrement(&f->refs);
}

static ULONG WINAPI mock_cf_release(Z_IClassFactory *self) {
    MockFactory *f = (MockFactory *)self;
    return (ULONG)InterlockedDecrement(&f->refs);
}

static HRESULT WINAPI mock_cf_create(
    Z_IClassFactory *self,
    IUnknown *pUnkOuter,
    const GUID *riid,
    void **ppvObject
) {
    MockFactory *f = (MockFactory *)self;
    InterlockedIncrement(&f->create_calls);
    f->last_outer = pUnkOuter;
    if (riid != NULL) {
        memcpy(&f->last_riid, riid, sizeof(GUID));
    } else {
        memset(&f->last_riid, 0, sizeof(GUID));
    }
    if (ppvObject == NULL) {
        return E_POINTER;
    }
    if (f->next_obj != NULL) {
        // Grant the newly created reference directly so MockUnk::addref_calls
        // isolates AddRef calls performed by EnrollmentCOMObjectFactory_getInstance.
        InterlockedIncrement(&f->next_obj->refs);
        *ppvObject = &f->next_obj->base;
    } else {
        *ppvObject = NULL;
    }
    return f->next_hr;
}

static HRESULT WINAPI mock_cf_lock(Z_IClassFactory *self, BOOL fLock) {
    (void)self;
    (void)fLock;
    return S_OK;
}

static const Z_IClassFactoryVtbl kMockFactoryVtbl = {
    mock_cf_qi,
    mock_cf_addref,
    mock_cf_release,
    mock_cf_create,
    mock_cf_lock,
};

static void init_mock_factory(MockFactory *f, HRESULT next_hr, MockUnk *next_obj) {
    memset(f, 0, sizeof(*f));
    f->base.lpVtbl = &kMockFactoryVtbl;
    f->refs = 1;
    f->next_hr = next_hr;
    f->next_obj = next_obj;
}

typedef struct MtaWorkerCtx {
    PFN_EnrollmentCOMObjectFactory_getInstance get_instance;
} MtaWorkerCtx;

static DWORD WINAPI mta_worker_proc(LPVOID param) {
    MtaWorkerCtx *ctx = (MtaWorkerCtx *)param;
    CHECK(CoInitializeEx(NULL, COINIT_MULTITHREADED) == S_OK);

    // 4a. MTA + *pfCoInit == 0 + non-null cache:
    // CoInitialize(NULL) fails with RPC_E_CHANGED_MODE; must Release & clear
    // *ppCached, keep *pfCoInit == 0, and leave *ppvOut unchanged.
    MockUnk mta_mock;
    init_mock_unk(&mta_mock, 1);
    BOOL co_init = FALSE;
    IUnknown *cached = (IUnknown *)(void *)&mta_mock.base;
    void *out = &g_sentinel;
    CHECK(ctx->get_instance(
              &co_init, &kCLSID_ManualResetEvent, &kIID_ISynchronize, &cached, &out) ==
          RPC_E_CHANGED_MODE);
    CHECK(co_init == FALSE);
    CHECK(cached == NULL);
    CHECK(out == &g_sentinel);
    CHECK(mta_mock.refs == 0);
    CHECK(mta_mock.addref_calls == 0);
    CHECK(mta_mock.release_calls == 1);
    CHECK(mta_mock.qi_calls == 0);

    // 4b. MTA + *pfCoInit == 0 + NULL cache:
    // CoInitialize(NULL) fails with RPC_E_CHANGED_MODE; NULL cache stays NULL,
    // *pfCoInit stays 0, and *ppvOut stays unchanged.
    co_init = FALSE;
    cached = NULL;
    out = &g_sentinel;
    CHECK(ctx->get_instance(
              &co_init, &kCLSID_ManualResetEvent, &kIID_ISynchronize, &cached, &out) ==
          RPC_E_CHANGED_MODE);
    CHECK(co_init == FALSE);
    CHECK(cached == NULL);
    CHECK(out == &g_sentinel);

    // 4c. MTA + *pfCoInit != 0 + non-null cache:
    // Skips CoInitialize(NULL), hits cache, AddRefs, and returns S_OK.
    init_mock_unk(&mta_mock, 1);
    co_init = TRUE;
    cached = (IUnknown *)(void *)&mta_mock.base;
    out = &g_sentinel;
    CHECK(ctx->get_instance(
              &co_init, &kCLSID_Unknown598, &kIID_Unknown598, &cached, &out) == S_OK);
    CHECK(co_init == TRUE);
    CHECK(cached == (IUnknown *)(void *)&mta_mock.base);
    CHECK(out == (void *)&mta_mock.base);
    CHECK(mta_mock.refs == 2);
    CHECK(mta_mock.addref_calls == 1);
    CHECK(mta_mock.release_calls == 0);
    CHECK(mta_mock.qi_calls == 0);
    CHECK(((Z_IUnknown *)out)->lpVtbl->Release((Z_IUnknown *)out) == 1u);
    CHECK(mta_mock.refs == 1);

    // 4d. MTA + *pfCoInit != 0 + NULL cache:
    // Skips CoInitialize(NULL) and creates builtin CLSID_ManualResetEvent in MTA.
    co_init = TRUE;
    cached = NULL;
    out = &g_sentinel;
    CHECK(ctx->get_instance(
              &co_init, &kCLSID_ManualResetEvent, &kIID_ISynchronize, &cached, &out) == S_OK);
    CHECK(co_init == TRUE);
    CHECK(cached != NULL);
    CHECK(out == (void *)cached && out != &g_sentinel);
    CHECK(((Z_IUnknown *)out)->lpVtbl->Release((Z_IUnknown *)out) == 1u);
    CHECK(((Z_IUnknown *)(void *)cached)->lpVtbl->Release((Z_IUnknown *)(void *)cached) == 0u);

    CoUninitialize();
    return 0u;
}

int main(void) {
    CHECK(sizeof(void *) == 8 && sizeof(HANDLE) == 8);

    HMODULE cryptui = LoadLibraryW(L"cryptui.dll");
    CHECK(cryptui != NULL);

    PFN_EnrollmentCOMObjectFactory_getInstance get_instance =
        (PFN_EnrollmentCOMObjectFactory_getInstance)(void *)GetProcAddress(
            cryptui, "EnrollmentCOMObjectFactory_getInstance");
    CHECK(get_instance != NULL);

    // ------------------------------------------------------------------
    // 1. ppvOut == NULL returns E_INVALIDARG with zero side effects
    // ------------------------------------------------------------------
    {
        MockUnk null_mock;
        init_mock_unk(&null_mock, 1);
        BOOL co_init = FALSE;
        IUnknown *cached = (IUnknown *)(void *)&null_mock.base;

        CHECK(get_instance(
                  &co_init, &kCLSID_ManualResetEvent, &kIID_ISynchronize, &cached, NULL) ==
              E_INVALIDARG);
        CHECK(co_init == FALSE);
        CHECK(cached == (IUnknown *)(void *)&null_mock.base);
        CHECK(null_mock.refs == 1);
        CHECK(null_mock.addref_calls == 0);
        CHECK(null_mock.release_calls == 0);
        CHECK(null_mock.qi_calls == 0);

        cached = NULL;
        CHECK(get_instance(
                  &co_init, &kCLSID_ManualResetEvent, &kIID_ISynchronize, &cached, NULL) ==
              E_INVALIDARG);
        CHECK(co_init == FALSE);
        CHECK(cached == NULL);
    }

    // ------------------------------------------------------------------
    // 2. Guest mock cache hits, unaligned pointers, and STA CoInitialize
    // ------------------------------------------------------------------
    {
        MockUnk mock1;
        init_mock_unk(&mock1, 1);

        // 2a. *pfCoInit != 0 skips CoInitialize on an uninitialized thread.
        BOOL co_init = TRUE;
        IUnknown *cached = (IUnknown *)(void *)&mock1.base;
        void *out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_Unknown598, &kIID_Unknown598, &cached, &out) == S_OK);
        CHECK(co_init == TRUE);
        CHECK(cached == (IUnknown *)(void *)&mock1.base);
        CHECK(out == (void *)&mock1.base);
        CHECK(mock1.refs == 2);
        CHECK(mock1.addref_calls == 1);
        CHECK(mock1.release_calls == 0);
        CHECK(mock1.qi_calls == 0);

        // Any nonzero *pfCoInit skips CoInitialize and preserves its value.
        co_init = 2;
        void *out2 = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_Unknown598, &kIID_Unknown598, &cached, &out2) == S_OK);
        CHECK(co_init == 2);
        CHECK(out2 == (void *)&mock1.base);
        CHECK(mock1.refs == 3);
        CHECK(mock1.addref_calls == 2);
        CHECK(mock1.release_calls == 0);

        // Unaligned pfCoInit / ppCached / ppvOut pointers on cache hit.
        unsigned char raw_init[6];
        unsigned char raw_cache[10];
        unsigned char raw_out[10];
        memset(raw_init, 0xA5, sizeof(raw_init));
        memset(raw_cache, 0xA5, sizeof(raw_cache));
        memset(raw_out, 0xA5, sizeof(raw_out));
        BOOL u_init = TRUE;
        IUnknown *u_cache = (IUnknown *)(void *)&mock1.base;
        void *u_out = &g_sentinel;
        memcpy(raw_init + 1, &u_init, sizeof(BOOL));
        memcpy(raw_cache + 1, &u_cache, sizeof(IUnknown *));
        memcpy(raw_out + 1, &u_out, sizeof(void *));
        CHECK(get_instance(
                  (BOOL *)(void *)(raw_init + 1),
                  &kCLSID_Unknown598,
                  &kIID_Unknown598,
                  (IUnknown **)(void *)(raw_cache + 1),
                  (void **)(void *)(raw_out + 1)) == S_OK);
        CHECK(raw_init[0] == 0xA5u && raw_init[5] == 0xA5u);
        CHECK(raw_cache[0] == 0xA5u && raw_cache[9] == 0xA5u);
        CHECK(raw_out[0] == 0xA5u && raw_out[9] == 0xA5u);
        memcpy(&u_out, raw_out + 1, sizeof(void *));
        CHECK(u_out == (void *)&mock1.base);
        CHECK(mock1.refs == 4);
        CHECK(mock1.addref_calls == 3);

        CHECK(((Z_IUnknown *)u_out)->lpVtbl->Release((Z_IUnknown *)u_out) == 3u);
        CHECK(((Z_IUnknown *)out2)->lpVtbl->Release((Z_IUnknown *)out2) == 2u);
        CHECK(((Z_IUnknown *)out)->lpVtbl->Release((Z_IUnknown *)out) == 1u);
        CHECK(mock1.refs == 1 && mock1.release_calls == 3);

        // 2b. First STA CoInitialize(NULL) via *pfCoInit == 0 returns S_OK
        // (proving sections 1 and 2a never initialized COM on this thread).
        co_init = FALSE;
        out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_Unknown598, &kIID_Unknown598, &cached, &out) == S_OK);
        CHECK(co_init == TRUE);
        CHECK(cached == (IUnknown *)(void *)&mock1.base);
        CHECK(out == (void *)&mock1.base);
        CHECK(mock1.refs == 2);
        CHECK(mock1.addref_calls == 4);
        CHECK(((Z_IUnknown *)out)->lpVtbl->Release((Z_IUnknown *)out) == 1u);

        // 2c. Already-STA thread with *pfCoInit == 0 and prior cache propagates
        // CoInitialize(NULL)'s S_FALSE while still setting *pfCoInit = 1 and AddRefing.
        co_init = FALSE;
        out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_Unknown598, &kIID_Unknown598, &cached, &out) == S_FALSE);
        CHECK(co_init == TRUE);
        CHECK(cached == (IUnknown *)(void *)&mock1.base);
        CHECK(out == (void *)&mock1.base);
        CHECK(mock1.refs == 2);
        CHECK(mock1.addref_calls == 5);
        CHECK(mock1.release_calls == 4);
        CHECK(((Z_IUnknown *)out)->lpVtbl->Release((Z_IUnknown *)out) == 1u);

        // Verify two balanced STA CoInitialize calls occurred (2b + 2c).
        CoUninitialize();
        CHECK(CoInitializeEx(NULL, COINIT_MULTITHREADED) == RPC_E_CHANGED_MODE);
        CoUninitialize();
        // Main thread apartment is now back to uninitialized; establish 1 STA ref.
        CHECK(CoInitialize(NULL) == S_OK);
    }

    // ------------------------------------------------------------------
    // 3. Dedicated MTA worker thread (RPC_E_CHANGED_MODE cleanup + bypass)
    // ------------------------------------------------------------------
    {
        MtaWorkerCtx ctx = { get_instance };
        HANDLE th = CreateThread(NULL, 0, mta_worker_proc, &ctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, INFINITE) == WAIT_OBJECT_0);
        DWORD exit_code = 99u;
        CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u);
        CHECK(CloseHandle(th));
    }

    // ------------------------------------------------------------------
    // 4. Actual creation with local COM builtin CLSID_ManualResetEvent
    // ------------------------------------------------------------------
    {
        // 4a. Already-STA with *pfCoInit == 0 and NULL cache: CoInitialize returns
        // S_FALSE, then CoCreateInstance succeeds with S_OK which overwrites hr.
        BOOL co_init = FALSE;
        IUnknown *cached = NULL;
        void *out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_ManualResetEvent, &kIID_ISynchronize, &cached, &out) == S_OK);
        CHECK(co_init == TRUE);
        CHECK(cached != NULL);
        CHECK(out == (void *)cached && out != &g_sentinel);

        // Exercise the created builtin COM object via ISynchronize & ISynchronizeHandle.
        Z_ISynchronize *sync = (Z_ISynchronize *)out;
        Z_ISynchronizeHandle *sh = NULL;
        CHECK(sync->lpVtbl->QueryInterface(sync, &kIID_ISynchronizeHandle, (void **)&sh) == S_OK);
        CHECK(sh != NULL && (void *)sh != (void *)sync);

        HANDLE ev_handle = NULL;
        CHECK(sh->lpVtbl->GetHandle(sh, &ev_handle) == S_OK && ev_handle != NULL);
        CHECK(WaitForSingleObject(ev_handle, 0u) == WAIT_TIMEOUT);
        CHECK(sync->lpVtbl->Signal(sync) == S_OK);
        CHECK(WaitForSingleObject(ev_handle, 0u) == WAIT_OBJECT_0);
        CHECK(sync->lpVtbl->Wait(sync, 0u, 0u) == S_OK);
        CHECK(sync->lpVtbl->Reset(sync) == S_OK);
        CHECK(WaitForSingleObject(ev_handle, 0u) == WAIT_TIMEOUT);
        CHECK(sh->lpVtbl->Release(sh) == 2u);

        // Second call hits the populated cache and returns the same instance.
        void *out2 = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_Unknown598, &kIID_Unknown598, &cached, &out2) == S_OK);
        CHECK(out2 == out && out2 == (void *)cached);

        // Exact refcount teardown: out2 (3->2), out (2->1), cached (1->0).
        CHECK(((Z_IUnknown *)out2)->lpVtbl->Release((Z_IUnknown *)out2) == 2u);
        CHECK(sync->lpVtbl->Release(sync) == 1u);
        CHECK(((Z_IUnknown *)(void *)cached)->lpVtbl->Release((Z_IUnknown *)(void *)cached) == 0u);
        cached = NULL;

        // Balance CoInitialize from 4a.
        CoUninitialize();

        // 4b. Builtin CLSID with unsupported IID: CoInitialize succeeds (*pfCoInit = 1),
        // CoCreateInstance fails E_NOINTERFACE, cache stays NULL, *ppvOut unchanged.
        co_init = FALSE;
        cached = NULL;
        out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_ManualResetEvent, &kIID_Unknown598, &cached, &out) ==
              E_NOINTERFACE);
        CHECK(co_init == TRUE);
        CHECK(cached == NULL);
        CHECK(out == &g_sentinel);
        CoUninitialize();

        // 4c. Unregistered CLSID fails REGDB_E_CLASSNOTREG, cache stays NULL, out unchanged.
        co_init = TRUE;
        cached = NULL;
        out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_Unknown598, &kIID_IUnknown, &cached, &out) ==
              REGDB_E_CLASSNOTREG);
        CHECK(cached == NULL);
        CHECK(out == &g_sentinel);
    }

    // ------------------------------------------------------------------
    // 5. Local guest IClassFactory via CoRegisterClassObject:
    //    verifies CLSCTX_INPROC_SERVER (1), pUnkOuter == NULL, riid pass-through,
    //    and strict hr == S_OK requirement with non-null failure Release + clear
    // ------------------------------------------------------------------
    {
        // 5a. CLSCTX_LOCAL_SERVER + REGCLS_SINGLEUSE must NOT match CLSCTX_INPROC_SERVER (1).
        MockFactory local_cf;
        init_mock_factory(&local_cf, S_OK, NULL);
        DWORD local_cookie = 0u;
        CHECK(CoRegisterClassObject(
                  &kCLSID_LocalOnly598,
                  (IUnknown *)(void *)&local_cf.base,
                  CLSCTX_LOCAL_SERVER,
                  REGCLS_SINGLEUSE,
                  &local_cookie) == S_OK);
        CHECK(local_cookie != 0u);

        BOOL co_init = TRUE;
        IUnknown *cached = NULL;
        void *out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_LocalOnly598, &kIID_Mock598, &cached, &out) ==
              REGDB_E_CLASSNOTREG);
        CHECK(local_cf.create_calls == 0);
        CHECK(cached == NULL);
        CHECK(out == &g_sentinel);
        CHECK(CoRevokeClassObject(local_cookie) == S_OK);
        CHECK(local_cf.refs == 1);

        // 5b. CLSCTX_INPROC_SERVER factory returning S_OK populates cache and AddRefs.
        MockUnk created_mock;
        init_mock_unk(&created_mock, 0);
        MockFactory inproc_cf;
        init_mock_factory(&inproc_cf, S_OK, &created_mock);
        DWORD inproc_cookie = 0u;
        CHECK(CoRegisterClassObject(
                  &kCLSID_GuestFactory598,
                  (IUnknown *)(void *)&inproc_cf.base,
                  CLSCTX_INPROC_SERVER,
                  REGCLS_MULTIPLEUSE,
                  &inproc_cookie) == S_OK);
        CHECK(inproc_cookie != 0u);

        co_init = TRUE;
        cached = NULL;
        out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_GuestFactory598, &kIID_Mock598, &cached, &out) == S_OK);
        CHECK(inproc_cf.create_calls == 1);
        CHECK(inproc_cf.last_outer == NULL);
        CHECK(guid_eq(&inproc_cf.last_riid, &kIID_Mock598));
        CHECK(cached == (IUnknown *)(void *)&created_mock.base);
        CHECK(out == (void *)&created_mock.base);
        CHECK(created_mock.refs == 2);
        CHECK(created_mock.addref_calls == 1);
        CHECK(created_mock.release_calls == 0);

        // Second call reuses cache without invoking CreateInstance again.
        void *out2 = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_GuestFactory598, &kIID_Mock598, &cached, &out2) == S_OK);
        CHECK(inproc_cf.create_calls == 1);
        CHECK(out2 == (void *)&created_mock.base);
        CHECK(created_mock.refs == 3);
        CHECK(created_mock.addref_calls == 2);
        CHECK(((Z_IUnknown *)out2)->lpVtbl->Release((Z_IUnknown *)out2) == 2u);
        CHECK(((Z_IUnknown *)out)->lpVtbl->Release((Z_IUnknown *)out) == 1u);
        CHECK(((Z_IUnknown *)(void *)cached)->lpVtbl->Release((Z_IUnknown *)(void *)cached) == 0u);
        cached = NULL;

        // 5c. Non-S_OK success (S_FALSE) from CoCreateInstance is rejected:
        // must Release non-null *ppCached, clear *ppCached = NULL, leave *ppvOut unchanged.
        MockUnk sfalse_mock;
        init_mock_unk(&sfalse_mock, 0);
        inproc_cf.next_hr = S_FALSE;
        inproc_cf.next_obj = &sfalse_mock;
        out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_GuestFactory598, &kIID_Mock598, &cached, &out) == S_FALSE);
        CHECK(inproc_cf.create_calls == 2);
        CHECK(cached == NULL);
        CHECK(out == &g_sentinel);
        CHECK(sfalse_mock.refs == 0);
        CHECK(sfalse_mock.addref_calls == 0);
        CHECK(sfalse_mock.release_calls == 1);

        // 5d. Failing HRESULT (E_FAIL) with non-null *ppCached also Releases & clears cache
        // and leaves *ppvOut unchanged.
        MockUnk efail_mock;
        init_mock_unk(&efail_mock, 0);
        inproc_cf.next_hr = E_FAIL;
        inproc_cf.next_obj = &efail_mock;
        out = &g_sentinel;
        CHECK(get_instance(
                  &co_init, &kCLSID_GuestFactory598, &kIID_Mock598, &cached, &out) == E_FAIL);
        CHECK(inproc_cf.create_calls == 3);
        CHECK(cached == NULL);
        CHECK(out == &g_sentinel);
        CHECK(efail_mock.refs == 0);
        CHECK(efail_mock.addref_calls == 0);
        CHECK(efail_mock.release_calls == 1);

        CHECK(CoRevokeClassObject(inproc_cookie) == S_OK);
        CHECK(inproc_cf.refs == 1);
    }

    CoUninitialize();
    CHECK(FreeLibrary(cryptui));

    puts("PASS zero_factory598");
    return 0;
}
