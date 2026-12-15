// Verified Win64 dynamic guest test for mscorwks.dll!IEE (.NET 2.0 CExecutionEngine):
// - IEE(void) -> IExecutionEngine * (process-wide singleton)
// - IExecutionEngine (IID {7af02dac-2a33-494b-a09f-25e00a93c6f8}, 31-slot vtable)
// - IEEMemoryManager (IID {17713b61-b59f-4e13-baaf-91623dc8adc0}, 14-slot vtable)
//
// Retail AMD64 reference: mscorwks.dll 2.0.50727 (ImageBase 0x6427f330000):
// - IEE (VA 0x6427f5dadf8): lazily constructs static 16-byte CExecutionEngine
//   holding ??_7CExecutionEngine@@6BIExecutionEngine@@@ (VA 0x6427f38ca70) at +0x00
//   and ??_7CExecutionEngine@@6BIEEMemoryManager@@@ (VA 0x6427f38cb70) at +0x08.
// - QueryInterface (VA 0x6427f551e70 / +8 thunk 0x6427f774ee8):
//   E_POINTER on NULL ppv; clears *ppv = NULL; IID_IExecutionEngine and IID_IUnknown
//   return primary IExecutionEngine *; IID_IEEMemoryManager returns secondary interface;
//   unknown IID returns E_NOINTERFACE.
// - AddRef / Release (VA 0x6427f833b90 / +8 thunk 0x6427f7747bc):
//   both return constant 1 for the static singleton.
// - TLS_GetValue / TLS_CheckValue / TLS_SetValue / TLS_ThreadDetaching,
//   Auto/Manual Events, Semaphores, anonymous Mutexes, Heap and non-executable
//   VirtualAlloc/VirtualQuery/VirtualFree via IEEMemoryManager.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

typedef struct Z_IExecutionEngine Z_IExecutionEngine;
typedef struct Z_IEEMemoryManager Z_IEEMemoryManager;

typedef void (WINAPI *PFN_Z_TLS_CALLBACK)(void *);

// Pinned .NET 2.0 mscorwks.dll IExecutionEngine vtable (VA 0x6427f38ca70, 31 slots).
typedef struct Z_IExecutionEngineVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_IExecutionEngine *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_IExecutionEngine *self);
    ULONG   (WINAPI *Release)(Z_IExecutionEngine *self);
    void    (WINAPI *TLS_AssociateCallback)(Z_IExecutionEngine *self, DWORD slot, PFN_Z_TLS_CALLBACK cb);
    DWORD   (WINAPI *TLS_GetMasterSlotIndex)(Z_IExecutionEngine *self);
    void *  (WINAPI *TLS_GetValue)(Z_IExecutionEngine *self, DWORD slot);
    BOOL    (WINAPI *TLS_CheckValue)(Z_IExecutionEngine *self, DWORD slot, void **pValue);
    void    (WINAPI *TLS_SetValue)(Z_IExecutionEngine *self, DWORD slot, void *pData);
    void    (WINAPI *TLS_ThreadDetaching)(Z_IExecutionEngine *self);
    void *  (WINAPI *CreateLock)(Z_IExecutionEngine *self, LPCSTR szTag, LPCSTR level, DWORD flags);
    void    (WINAPI *DestroyLock)(Z_IExecutionEngine *self, void *lock);
    void    (WINAPI *AcquireLock)(Z_IExecutionEngine *self, void *lock);
    void    (WINAPI *ReleaseLock)(Z_IExecutionEngine *self, void *lock);
    void *  (WINAPI *CreateAutoEvent)(Z_IExecutionEngine *self, BOOL bInitialState);
    void *  (WINAPI *CreateManualEvent)(Z_IExecutionEngine *self, BOOL bInitialState);
    void    (WINAPI *CloseEvent)(Z_IExecutionEngine *self, void *event);
    BOOL    (WINAPI *ClrSetEvent)(Z_IExecutionEngine *self, void *event);
    BOOL    (WINAPI *ClrResetEvent)(Z_IExecutionEngine *self, void *event);
    DWORD   (WINAPI *WaitForEvent)(Z_IExecutionEngine *self, void *event, DWORD dwMilliseconds, BOOL bAlertable);
    DWORD   (WINAPI *WaitForSingleObject)(Z_IExecutionEngine *self, HANDLE handle, DWORD dwMilliseconds);
    void *  (WINAPI *ClrCreateSemaphore)(Z_IExecutionEngine *self, DWORD dwInitial, DWORD dwMax);
    void    (WINAPI *ClrCloseSemaphore)(Z_IExecutionEngine *self, void *semaphore);
    DWORD   (WINAPI *ClrWaitForSemaphore)(Z_IExecutionEngine *self, void *semaphore, DWORD dwMilliseconds, BOOL bAlertable);
    BOOL    (WINAPI *ClrReleaseSemaphore)(Z_IExecutionEngine *self, void *semaphore, LONG lReleaseCount, LONG *lpPreviousCount);
    void *  (WINAPI *ClrCreateMutex)(Z_IExecutionEngine *self, LPSECURITY_ATTRIBUTES lpMutexAttributes, BOOL bInitialOwner, LPCWSTR lpName);
    DWORD   (WINAPI *ClrWaitForMutex)(Z_IExecutionEngine *self, void *mutex, DWORD dwMilliseconds, BOOL bAlertable);
    BOOL    (WINAPI *ClrReleaseMutex)(Z_IExecutionEngine *self, void *mutex);
    void    (WINAPI *ClrCloseMutex)(Z_IExecutionEngine *self, void *mutex);
    DWORD   (WINAPI *ClrSleepEx)(Z_IExecutionEngine *self, DWORD dwMilliseconds, BOOL bAlertable);
    BOOL    (WINAPI *ClrAllocationDisallowed)(Z_IExecutionEngine *self);
    void    (WINAPI *GetLastThrownObjectExceptionFromThread)(Z_IExecutionEngine *self, void **ppvException);
} Z_IExecutionEngineVtbl;

struct Z_IExecutionEngine {
    const Z_IExecutionEngineVtbl *lpVtbl;
};

// Pinned .NET 2.0 mscorwks.dll IEEMemoryManager vtable (VA 0x6427f38cb70, 14 slots).
typedef struct Z_IEEMemoryManagerVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_IEEMemoryManager *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_IEEMemoryManager *self);
    ULONG   (WINAPI *Release)(Z_IEEMemoryManager *self);
    void *  (WINAPI *ClrVirtualAlloc)(Z_IEEMemoryManager *self, void *lpAddress, SIZE_T dwSize, DWORD flAllocationType, DWORD flProtect);
    BOOL    (WINAPI *ClrVirtualFree)(Z_IEEMemoryManager *self, void *lpAddress, SIZE_T dwSize, DWORD dwFreeType);
    SIZE_T  (WINAPI *ClrVirtualQuery)(Z_IEEMemoryManager *self, const void *lpAddress, MEMORY_BASIC_INFORMATION *lpBuffer, SIZE_T dwLength);
    BOOL    (WINAPI *ClrVirtualProtect)(Z_IEEMemoryManager *self, void *lpAddress, SIZE_T dwSize, DWORD flNewProtect, DWORD *lpflOldProtect);
    HANDLE  (WINAPI *ClrGetProcessHeap)(Z_IEEMemoryManager *self);
    HANDLE  (WINAPI *ClrHeapCreate)(Z_IEEMemoryManager *self, DWORD flOptions, SIZE_T dwInitialSize, SIZE_T dwMaximumSize);
    BOOL    (WINAPI *ClrHeapDestroy)(Z_IEEMemoryManager *self, HANDLE hHeap);
    void *  (WINAPI *ClrHeapAlloc)(Z_IEEMemoryManager *self, HANDLE hHeap, DWORD dwFlags, SIZE_T dwBytes);
    BOOL    (WINAPI *ClrHeapFree)(Z_IEEMemoryManager *self, HANDLE hHeap, DWORD dwFlags, void *lpMem);
    BOOL    (WINAPI *ClrHeapValidate)(Z_IEEMemoryManager *self, HANDLE hHeap, DWORD dwFlags, const void *lpMem);
    HANDLE  (WINAPI *ClrGetProcessExecutableHeap)(Z_IEEMemoryManager *self);
} Z_IEEMemoryManagerVtbl;

struct Z_IEEMemoryManager {
    const Z_IEEMemoryManagerVtbl *lpVtbl;
};

// Pin every .NET 2.0 mscorwks.dll vtable slot offset (distinct from .NET 4 clr.dll).
_Static_assert(sizeof(Z_IExecutionEngineVtbl) == 0xF8, "IExecutionEngineVtbl size");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, QueryInterface) == 0x00, "EE::QI");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, AddRef) == 0x08, "EE::AddRef");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, Release) == 0x10, "EE::Release");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, TLS_AssociateCallback) == 0x18, "EE::TLS_AssociateCallback");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, TLS_GetMasterSlotIndex) == 0x20, "EE::TLS_GetMasterSlotIndex");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, TLS_GetValue) == 0x28, "EE::TLS_GetValue");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, TLS_CheckValue) == 0x30, "EE::TLS_CheckValue");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, TLS_SetValue) == 0x38, "EE::TLS_SetValue");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, TLS_ThreadDetaching) == 0x40, "EE::TLS_ThreadDetaching");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, CreateLock) == 0x48, "EE::CreateLock");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, DestroyLock) == 0x50, "EE::DestroyLock");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, AcquireLock) == 0x58, "EE::AcquireLock");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ReleaseLock) == 0x60, "EE::ReleaseLock");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, CreateAutoEvent) == 0x68, "EE::CreateAutoEvent");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, CreateManualEvent) == 0x70, "EE::CreateManualEvent");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, CloseEvent) == 0x78, "EE::CloseEvent");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrSetEvent) == 0x80, "EE::ClrSetEvent");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrResetEvent) == 0x88, "EE::ClrResetEvent");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, WaitForEvent) == 0x90, "EE::WaitForEvent");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, WaitForSingleObject) == 0x98, "EE::WaitForSingleObject");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrCreateSemaphore) == 0xA0, "EE::ClrCreateSemaphore");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrCloseSemaphore) == 0xA8, "EE::ClrCloseSemaphore");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrWaitForSemaphore) == 0xB0, "EE::ClrWaitForSemaphore");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrReleaseSemaphore) == 0xB8, "EE::ClrReleaseSemaphore");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrCreateMutex) == 0xC0, "EE::ClrCreateMutex");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrWaitForMutex) == 0xC8, "EE::ClrWaitForMutex");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrReleaseMutex) == 0xD0, "EE::ClrReleaseMutex");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrCloseMutex) == 0xD8, "EE::ClrCloseMutex");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrSleepEx) == 0xE0, "EE::ClrSleepEx");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, ClrAllocationDisallowed) == 0xE8, "EE::ClrAllocationDisallowed");
_Static_assert(offsetof(Z_IExecutionEngineVtbl, GetLastThrownObjectExceptionFromThread) == 0xF0, "EE::GetLastThrown");

_Static_assert(sizeof(Z_IEEMemoryManagerVtbl) == 0x70, "IEEMemoryManagerVtbl size");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, QueryInterface) == 0x00, "MM::QI");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, AddRef) == 0x08, "MM::AddRef");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, Release) == 0x10, "MM::Release");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrVirtualAlloc) == 0x18, "MM::ClrVirtualAlloc");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrVirtualFree) == 0x20, "MM::ClrVirtualFree");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrVirtualQuery) == 0x28, "MM::ClrVirtualQuery");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrVirtualProtect) == 0x30, "MM::ClrVirtualProtect");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrGetProcessHeap) == 0x38, "MM::ClrGetProcessHeap");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrHeapCreate) == 0x40, "MM::ClrHeapCreate");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrHeapDestroy) == 0x48, "MM::ClrHeapDestroy");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrHeapAlloc) == 0x50, "MM::ClrHeapAlloc");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrHeapFree) == 0x58, "MM::ClrHeapFree");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrHeapValidate) == 0x60, "MM::ClrHeapValidate");
_Static_assert(offsetof(Z_IEEMemoryManagerVtbl, ClrGetProcessExecutableHeap) == 0x68, "MM::ClrGetProcessExecutableHeap");

typedef Z_IExecutionEngine *(WINAPI *PFN_IEE)(void);

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xC0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIID_IExecutionEngine = {
    0x7AF02DACu, 0x2A33u, 0x494Bu,
    { 0xA0u, 0x9Fu, 0x25u, 0xE0u, 0x0Au, 0x93u, 0xC6u, 0xF8u }
};
static const GUID kIID_IEEMemoryManager = {
    0x17713B61u, 0xB59Fu, 0x4E13u,
    { 0xBAu, 0xAFu, 0x91u, 0x62u, 0x3Du, 0xC8u, 0xADu, 0xC0u }
};
static const GUID kIID_Unknown = {
    0x12345678u, 0x9ABCu, 0x4DEFu,
    { 0x81u, 0x23u, 0x45u, 0x67u, 0x89u, 0xABu, 0xCDu, 0xEFu }
};

// Predefined slots within MAX_PREDEFINED_TLS_SLOT (18), avoiding special CLR slots (0, 5, 9, 13).
#define Z_TLS_SLOT_A 2u
#define Z_TLS_SLOT_B 3u
#define Z_TLS_SLOT_C 11u

#define Z_WAIT_MS    5000u

static int g_marker_main_a1   = 101;
static int g_marker_main_a2   = 102;
static int g_marker_main_b    = 103;
static int g_marker_main_c    = 104;
static int g_marker_worker_a1 = 201;
static int g_marker_worker_a2 = 202;
static int g_marker_worker_b  = 203;
static int g_marker_sentinel  = 301;

static Z_IExecutionEngine *callback_engine;
static int fiber_ok;
static void WINAPI tls_fiber(void *parent) {
    Z_IExecutionEngine *ee = callback_engine;
    if (!ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A)) {
        ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_A, &g_marker_worker_a1);
        fiber_ok = ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_worker_a1;
    }
    SwitchToFiber(parent);
}

static DWORD WINAPI abandon_mutex(void *cookie) {
    Z_IExecutionEngine *ee = callback_engine;
    CHECK(ee->lpVtbl->ClrWaitForMutex(ee, cookie, 0, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrWaitForMutex(ee, cookie, 0, FALSE) == WAIT_OBJECT_0);
    return 0;
}
static volatile LONG callback_count;
static void *callback_args[3];

// DeleteTLS (28ca78/46e8d0) clears a slot before calling out. A write
// to an earlier slot must survive to the next pass.
static void WINAPI on_exit(void *arg) {
    Z_IExecutionEngine *ee = callback_engine;
    LONG n = InterlockedIncrement(&callback_count) - 1;
    DWORD slot = arg == &g_marker_worker_b ? Z_TLS_SLOT_B : Z_TLS_SLOT_A;
    void *out = &g_marker_sentinel;
    if (n >= 0 && n < 3 && ee->lpVtbl->TLS_CheckValue(ee, slot, &out) && out == NULL)
        callback_args[n] = arg;
    if (arg == &g_marker_worker_b && n == 1)
        ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_A, &g_marker_worker_a1);
}

static int is_zero_bytes(const BYTE *buf, size_t len) {
    for (size_t i = 0; i < len; ++i) {
        if (buf[i] != 0u) return 0;
    }
    return 1;
}

static void fill_pattern(BYTE *buf, size_t len, BYTE seed, BYTE step) {
    for (size_t i = 0; i < len; ++i) {
        buf[i] = (BYTE)(seed + (BYTE)(i * step));
    }
}

static int check_pattern(const BYTE *buf, size_t len, BYTE seed, BYTE step) {
    for (size_t i = 0; i < len; ++i) {
        if (buf[i] != (BYTE)(seed + (BYTE)(i * step))) return 0;
    }
    return 1;
}

typedef struct {
    PFN_IEE             pIEE;
    Z_IExecutionEngine *ee;
    HANDLE              ev_worker_set;
    HANDLE              ev_allow_detach;
    int                 ok;
} TlsWorkerCtx;

static DWORD WINAPI tls_worker_proc(LPVOID param) {
    TlsWorkerCtx *w = (TlsWorkerCtx *)param;
    Z_IExecutionEngine *ee = w->pIEE();
    CHECK(ee != NULL && ee == w->ee);

    // Fresh worker thread must not observe main thread's TLS slots.
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == NULL);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_B) == NULL);
    void *val = &g_marker_sentinel;
    CHECK(!ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_A, &val));
    CHECK(val == &g_marker_sentinel);

    // Detaching before any TLS allocation must be a safe no-op.
    ee->lpVtbl->TLS_ThreadDetaching(ee);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == NULL);
    CHECK(!ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_A, &val));
    CHECK(val == &g_marker_sentinel);

    // Populate worker-local slots and signal main while holding them live.
    ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_A, &g_marker_worker_a1);
    ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_B, &g_marker_worker_b);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_worker_a1);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_B) == &g_marker_worker_b);
    val = NULL;
    CHECK(ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_A, &val) != 0 && val == &g_marker_worker_a1);
    val = NULL;
    CHECK(ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_B, &val) != 0 && val == &g_marker_worker_b);

    CHECK(SetEvent(w->ev_worker_set));
    CHECK(WaitForSingleObject(w->ev_allow_detach, Z_WAIT_MS) == WAIT_OBJECT_0);

    // Slot 8 passes NULL to ThreadDetaching (571ae0 -> 273dc4).
    ee->lpVtbl->TLS_ThreadDetaching(ee);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_worker_a1);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_B) == &g_marker_worker_b);
    CHECK(callback_count == 0);

    ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_A, &g_marker_worker_a2);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_worker_a2);
    val = NULL;
    CHECK(ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_A, &val) != 0 && val == &g_marker_worker_a2);

    ee->lpVtbl->TLS_ThreadDetaching(ee);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_worker_a2);
    CHECK(callback_count == 0);

    w->ok = 1;
    return 0;
}

typedef struct {
    Z_IExecutionEngine *ee;
    void               *event_cookie;
    HANDLE              ev_ready;
    DWORD               wait_rc;
    int                 ok;
} EventWaitCtx;

static DWORD WINAPI event_wait_proc(LPVOID param) {
    EventWaitCtx *ctx = (EventWaitCtx *)param;
    CHECK(SetEvent(ctx->ev_ready));
    ctx->wait_rc = ctx->ee->lpVtbl->WaitForEvent(ctx->ee, ctx->event_cookie, Z_WAIT_MS, FALSE);
    CHECK(ctx->wait_rc == WAIT_OBJECT_0);
    ctx->ok = 1;
    return 0;
}

typedef struct {
    Z_IExecutionEngine *ee;
    void               *sem_cookie;
    HANDLE              ev_ready;
    DWORD               wait_rc;
    int                 ok;
} SemWaitCtx;

static DWORD WINAPI sem_wait_proc(LPVOID param) {
    SemWaitCtx *ctx = (SemWaitCtx *)param;
    CHECK(SetEvent(ctx->ev_ready));
    ctx->wait_rc = ctx->ee->lpVtbl->ClrWaitForSemaphore(ctx->ee, ctx->sem_cookie, Z_WAIT_MS, FALSE);
    CHECK(ctx->wait_rc == WAIT_OBJECT_0);
    ctx->ok = 1;
    return 0;
}

typedef struct {
    Z_IExecutionEngine *ee;
    void               *mtx_cookie;
    HANDLE              ev_step1_done;
    HANDLE              ev_step2_go;
    HANDLE              ev_step2_done;
    HANDLE              ev_step3_go;
    HANDLE              ev_worker_owns;
    HANDLE              ev_worker_release;
    int                 ok;
} MutexWorkerCtx;

static DWORD WINAPI mutex_worker_proc(LPVOID param) {
    MutexWorkerCtx *m = (MutexWorkerCtx *)param;

    // Step 1: main holds mutex with recursion count 2 -> try-wait times out, release fails.
    CHECK(m->ee->lpVtbl->ClrWaitForMutex(m->ee, m->mtx_cookie, 0u, FALSE) == WAIT_TIMEOUT);
    CHECK(m->ee->lpVtbl->ClrReleaseMutex(m->ee, m->mtx_cookie) == 0);
    CHECK(SetEvent(m->ev_step1_done));

    // Step 2: main released once (recursion count still 1) -> still contended.
    CHECK(WaitForSingleObject(m->ev_step2_go, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(m->ee->lpVtbl->ClrWaitForMutex(m->ee, m->mtx_cookie, 0u, FALSE) == WAIT_TIMEOUT);
    CHECK(m->ee->lpVtbl->ClrReleaseMutex(m->ee, m->mtx_cookie) == 0);
    CHECK(SetEvent(m->ev_step2_done));

    // Step 3: main released final count -> worker acquires and holds until signaled.
    CHECK(WaitForSingleObject(m->ev_step3_go, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(m->ee->lpVtbl->ClrWaitForMutex(m->ee, m->mtx_cookie, Z_WAIT_MS, FALSE) == WAIT_OBJECT_0);
    CHECK(SetEvent(m->ev_worker_owns));
    CHECK(WaitForSingleObject(m->ev_worker_release, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(m->ee->lpVtbl->ClrReleaseMutex(m->ee, m->mtx_cookie) != 0);

    m->ok = 1;
    return 0;
}

int main(void) {
    CHECK(sizeof(void *) == 8 && sizeof(SIZE_T) == 8 && sizeof(HANDLE) == 8);

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mscorwks = LoadLibraryW(L"mscorwks.dll");
    CHECK(k32 != NULL && mscorwks != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(mscorwks));

    // 1. Resolve IEE(void) and verify singleton identity.
    PFN_IEE pIEE = (PFN_IEE)(void *)GetProcAddress(mscorwks, "IEE");
    CHECK(pIEE != NULL);

    Z_IExecutionEngine *ee = pIEE();
    Z_IExecutionEngine *ee2 = pIEE();
    CHECK(ee != NULL && ee == ee2);
    CHECK(ee->lpVtbl != NULL);

    // 2. QueryInterface both ways (IExecutionEngine <-> IEEMemoryManager, IUnknown) and refcounts.
    CHECK(ee->lpVtbl->QueryInterface(ee, &kIID_IExecutionEngine, NULL) == E_POINTER);

    void *bad_out = &g_marker_sentinel;
    CHECK(ee->lpVtbl->QueryInterface(ee, &kIID_Unknown, &bad_out) == E_NOINTERFACE);
    CHECK(bad_out == NULL);

    void *unk_from_ee = NULL;
    CHECK(ee->lpVtbl->QueryInterface(ee, &kIID_IUnknown, &unk_from_ee) == S_OK);
    CHECK(unk_from_ee == (void *)ee);

    void *ee_qi = NULL;
    CHECK(ee->lpVtbl->QueryInterface(ee, &kIID_IExecutionEngine, &ee_qi) == S_OK);
    CHECK(ee_qi == (void *)ee);

    void *mm_raw = NULL;
    CHECK(ee->lpVtbl->QueryInterface(ee, &kIID_IEEMemoryManager, &mm_raw) == S_OK);
    CHECK(mm_raw == (BYTE *)ee + 8);
    Z_IEEMemoryManager *mm = (Z_IEEMemoryManager *)mm_raw;
    CHECK(mm->lpVtbl != NULL && (const void *)mm->lpVtbl != (const void *)ee->lpVtbl);

    // Query back from IEEMemoryManager.
    CHECK(mm->lpVtbl->QueryInterface(mm, &kIID_IEEMemoryManager, NULL) == E_POINTER);

    bad_out = &g_marker_sentinel;
    CHECK(mm->lpVtbl->QueryInterface(mm, &kIID_Unknown, &bad_out) == E_NOINTERFACE);
    CHECK(bad_out == NULL);

    void *mm_qi = NULL;
    CHECK(mm->lpVtbl->QueryInterface(mm, &kIID_IEEMemoryManager, &mm_qi) == S_OK);
    CHECK(mm_qi == (void *)mm);

    void *ee_from_mm = NULL;
    CHECK(mm->lpVtbl->QueryInterface(mm, &kIID_IExecutionEngine, &ee_from_mm) == S_OK);
    CHECK(ee_from_mm == (void *)ee);

    void *unk_from_mm = NULL;
    CHECK(mm->lpVtbl->QueryInterface(mm, &kIID_IUnknown, &unk_from_mm) == S_OK);
    CHECK(unk_from_mm == unk_from_ee);

    // Static singleton refcount semantics (mscorwks.dll VA 0x6427f833b90): AddRef & Release return 1.
    CHECK(ee->lpVtbl->AddRef(ee) == 1u);
    CHECK(ee->lpVtbl->Release(ee) == 1u);
    CHECK(mm->lpVtbl->AddRef(mm) == 1u);
    CHECK(mm->lpVtbl->Release(mm) == 1u);

    // Release every queried interface pointer plus extra Releases; singleton must remain alive.
    CHECK(ee->lpVtbl->Release((Z_IExecutionEngine *)unk_from_ee) == 1u);
    CHECK(ee->lpVtbl->Release((Z_IExecutionEngine *)ee_qi) == 1u);
    CHECK(mm->lpVtbl->Release((Z_IEEMemoryManager *)mm_qi) == 1u);
    CHECK(ee->lpVtbl->Release((Z_IExecutionEngine *)ee_from_mm) == 1u);
    CHECK(ee->lpVtbl->Release((Z_IExecutionEngine *)unk_from_mm) == 1u);
    CHECK(ee->lpVtbl->Release(ee) == 1u);
    CHECK(mm->lpVtbl->Release(mm) == 1u);
    CHECK(pIEE() == ee);
    CHECK(!ee->lpVtbl->ClrAllocationDisallowed(ee));
    void *exception = &g_marker_sentinel;
    ee->lpVtbl->GetLastThrownObjectExceptionFromThread(ee, &exception);
    CHECK(exception == NULL);

    // 3. TLS GetValue / SetValue / CheckValue, thread isolation, and explicit TLS_ThreadDetaching.
    DWORD master = ee->lpVtbl->TLS_GetMasterSlotIndex(ee);
    CHECK(master != TLS_OUT_OF_INDEXES && TlsGetValue(master) == NULL);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == NULL);
    void *tls_out = &g_marker_sentinel;
    CHECK(!ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_A, &tls_out));
    CHECK(tls_out == &g_marker_sentinel);

    // Safe no-op detach before any TLS allocation on main thread.
    ee->lpVtbl->TLS_ThreadDetaching(ee);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == NULL);
    CHECK(!ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_A, &tls_out));
    CHECK(tls_out == &g_marker_sentinel);

    ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_A, &g_marker_main_a1);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_main_a1);
    tls_out = NULL;
    CHECK(ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_A, &tls_out) != 0);
    CHECK(tls_out == &g_marker_main_a1);

    // Untouched sibling slot on an initialized thread returns NULL (and TRUE from CheckValue).
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_B) == NULL);
    tls_out = &g_marker_sentinel;
    CHECK(ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_B, &tls_out) != 0);
    CHECK(tls_out == NULL);

    // Set slot B, overwrite slot A, and clear slot C back to NULL.
    ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_B, &g_marker_main_b);
    ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_A, &g_marker_main_a2);
    ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_C, &g_marker_main_c);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_main_a2);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_B) == &g_marker_main_b);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_C) == &g_marker_main_c);
    ee->lpVtbl->TLS_SetValue(ee, Z_TLS_SLOT_C, NULL);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_C) == NULL);
    tls_out = &g_marker_sentinel;
    CHECK(ee->lpVtbl->TLS_CheckValue(ee, Z_TLS_SLOT_C, &tls_out) != 0 && tls_out == NULL);

    // The low nibble of TlsThreadTypeFlag enables the direct TLS cache.
    ee->lpVtbl->TLS_SetValue(ee, 13, (void *)(uintptr_t)1);
    CHECK(ee->lpVtbl->TLS_GetMasterSlotIndex(ee) == master);
    void **block = (void **)TlsGetValue(master);
    CHECK(block && block[Z_TLS_SLOT_A] == &g_marker_main_a2 && block[Z_TLS_SLOT_B] == &g_marker_main_b);
    CHECK(!TlsFree(master));
    callback_engine = ee;
    ee->lpVtbl->TLS_AssociateCallback(ee, Z_TLS_SLOT_A, on_exit);
    ee->lpVtbl->TLS_AssociateCallback(ee, Z_TLS_SLOT_B, on_exit);
    TlsWorkerCtx tls_w;
    memset(&tls_w, 0, sizeof(tls_w));
    tls_w.pIEE = pIEE;
    tls_w.ee = ee;
    tls_w.ev_worker_set = CreateEventW(NULL, TRUE, FALSE, NULL);
    tls_w.ev_allow_detach = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(tls_w.ev_worker_set != NULL && tls_w.ev_allow_detach != NULL);

    HANDLE h_tls_worker = CreateThread(NULL, 0, tls_worker_proc, &tls_w, 0, NULL);
    CHECK(h_tls_worker != NULL);
    CHECK(WaitForSingleObject(tls_w.ev_worker_set, Z_WAIT_MS) == WAIT_OBJECT_0);

    // While worker holds its own TLS values, main thread's values remain isolated.
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_main_a2);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_B) == &g_marker_main_b);
    CHECK(SetEvent(tls_w.ev_allow_detach));

    CHECK(ee->lpVtbl->WaitForSingleObject(ee, h_tls_worker, Z_WAIT_MS) == WAIT_OBJECT_0);
    DWORD exit_code = 1u;
    CHECK(GetExitCodeThread(h_tls_worker, &exit_code) && exit_code == 0u && tls_w.ok == 1);
    CHECK(callback_count == 3);
    CHECK(callback_args[0] == &g_marker_worker_a2);
    CHECK(callback_args[1] == &g_marker_worker_b);
    CHECK(callback_args[2] == &g_marker_worker_a1);
    ee->lpVtbl->TLS_AssociateCallback(ee, Z_TLS_SLOT_A, NULL);
    ee->lpVtbl->TLS_AssociateCallback(ee, Z_TLS_SLOT_B, NULL);
    CHECK(CloseHandle(h_tls_worker));
    CHECK(CloseHandle(tls_w.ev_worker_set));
    CHECK(CloseHandle(tls_w.ev_allow_detach));

    // Worker's explicit TLS_ThreadDetaching and exit must not disturb main thread's TLS.
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_main_a2);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_B) == &g_marker_main_b);

    ee->lpVtbl->TLS_ThreadDetaching(ee);
    CHECK(TlsGetValue(master) == block);
    CHECK(ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_main_a2);
    void *parent = ConvertThreadToFiber(NULL);
    CHECK(parent);
    void *child = CreateFiber(0, tls_fiber, parent);
    CHECK(child);
    SwitchToFiber(child);
    CHECK(fiber_ok && ee->lpVtbl->TLS_GetValue(ee, Z_TLS_SLOT_A) == &g_marker_main_a2);
    DeleteFiber(child);
    CHECK(ConvertFiberToThread());
    CHECK(TlsGetValue(master) == block);
    void *lock = ee->lpVtbl->CreateLock(ee, "guest", NULL, 1);
    CHECK(lock != NULL);
    ee->lpVtbl->AcquireLock(ee, lock);
    ee->lpVtbl->AcquireLock(ee, lock);
    ee->lpVtbl->ReleaseLock(ee, lock);
    ee->lpVtbl->ReleaseLock(ee, lock);
    ee->lpVtbl->DestroyLock(ee, lock);
    CHECK(ee->lpVtbl->ClrSleepEx(ee, 0, FALSE) == 0);

    // 4. Auto-reset and manual-reset events (non-alertable waits).
    CHECK(ee->lpVtbl->ClrSetEvent(ee, NULL) == 0);
    CHECK(ee->lpVtbl->ClrResetEvent(ee, NULL) == 0);
    ee->lpVtbl->CloseEvent(ee, NULL);

    // Auto-reset initially nonsignaled.
    void *ev_auto = ee->lpVtbl->CreateAutoEvent(ee, FALSE);
    CHECK(ev_auto != NULL);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_auto, 0u, FALSE) == WAIT_TIMEOUT);
    CHECK(ee->lpVtbl->ClrSetEvent(ee, ev_auto) != 0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_auto, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_auto, 0u, FALSE) == WAIT_TIMEOUT);
    CHECK(ee->lpVtbl->ClrSetEvent(ee, ev_auto) != 0);
    CHECK(ee->lpVtbl->ClrResetEvent(ee, ev_auto) != 0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_auto, 0u, FALSE) == WAIT_TIMEOUT);

    // Cross-thread wakeup on auto-reset event consumes the signal.
    EventWaitCtx ev_w;
    memset(&ev_w, 0, sizeof(ev_w));
    ev_w.ee = ee;
    ev_w.event_cookie = ev_auto;
    ev_w.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev_w.ev_ready != NULL);
    HANDLE h_ev_w = CreateThread(NULL, 0, event_wait_proc, &ev_w, 0, NULL);
    CHECK(h_ev_w != NULL);
    CHECK(WaitForSingleObject(ev_w.ev_ready, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrSetEvent(ee, ev_auto) != 0);
    CHECK(WaitForSingleObject(h_ev_w, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(h_ev_w, &exit_code) && exit_code == 0u && ev_w.ok == 1);
    CHECK(CloseHandle(h_ev_w));
    CHECK(CloseHandle(ev_w.ev_ready));
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_auto, 0u, FALSE) == WAIT_TIMEOUT);
    ee->lpVtbl->CloseEvent(ee, ev_auto);

    // Auto-reset initially signaled.
    void *ev_auto_sig = ee->lpVtbl->CreateAutoEvent(ee, TRUE);
    CHECK(ev_auto_sig != NULL);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_auto_sig, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_auto_sig, 0u, FALSE) == WAIT_TIMEOUT);
    ee->lpVtbl->CloseEvent(ee, ev_auto_sig);

    // Manual-reset initially nonsignaled: stays signaled until ClrResetEvent, wakes multiple waiters.
    void *ev_man = ee->lpVtbl->CreateManualEvent(ee, FALSE);
    CHECK(ev_man != NULL);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_man, 0u, FALSE) == WAIT_TIMEOUT);
    CHECK(ee->lpVtbl->ClrSetEvent(ee, ev_man) != 0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_man, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_man, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrResetEvent(ee, ev_man) != 0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_man, 0u, FALSE) == WAIT_TIMEOUT);

    EventWaitCtx man_w1, man_w2;
    memset(&man_w1, 0, sizeof(man_w1));
    memset(&man_w2, 0, sizeof(man_w2));
    man_w1.ee = ee;
    man_w1.event_cookie = ev_man;
    man_w1.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    man_w2.ee = ee;
    man_w2.event_cookie = ev_man;
    man_w2.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(man_w1.ev_ready != NULL && man_w2.ev_ready != NULL);

    HANDLE h_mw1 = CreateThread(NULL, 0, event_wait_proc, &man_w1, 0, NULL);
    HANDLE h_mw2 = CreateThread(NULL, 0, event_wait_proc, &man_w2, 0, NULL);
    CHECK(h_mw1 != NULL && h_mw2 != NULL);
    CHECK(WaitForSingleObject(man_w1.ev_ready, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(man_w2.ev_ready, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrSetEvent(ee, ev_man) != 0);
    CHECK(WaitForSingleObject(h_mw1, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h_mw2, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(h_mw1, &exit_code) && exit_code == 0u && man_w1.ok == 1);
    CHECK(GetExitCodeThread(h_mw2, &exit_code) && exit_code == 0u && man_w2.ok == 1);
    CHECK(CloseHandle(h_mw1));
    CHECK(CloseHandle(h_mw2));
    CHECK(CloseHandle(man_w1.ev_ready));
    CHECK(CloseHandle(man_w2.ev_ready));
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_man, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrResetEvent(ee, ev_man) != 0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_man, 0u, FALSE) == WAIT_TIMEOUT);
    ee->lpVtbl->CloseEvent(ee, ev_man);

    // Manual-reset initially signaled.
    void *ev_man_sig = ee->lpVtbl->CreateManualEvent(ee, TRUE);
    CHECK(ev_man_sig != NULL);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_man_sig, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_man_sig, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrResetEvent(ee, ev_man_sig) != 0);
    CHECK(ee->lpVtbl->WaitForEvent(ee, ev_man_sig, 0u, FALSE) == WAIT_TIMEOUT);
    ee->lpVtbl->CloseEvent(ee, ev_man_sig);

    // 5. Semaphore: initial/max counts, lpPreviousCount, over-release failure, cross-thread wakeup.
    void *sem = ee->lpVtbl->ClrCreateSemaphore(ee, 1u, 3u);
    CHECK(sem != NULL);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem, 0u, FALSE) == WAIT_TIMEOUT);

    LONG prev_cnt = -1;
    CHECK(ee->lpVtbl->ClrReleaseSemaphore(ee, sem, 2, &prev_cnt) != 0 && prev_cnt == 0);
    prev_cnt = -1;
    CHECK(ee->lpVtbl->ClrReleaseSemaphore(ee, sem, 1, &prev_cnt) != 0 && prev_cnt == 2);

    // Exceeding dwMax (3) or non-positive release count must fail without corrupting count.
    CHECK(ee->lpVtbl->ClrReleaseSemaphore(ee, sem, 1, &prev_cnt) == 0);
    CHECK(ee->lpVtbl->ClrReleaseSemaphore(ee, sem, 0, &prev_cnt) == 0);

    // Drain all 3 permits.
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem, 0u, FALSE) == WAIT_TIMEOUT);

    // Optional lpPreviousCount == NULL.
    CHECK(ee->lpVtbl->ClrReleaseSemaphore(ee, sem, 1, NULL) != 0);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem, 0u, FALSE) == WAIT_TIMEOUT);

    // Cross-thread semaphore wakeup.
    SemWaitCtx sem_w;
    memset(&sem_w, 0, sizeof(sem_w));
    sem_w.ee = ee;
    sem_w.sem_cookie = sem;
    sem_w.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(sem_w.ev_ready != NULL);
    HANDLE h_sem_w = CreateThread(NULL, 0, sem_wait_proc, &sem_w, 0, NULL);
    CHECK(h_sem_w != NULL);
    CHECK(WaitForSingleObject(sem_w.ev_ready, Z_WAIT_MS) == WAIT_OBJECT_0);
    prev_cnt = -1;
    CHECK(ee->lpVtbl->ClrReleaseSemaphore(ee, sem, 1, &prev_cnt) != 0 && prev_cnt == 0);
    CHECK(WaitForSingleObject(h_sem_w, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(h_sem_w, &exit_code) && exit_code == 0u && sem_w.ok == 1);
    CHECK(CloseHandle(h_sem_w));
    CHECK(CloseHandle(sem_w.ev_ready));
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem, 0u, FALSE) == WAIT_TIMEOUT);
    ee->lpVtbl->ClrCloseSemaphore(ee, sem);

    // Zero-initial semaphore.
    void *sem0 = ee->lpVtbl->ClrCreateSemaphore(ee, 0u, 2u);
    CHECK(sem0 != NULL);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem0, 0u, FALSE) == WAIT_TIMEOUT);
    prev_cnt = -1;
    CHECK(ee->lpVtbl->ClrReleaseSemaphore(ee, sem0, 2, &prev_cnt) != 0 && prev_cnt == 0);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem0, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem0, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrWaitForSemaphore(ee, sem0, 0u, FALSE) == WAIT_TIMEOUT);
    ee->lpVtbl->ClrCloseSemaphore(ee, sem0);

    // 6. Anonymous mutex: initial ownership, recursion, cross-thread contention and handoff.
    void *mtx_owned = ee->lpVtbl->ClrCreateMutex(ee, NULL, TRUE, NULL);
    CHECK(mtx_owned != NULL);
    // Recursive acquisition on owning thread raises recursion count to 2.
    CHECK(ee->lpVtbl->ClrWaitForMutex(ee, mtx_owned, 0u, FALSE) == WAIT_OBJECT_0);

    MutexWorkerCtx mtx_w;
    memset(&mtx_w, 0, sizeof(mtx_w));
    mtx_w.ee = ee;
    mtx_w.mtx_cookie = mtx_owned;
    mtx_w.ev_step1_done = CreateEventW(NULL, TRUE, FALSE, NULL);
    mtx_w.ev_step2_go = CreateEventW(NULL, TRUE, FALSE, NULL);
    mtx_w.ev_step2_done = CreateEventW(NULL, TRUE, FALSE, NULL);
    mtx_w.ev_step3_go = CreateEventW(NULL, TRUE, FALSE, NULL);
    mtx_w.ev_worker_owns = CreateEventW(NULL, TRUE, FALSE, NULL);
    mtx_w.ev_worker_release = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(mtx_w.ev_step1_done && mtx_w.ev_step2_go && mtx_w.ev_step2_done &&
          mtx_w.ev_step3_go && mtx_w.ev_worker_owns && mtx_w.ev_worker_release);

    HANDLE h_mtx_w = CreateThread(NULL, 0, mutex_worker_proc, &mtx_w, 0, NULL);
    CHECK(h_mtx_w != NULL);
    CHECK(WaitForSingleObject(mtx_w.ev_step1_done, Z_WAIT_MS) == WAIT_OBJECT_0);

    // First release drops recursion count from 2 to 1; worker still cannot acquire.
    CHECK(ee->lpVtbl->ClrReleaseMutex(ee, mtx_owned) != 0);
    CHECK(SetEvent(mtx_w.ev_step2_go));
    CHECK(WaitForSingleObject(mtx_w.ev_step2_done, Z_WAIT_MS) == WAIT_OBJECT_0);

    // Second release relinquishes ownership; extra release must fail.
    CHECK(ee->lpVtbl->ClrReleaseMutex(ee, mtx_owned) != 0);
    CHECK(ee->lpVtbl->ClrReleaseMutex(ee, mtx_owned) == 0);
    CHECK(SetEvent(mtx_w.ev_step3_go));
    CHECK(WaitForSingleObject(mtx_w.ev_worker_owns, Z_WAIT_MS) == WAIT_OBJECT_0);

    // While worker owns the mutex, main thread sees contention and cannot release.
    CHECK(ee->lpVtbl->ClrWaitForMutex(ee, mtx_owned, 0u, FALSE) == WAIT_TIMEOUT);
    CHECK(ee->lpVtbl->ClrReleaseMutex(ee, mtx_owned) == 0);
    CHECK(SetEvent(mtx_w.ev_worker_release));
    CHECK(WaitForSingleObject(h_mtx_w, Z_WAIT_MS) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(h_mtx_w, &exit_code) && exit_code == 0u && mtx_w.ok == 1);
    CHECK(CloseHandle(h_mtx_w));
    CHECK(CloseHandle(mtx_w.ev_step1_done));
    CHECK(CloseHandle(mtx_w.ev_step2_go));
    CHECK(CloseHandle(mtx_w.ev_step2_done));
    CHECK(CloseHandle(mtx_w.ev_step3_go));
    CHECK(CloseHandle(mtx_w.ev_worker_owns));
    CHECK(CloseHandle(mtx_w.ev_worker_release));

    // Re-acquire after worker released, then clean up.
    CHECK(ee->lpVtbl->ClrWaitForMutex(ee, mtx_owned, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrReleaseMutex(ee, mtx_owned) != 0);
    ee->lpVtbl->ClrCloseMutex(ee, mtx_owned);

    // Initially unowned anonymous mutex.
    void *mtx_free = ee->lpVtbl->ClrCreateMutex(ee, NULL, FALSE, NULL);
    CHECK(mtx_free != NULL);
    CHECK(ee->lpVtbl->ClrReleaseMutex(ee, mtx_free) == 0);
    CHECK(ee->lpVtbl->ClrWaitForMutex(ee, mtx_free, 0u, FALSE) == WAIT_OBJECT_0);
    CHECK(ee->lpVtbl->ClrReleaseMutex(ee, mtx_free) != 0);
    HANDLE owner = CreateThread(NULL, 0, abandon_mutex, mtx_free, 0, NULL);
    CHECK(owner && WaitForSingleObject(owner, Z_WAIT_MS) == WAIT_OBJECT_0);
    DWORD owner_result = 1;
    CHECK(GetExitCodeThread(owner, &owner_result) && owner_result == 0);
    CHECK(CloseHandle(owner));
    CHECK(ee->lpVtbl->ClrWaitForMutex(ee, mtx_free, 0, FALSE) == WAIT_ABANDONED);
    CHECK(ee->lpVtbl->ClrReleaseMutex(ee, mtx_free) != 0);
    CHECK(!ee->lpVtbl->ClrReleaseMutex(ee, mtx_free));
    ee->lpVtbl->ClrCloseMutex(ee, mtx_free);

    // 7. IEEMemoryManager heap operations (process heap and private non-executable heap).
    HANDLE proc_heap = mm->lpVtbl->ClrGetProcessHeap(mm);
    CHECK(proc_heap != NULL && proc_heap == GetProcessHeap());
    HMODULE shim_heap = LoadLibraryW(L"mscoree.dll");
    CHECK(shim_heap != NULL);
    HANDLE (WINAPI *get_exec_heap)(void) =
        (HANDLE (WINAPI *)(void))(void *)GetProcAddress(shim_heap, "GetProcessExecutableHeap");
    CHECK(get_exec_heap != NULL);
    HANDLE code_heap = mm->lpVtbl->ClrGetProcessExecutableHeap(mm);
    CHECK(code_heap && code_heap != proc_heap && code_heap == get_exec_heap());
    BYTE *code_buf = mm->lpVtbl->ClrHeapAlloc(mm, code_heap, HEAP_ZERO_MEMORY, 256u);
    CHECK(code_buf && code_buf[255] == 0);
    CHECK(mm->lpVtbl->ClrHeapValidate(mm, code_heap, 0, code_buf));
    CHECK(mm->lpVtbl->ClrHeapFree(mm, code_heap, 0, code_buf));
    CHECK(mm->lpVtbl->ClrHeapCreate(mm, 0x40000u, 0, 0) == NULL);

    BYTE *hp1 = (BYTE *)mm->lpVtbl->ClrHeapAlloc(mm, proc_heap, 0u, 128u);
    CHECK(hp1 != NULL);
    fill_pattern(hp1, 128u, 0x31u, 5u);
    CHECK(check_pattern(hp1, 128u, 0x31u, 5u));
    CHECK(mm->lpVtbl->ClrHeapValidate(mm, proc_heap, 0u, hp1) != 0);
    CHECK(mm->lpVtbl->ClrHeapFree(mm, proc_heap, 0u, hp1) != 0);

    BYTE *hp2 = (BYTE *)mm->lpVtbl->ClrHeapAlloc(mm, proc_heap, HEAP_ZERO_MEMORY, 256u);
    CHECK(hp2 != NULL && is_zero_bytes(hp2, 256u));
    fill_pattern(hp2, 256u, 0xA5u, 3u);
    CHECK(check_pattern(hp2, 256u, 0xA5u, 3u));
    CHECK(mm->lpVtbl->ClrHeapFree(mm, proc_heap, 0u, hp2) != 0);

    HANDLE priv_heap = mm->lpVtbl->ClrHeapCreate(mm, 0u, 0u, 0u);
    CHECK(priv_heap != NULL && priv_heap != proc_heap);
    CHECK(mm->lpVtbl->ClrHeapValidate(mm, priv_heap, 0u, NULL) != 0);

    BYTE *pa = (BYTE *)mm->lpVtbl->ClrHeapAlloc(mm, priv_heap, 0u, 96u);
    BYTE *pb = (BYTE *)mm->lpVtbl->ClrHeapAlloc(mm, priv_heap, HEAP_ZERO_MEMORY, 512u);
    CHECK(pa != NULL && pb != NULL && pa != pb);
    CHECK(is_zero_bytes(pb, 512u));
    fill_pattern(pa, 96u, 0x17u, 7u);
    fill_pattern(pb, 512u, 0x63u, 11u);
    CHECK(check_pattern(pa, 96u, 0x17u, 7u));
    CHECK(check_pattern(pb, 512u, 0x63u, 11u));
    CHECK(mm->lpVtbl->ClrHeapValidate(mm, priv_heap, 0u, pa) != 0);
    CHECK(mm->lpVtbl->ClrHeapValidate(mm, priv_heap, 0u, pb) != 0);
    CHECK(mm->lpVtbl->ClrHeapFree(mm, priv_heap, 0u, pa) != 0);
    CHECK(mm->lpVtbl->ClrHeapFree(mm, priv_heap, 0u, pb) != 0);
    CHECK(mm->lpVtbl->ClrHeapDestroy(mm, priv_heap) != 0);

    // 8. IEEMemoryManager non-executable VirtualAlloc / VirtualQuery / VirtualFree.
    CHECK(mm->lpVtbl->ClrVirtualAlloc(mm, NULL, 0u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) == NULL);
    CHECK(mm->lpVtbl->ClrVirtualFree(mm, NULL, 0u, MEM_RELEASE) == 0);

    // 8a. Direct MEM_RESERVE | MEM_COMMIT with PAGE_READWRITE (64 KiB, aligned for 4 KiB & 16 KiB pages).
    BYTE *vm1 = (BYTE *)mm->lpVtbl->ClrVirtualAlloc(
        mm, NULL, 0x10000u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(vm1 != NULL);
    CHECK(is_zero_bytes(vm1, 0x10000u));
    fill_pattern(vm1, 0x10000u, 0x2Du, 13u);
    CHECK(check_pattern(vm1, 0x10000u, 0x2Du, 13u));

    MEMORY_BASIC_INFORMATION mbi;
    memset(&mbi, 0xCC, sizeof(mbi));
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm1, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.BaseAddress == vm1);
    CHECK(mbi.AllocationBase == vm1);
    CHECK(mbi.RegionSize >= 0x10000u);
    CHECK(mbi.State == MEM_COMMIT);
    CHECK(mbi.Protect == PAGE_READWRITE);
    CHECK(mbi.Type == MEM_PRIVATE);

    memset(&mbi, 0xCC, sizeof(mbi));
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm1 + 0x4000u, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.AllocationBase == vm1);
    CHECK(mbi.State == MEM_COMMIT);
    CHECK(mbi.Protect == PAGE_READWRITE);
    CHECK(mbi.Type == MEM_PRIVATE);

    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm1, &mbi, sizeof(mbi) - 1u) == 0u);
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm1, NULL, sizeof(mbi)) == 0u);
    DWORD old = 0;
    CHECK(mm->lpVtbl->ClrVirtualProtect(mm, vm1, 0x4000, PAGE_READONLY, &old));
    CHECK(old == PAGE_READWRITE);
    CHECK(!mm->lpVtbl->ClrVirtualProtect(mm, vm1, 0x4000, PAGE_EXECUTE_READ, &old));
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm1, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.Protect == PAGE_READONLY);
    CHECK(mm->lpVtbl->ClrVirtualProtect(mm, vm1, 0x4000, PAGE_READWRITE, &old));
    CHECK(old == PAGE_READONLY);

    CHECK(mm->lpVtbl->ClrVirtualFree(mm, vm1, 0u, MEM_RELEASE) != 0);
    memset(&mbi, 0xCC, sizeof(mbi));
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm1, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.State == MEM_FREE);

    // 8b. Two-step MEM_RESERVE (PAGE_NOACCESS) -> MEM_COMMIT (PAGE_READWRITE) -> MEM_DECOMMIT -> MEM_RELEASE.
    BYTE *vm2 = (BYTE *)mm->lpVtbl->ClrVirtualAlloc(
        mm, NULL, 0x20000u, MEM_RESERVE, PAGE_NOACCESS);
    CHECK(vm2 != NULL);
    memset(&mbi, 0xCC, sizeof(mbi));
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm2, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.BaseAddress == vm2);
    CHECK(mbi.AllocationBase == vm2);
    CHECK(mbi.RegionSize >= 0x20000u);
    CHECK(mbi.State == MEM_RESERVE);
    CHECK(mbi.AllocationProtect == PAGE_NOACCESS);
    CHECK(mbi.Type == MEM_PRIVATE);

    BYTE *vm2_commit = (BYTE *)mm->lpVtbl->ClrVirtualAlloc(
        mm, vm2, 0x10000u, MEM_COMMIT, PAGE_READWRITE);
    CHECK(vm2_commit == vm2);
    CHECK(is_zero_bytes(vm2, 0x10000u));
    fill_pattern(vm2, 0x10000u, 0x7Au, 17u);
    CHECK(check_pattern(vm2, 0x10000u, 0x7Au, 17u));

    memset(&mbi, 0xCC, sizeof(mbi));
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm2, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.BaseAddress == vm2);
    CHECK(mbi.AllocationBase == vm2);
    CHECK(mbi.RegionSize == 0x10000u);
    CHECK(mbi.State == MEM_COMMIT);
    CHECK(mbi.Protect == PAGE_READWRITE);
    CHECK(mbi.Type == MEM_PRIVATE);

    memset(&mbi, 0xCC, sizeof(mbi));
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm2 + 0x10000u, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.BaseAddress == vm2 + 0x10000u);
    CHECK(mbi.AllocationBase == vm2);
    CHECK(mbi.RegionSize >= 0x10000u);
    CHECK(mbi.State == MEM_RESERVE);
    CHECK(mbi.Type == MEM_PRIVATE);

    CHECK(mm->lpVtbl->ClrVirtualFree(mm, vm2, 0x10000u, MEM_DECOMMIT) != 0);
    memset(&mbi, 0xCC, sizeof(mbi));
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm2, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.State == MEM_RESERVE);

    CHECK(mm->lpVtbl->ClrVirtualFree(mm, vm2, 0u, MEM_RELEASE) != 0);
    memset(&mbi, 0xCC, sizeof(mbi));
    CHECK(mm->lpVtbl->ClrVirtualQuery(mm, vm2, &mbi, sizeof(mbi)) == sizeof(mbi));
    CHECK(mbi.State == MEM_FREE);

    puts("PASS zero_engine558");
    return 0;
}
