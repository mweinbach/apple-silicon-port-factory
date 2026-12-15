// Isolated Win64 guest test for mscorwks.dll!NGenCreateNGenWorker:
// - NGenCreateNGenWorker(ICorSvcWorker **, ILocalServerLifetime *, ICorSvcLogger *) -> HRESULT
// - Custom ILocalServerLifetime (not IUnknown): slot 0 Lock(this), slot 1 Unlock(this)
// - ICorSvcWorker ({d1047bc2-67c0-400c-a94c-e64446a67fbe}): QI / IUnknown identity /
//   unknown IID rejection / AddRef & Release counts / slot 3 SetPriority(DWORD)
//
// Retail AMD64 reference: mscorwks.dll 2.0.50727 (ImageBase 0x6427f330000):
// - NGenCreateNGenWorker (RVA 0x27fa3c): stores ILocalServerLifetime *, calls
//   SvcLogger::SetSvcLogger(pLogger), then CCorSvcWorker::CreateObject(IID_ICorSvcWorker, ppWorker).
// - CCorSvcWorker::CCorSvcWorker (RVA 0x27fd54): calls g_pLocalServerLifetime->Lock() (slot 0).
// - CCorSvcWorker::~CCorSvcWorker (RVA 0x29b668): calls g_pLocalServerLifetime->Unlock() (slot 1).
// - CCorSvcWorker::QueryInterface (RVA 0x21734c): E_POINTER on NULL ppv; S_OK + AddRef for
//   IID_IUnknown and IID_ICorSvcWorker (both return primary interface); clears *ppv and returns
//   E_NOINTERFACE for unknown IIDs.
// - CCorSvcWorker::AddRef (RVA 0x26ba88) / Release (RVA 0x29b768): atomic refcount; final
//   Release returning 0 destroys CCorSvcWorker and invokes Unlock().
// - CCorSvcWorker::SetPriority (RVA 0x2af1a0, slot 3): calls SetPriorityClass(GetCurrentProcess(),
//   dwPriorityClass); returns S_OK on success or HRESULT_FROM_WIN32(GetLastError()) on failure.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

typedef struct Z_IUnknown Z_IUnknown;
typedef struct Z_IUnknownVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_IUnknown *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_IUnknown *self);
    ULONG   (WINAPI *Release)(Z_IUnknown *self);
} Z_IUnknownVtbl;

struct Z_IUnknown {
    const Z_IUnknownVtbl *lpVtbl;
};

typedef struct Z_ICorSvcWorker Z_ICorSvcWorker;
typedef struct Z_ICorSvcWorkerVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_ICorSvcWorker *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_ICorSvcWorker *self);
    ULONG   (WINAPI *Release)(Z_ICorSvcWorker *self);
    HRESULT (WINAPI *SetPriority)(Z_ICorSvcWorker *self, DWORD priority);
    void *optimize, *remove;
    HRESULT (WINAPI *DisplayNativeImages)(Z_ICorSvcWorker *self, LPCWSTR name);
    void *dependencies;
    HRESULT (WINAPI *Stop)(Z_ICorSvcWorker *self);
} Z_ICorSvcWorkerVtbl;

struct Z_ICorSvcWorker {
    const Z_ICorSvcWorkerVtbl *lpVtbl;
};

typedef struct Z_ILocalServerLifetime Z_ILocalServerLifetime;
typedef struct Z_ILocalServerLifetimeVtbl {
    void (WINAPI *Lock)(Z_ILocalServerLifetime *self);
    void (WINAPI *Unlock)(Z_ILocalServerLifetime *self);
} Z_ILocalServerLifetimeVtbl;

struct Z_ILocalServerLifetime {
    const Z_ILocalServerLifetimeVtbl *lpVtbl;
};

typedef struct Z_TestLifetime {
    Z_ILocalServerLifetime base;
    volatile LONG active;
    volatile LONG lock_calls;
    volatile LONG unlock_calls;
    Z_ILocalServerLifetime *last_lock_self;
    Z_ILocalServerLifetime *last_unlock_self;
} Z_TestLifetime;

_Static_assert(sizeof(Z_IUnknownVtbl) == 0x18, "IUnknownVtbl size");
_Static_assert(offsetof(Z_IUnknownVtbl, QueryInterface) == 0x00, "IUnknown::QI");
_Static_assert(offsetof(Z_IUnknownVtbl, AddRef) == 0x08, "IUnknown::AddRef");
_Static_assert(offsetof(Z_IUnknownVtbl, Release) == 0x10, "IUnknown::Release");

_Static_assert(sizeof(Z_ICorSvcWorkerVtbl) == 0x48, "ICorSvcWorkerVtbl size");
_Static_assert(offsetof(Z_ICorSvcWorkerVtbl, QueryInterface) == 0x00, "ICorSvcWorker::QI");
_Static_assert(offsetof(Z_ICorSvcWorkerVtbl, AddRef) == 0x08, "ICorSvcWorker::AddRef");
_Static_assert(offsetof(Z_ICorSvcWorkerVtbl, Release) == 0x10, "ICorSvcWorker::Release");
_Static_assert(offsetof(Z_ICorSvcWorkerVtbl, SetPriority) == 0x18, "ICorSvcWorker::SetPriority");

_Static_assert(sizeof(Z_ILocalServerLifetimeVtbl) == 0x10, "ILocalServerLifetimeVtbl size");
_Static_assert(offsetof(Z_ILocalServerLifetimeVtbl, Lock) == 0x00, "ILocalServerLifetime::Lock");
_Static_assert(offsetof(Z_ILocalServerLifetimeVtbl, Unlock) == 0x08, "ILocalServerLifetime::Unlock");
_Static_assert(offsetof(Z_TestLifetime, base) == 0x00, "TestLifetime base offset");

typedef HRESULT (WINAPI *PFN_NGenCreateNGenWorker)(
    Z_ICorSvcWorker **ppWorker,
    Z_ILocalServerLifetime *pLifetime,
    void *pLogger
);

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};

static const GUID kIID_ICorSvcWorker = {
    0xD1047BC2u, 0x67C0u, 0x400Cu,
    { 0xA9u, 0x4Cu, 0xE6u, 0x44u, 0x46u, 0xA6u, 0x7Fu, 0xBEu }
};

static const GUID kIID_Unknown593 = {
    0x59301234u, 0x5678u, 0x49ABu,
    { 0x8Cu, 0xDEu, 0x01u, 0x23u, 0x45u, 0x67u, 0x89u, 0xABu }
};

static int g_sentinel = 593;

static void WINAPI test_lifetime_lock(Z_ILocalServerLifetime *self) {
    Z_TestLifetime *lt = (Z_TestLifetime *)self;
    InterlockedIncrement(&lt->active);
    InterlockedIncrement(&lt->lock_calls);
    lt->last_lock_self = self;
}

static void WINAPI test_lifetime_unlock(Z_ILocalServerLifetime *self) {
    Z_TestLifetime *lt = (Z_TestLifetime *)self;
    InterlockedDecrement(&lt->active);
    InterlockedIncrement(&lt->unlock_calls);
    lt->last_unlock_self = self;
}

static const Z_ILocalServerLifetimeVtbl kTestLifetimeVtbl = {
    test_lifetime_lock,
    test_lifetime_unlock,
};

static void init_lifetime(Z_TestLifetime *lt) {
    memset(lt, 0, sizeof(*lt));
    lt->base.lpVtbl = &kTestLifetimeVtbl;
}

int main(void) {
    CHECK(sizeof(void *) == 8 && sizeof(HANDLE) == 8);

    HMODULE mscorwks = LoadLibraryW(L"mscorwks.dll");
    CHECK(mscorwks != NULL);

    PFN_NGenCreateNGenWorker create_worker =
        (PFN_NGenCreateNGenWorker)(void *)GetProcAddress(mscorwks, "NGenCreateNGenWorker");
    CHECK(create_worker != NULL);

    // 1. NULL out-parameter returns E_POINTER with balanced lifetime locks.
    Z_TestLifetime lt_null;
    init_lifetime(&lt_null);
    CHECK(create_worker(NULL, &lt_null.base, NULL) == E_POINTER);
    CHECK(lt_null.active == 0);
    CHECK(lt_null.lock_calls == lt_null.unlock_calls);
    if (lt_null.lock_calls > 0) {
        CHECK(lt_null.last_lock_self == &lt_null.base);
        CHECK(lt_null.last_unlock_self == &lt_null.base);
    }

    // 2. Create worker with custom non-IUnknown lifetime and NULL logger.
    Z_TestLifetime lt1;
    init_lifetime(&lt1);
    Z_ICorSvcWorker *worker = (Z_ICorSvcWorker *)(void *)&g_sentinel;
    CHECK(create_worker(&worker, &lt1.base, NULL) == S_OK);
    CHECK(worker != NULL && worker != (Z_ICorSvcWorker *)(void *)&g_sentinel);
    CHECK(worker->lpVtbl != NULL);
    CHECK(lt1.active == 1);
    CHECK(lt1.lock_calls == 1);
    CHECK(lt1.unlock_calls == 0);
    CHECK(lt1.last_lock_self == &lt1.base);
    CHECK(lt1.last_unlock_self == NULL);

    // 3. QueryInterface validation: NULL ppv, unknown IID rejection, worker IID, IUnknown identity.
    CHECK(worker->lpVtbl->QueryInterface(worker, &kIID_ICorSvcWorker, NULL) == E_POINTER);
    CHECK(worker->lpVtbl->QueryInterface(worker, &kIID_IUnknown, NULL) == E_POINTER);

    void *bad_out = &g_sentinel;
    CHECK(worker->lpVtbl->QueryInterface(worker, &kIID_Unknown593, &bad_out) == E_NOINTERFACE);
    CHECK(bad_out == NULL);

    Z_ICorSvcWorker *worker_qi = NULL;
    CHECK(worker->lpVtbl->QueryInterface(worker, &kIID_ICorSvcWorker, (void **)&worker_qi) == S_OK);
    CHECK(worker_qi != NULL && worker_qi == worker);

    Z_IUnknown *unk_from_worker = NULL;
    CHECK(worker->lpVtbl->QueryInterface(worker, &kIID_IUnknown, (void **)&unk_from_worker) == S_OK);
    CHECK(unk_from_worker != NULL && (void *)unk_from_worker == (void *)worker);

    Z_IUnknown *unk_from_qi = NULL;
    CHECK(worker_qi->lpVtbl->QueryInterface(worker_qi, &kIID_IUnknown, (void **)&unk_from_qi) == S_OK);
    CHECK(unk_from_qi == unk_from_worker);

    Z_ICorSvcWorker *worker_from_unk = NULL;
    CHECK(unk_from_worker->lpVtbl->QueryInterface(
              unk_from_worker, &kIID_ICorSvcWorker, (void **)&worker_from_unk) == S_OK);
    CHECK(worker_from_unk == worker);

    bad_out = &g_sentinel;
    CHECK(unk_from_worker->lpVtbl->QueryInterface(
              unk_from_worker, &kIID_Unknown593, &bad_out) == E_NOINTERFACE);
    CHECK(bad_out == NULL);

    // 4. AddRef / Release counts; lifetime stays locked until final Release hits 0.
    // Active references: worker(1), worker_qi(2), unk_from_worker(3), unk_from_qi(4), worker_from_unk(5).
    CHECK(worker->lpVtbl->AddRef(worker) == 6u);
    CHECK(unk_from_worker->lpVtbl->AddRef(unk_from_worker) == 7u);
    CHECK(lt1.active == 1 && lt1.lock_calls == 1 && lt1.unlock_calls == 0);

    CHECK(unk_from_worker->lpVtbl->Release(unk_from_worker) == 6u);
    CHECK(worker->lpVtbl->Release(worker) == 5u);
    CHECK(worker_from_unk->lpVtbl->Release(worker_from_unk) == 4u);
    CHECK(unk_from_qi->lpVtbl->Release(unk_from_qi) == 3u);
    CHECK(unk_from_worker->lpVtbl->Release(unk_from_worker) == 2u);
    CHECK(worker_qi->lpVtbl->Release(worker_qi) == 1u);
    CHECK(lt1.active == 1 && lt1.lock_calls == 1 && lt1.unlock_calls == 0);

    // 5. SetPriority (slot 3) updates guest current process priority class and restores initial.
    HANDLE self_proc = GetCurrentProcess();
    DWORD initial_prio = GetPriorityClass(self_proc);
    CHECK(initial_prio != 0u);

    DWORD first_prio = (initial_prio == BELOW_NORMAL_PRIORITY_CLASS)
        ? IDLE_PRIORITY_CLASS
        : BELOW_NORMAL_PRIORITY_CLASS;
    DWORD second_prio = (first_prio == IDLE_PRIORITY_CLASS)
        ? ABOVE_NORMAL_PRIORITY_CLASS
        : IDLE_PRIORITY_CLASS;

    CHECK(worker->lpVtbl->SetPriority(worker, first_prio) == S_OK);
    CHECK(GetPriorityClass(self_proc) == first_prio);

    CHECK(worker->lpVtbl->SetPriority(worker, second_prio) == S_OK);
    CHECK(GetPriorityClass(self_proc) == second_prio);

    CHECK(worker->lpVtbl->SetPriority(worker, 0x00000001u) ==
          HRESULT_FROM_WIN32(ERROR_INVALID_PARAMETER));
    CHECK(GetPriorityClass(self_proc) == second_prio);

    CHECK(worker->lpVtbl->SetPriority(worker, initial_prio) == S_OK);
    CHECK(GetPriorityClass(self_proc) == initial_prio);
    CHECK(worker->lpVtbl->DisplayNativeImages(worker, NULL) == S_OK);
    CHECK(worker->lpVtbl->DisplayNativeImages(worker, L"") == E_INVALIDARG);
    CHECK(worker->lpVtbl->Stop(worker) == S_OK && lt1.active == 1);
    CHECK(worker->lpVtbl->DisplayNativeImages(worker, L"Missing593") == S_OK);

    // 6. Final Release drops refcount to 0 and invokes ILocalServerLifetime::Unlock.
    CHECK(worker->lpVtbl->Release(worker) == 0u);
    CHECK(lt1.active == 0);
    CHECK(lt1.lock_calls == 1);
    CHECK(lt1.unlock_calls == 1);
    CHECK(lt1.last_unlock_self == &lt1.base);

    // 7. Concurrent workers accumulate lifetime locks and release independently.
    Z_ICorSvcWorker *w1 = NULL;
    Z_ICorSvcWorker *w2 = NULL;
    CHECK(create_worker(&w1, &lt1.base, NULL) == S_OK && w1 != NULL);
    CHECK(lt1.active == 1 && lt1.lock_calls == 2 && lt1.unlock_calls == 1);

    CHECK(create_worker(&w2, &lt1.base, NULL) == S_OK && w2 != NULL && w2 != w1);
    CHECK(lt1.active == 2 && lt1.lock_calls == 3 && lt1.unlock_calls == 1);

    CHECK(w2->lpVtbl->AddRef(w2) == 2u);
    CHECK(w1->lpVtbl->AddRef(w1) == 2u);
    CHECK(w1->lpVtbl->Release(w1) == 1u);
    CHECK(lt1.active == 2 && lt1.unlock_calls == 1);

    CHECK(w1->lpVtbl->Release(w1) == 0u);
    CHECK(lt1.active == 1 && lt1.unlock_calls == 2);

    CHECK(w2->lpVtbl->Release(w2) == 1u);
    CHECK(lt1.active == 1 && lt1.unlock_calls == 2);

    CHECK(w2->lpVtbl->Release(w2) == 0u);
    CHECK(lt1.active == 0 && lt1.unlock_calls == 3);

    // 8. Sequential worker with a distinct lifetime instance binds and unlocks the new instance.
    Z_TestLifetime lt2;
    init_lifetime(&lt2);
    Z_ICorSvcWorker *w3 = NULL;
    CHECK(create_worker(&w3, &lt2.base, NULL) == S_OK && w3 != NULL);
    CHECK(lt2.active == 1 && lt2.lock_calls == 1 && lt2.unlock_calls == 0);
    CHECK(lt2.last_lock_self == &lt2.base);
    CHECK(lt1.active == 0 && lt1.lock_calls == 3 && lt1.unlock_calls == 3);

    CHECK(w3->lpVtbl->Release(w3) == 0u);
    CHECK(lt2.active == 0 && lt2.lock_calls == 1 && lt2.unlock_calls == 1);
    CHECK(lt2.last_unlock_self == &lt2.base);
    CHECK(lt1.active == 0 && lt1.lock_calls == 3 && lt1.unlock_calls == 3);

    puts("PASS zero_worker593");
    return 0;
}
