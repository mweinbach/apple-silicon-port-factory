// Dynamic Win64 guest test for retail-verified mf!MFCreatePMPHost
// (caller-created process-local queue resources only; no protected content or
// remote hosting).
//
// Retail AMD64 mfcore.dll 10.0.22621.382 evidence:
// - Export MFCreatePMPHost(IMFPMPServerLock*, LPCWSTR prefix, IMFPMPHost**) ->
//   CPMPHost::CreateInstance -> CPMPHost::Initialize -> CPMPHost::OpenEventQueue
// - Queue prefix Q = prefix + L"/SessionToEngine":
//   * OpenEventW(0x1f0003, FALSE, Q + L"/header") signaled
//   * OpenFileMappingW(0xf001f, FALSE, Q), map 0x28 bytes, read DWORD at +0x1c,
//     remap exact bounded size
//   * Open/create Q + L"/write" (manual-reset, initially signaled event) and
//     Q + L"/read" (semaphore, initial 0, max 0x7fffffff)
// - Interfaces & GUIDs:
//   * IUnknown:           {00000000-0000-0000-c000-000000000046}
//   * IMFPMPHost:         {f70ca1a9-fdc7-4782-b994-adffb1c98606}
//   * IMFPMPHostInternal: {f2b256ec-b3c7-4c9a-b20c-af31bdc375fd}
//   * IMFGetService:      {fa993888-4383-415a-a930-dd472a8cf6f7}
//   * MF_PMP_SERVICE:     {2f00c90c-d2cf-4278-8b6a-d077fac3a25f}
// - CPMPHost::IMFPMPHostInternal vtable:
//   * slot 3: LockProcess   -> delegates to IMFPMPServerLock slot 3, or MF_E_SHUTDOWN
//   * slot 4: UnlockProcess -> delegates to IMFPMPServerLock slot 4, or MF_E_SHUTDOWN
//   * slot 6: Shutdown      -> transitions host to shut-down state (returns S_OK)
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>

#define HR_FILE_NOT_FOUND   ((HRESULT)0x80070002u)
#define LOCAL_MF_E_SHUTDOWN ((HRESULT)0xC00D3E85u)
#define QUEUE_MAPPING_BYTES 4096u
#define QUEUE_SIZE_OFFSET   0x1cu

typedef HRESULT (WINAPI *PFN_MFCreatePMPHost)(
    void *pLock,
    LPCWSTR pszPrefix,
    void **ppHost);

static const GUID LOCAL_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID LOCAL_IID_IMFPMPHost = {
    0xf70ca1a9u, 0xfdc7u, 0x4782u,
    {0xb9, 0x94, 0xad, 0xff, 0xb1, 0xc9, 0x86, 0x06}
};
static const GUID LOCAL_IID_IMFPMPHostInternal = {
    0xf2b256ecu, 0xb3c7u, 0x4c9au,
    {0xb2, 0x0c, 0xaf, 0x31, 0xbd, 0xc3, 0x75, 0xfd}
};
static const GUID LOCAL_IID_IMFGetService = {
    0xfa993888u, 0x4383u, 0x415au,
    {0xa9, 0x30, 0xdd, 0x47, 0x2a, 0x8c, 0xf6, 0xf7}
};
static const GUID LOCAL_MF_PMP_SERVICE = {
    0x2f00c90cu, 0xd2cfu, 0x4278u,
    {0x8b, 0x6a, 0xd0, 0x77, 0xfa, 0xc3, 0xa2, 0x5f}
};
static const GUID CLSID_RESOLVER = {
    0x90eab60f, 0xe43a, 0x4188, {0xbc,0xc4,0xe4,0x7f,0xdf,0x04,0x86,0x8c}
};
static const GUID IID_RESOLVER = {
    0xfbe5a32d, 0xa497, 0x4b61, {0xbb,0x85,0x97,0xb1,0xa8,0x48,0xa6,0xe3}
};
static const GUID CLSID_AUDIO_ACTIVATE = {
    0xd23e6476, 0xb104, 0x4707, {0x81,0xcb,0xe1,0xca,0x19,0xa0,0x70,0x16}
};
static const GUID IID_ACTIVATE = {
    0x7fee9e9a, 0x4a89, 0x47a6, {0x89,0x9c,0xb6,0xa5,0x3a,0x70,0xfb,0x67}
};
static const GUID LOCAL_IID_BOGUS = {
    0x12345678u, 0x9abcu, 0x4defu,
    {0x91, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef}
};

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

typedef struct UnkMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *iface, REFIID riid, void **ppv);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *iface);
    ULONG   (STDMETHODCALLTYPE *Release)(void *iface);
} UnkMiniVtbl;

typedef struct UnkMini {
    const UnkMiniVtbl *lpVtbl;
} UnkMini;

typedef struct PmpHostMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *iface, REFIID riid, void **ppv);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *iface);
    ULONG   (STDMETHODCALLTYPE *Release)(void *iface);
    HRESULT (STDMETHODCALLTYPE *LockProcess)(void *iface);
    HRESULT (STDMETHODCALLTYPE *UnlockProcess)(void *iface);
    HRESULT (STDMETHODCALLTYPE *CreateObjectByCLSID)(void *, REFCLSID, void *, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *Shutdown)(void *iface);
    void *CreateSession_unused;
    HRESULT (STDMETHODCALLTYPE *GetSession)(void *, void **);
} PmpHostMiniVtbl;

typedef struct PmpHostMini {
    const PmpHostMiniVtbl *lpVtbl;
} PmpHostMini;

typedef struct GetServiceMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *iface, REFIID riid, void **ppv);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *iface);
    ULONG   (STDMETHODCALLTYPE *Release)(void *iface);
    HRESULT (STDMETHODCALLTYPE *GetService)(
        void *iface,
        REFGUID guidService,
        REFIID riid,
        void **ppvObject);
} GetServiceMiniVtbl;

typedef struct GetServiceMini {
    const GetServiceMiniVtbl *lpVtbl;
} GetServiceMini;

typedef struct TestServerLockVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *iface, REFIID riid, void **ppv);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *iface);
    ULONG   (STDMETHODCALLTYPE *Release)(void *iface);
    HRESULT (STDMETHODCALLTYPE *LockProcess)(void *iface);
    HRESULT (STDMETHODCALLTYPE *UnlockProcess)(void *iface);
} TestServerLockVtbl;

typedef struct TestServerLock {
    const TestServerLockVtbl *lpVtbl;
    volatile LONG refs;
    volatile LONG addref_calls;
    volatile LONG release_calls;
    volatile LONG lock_calls;
    volatile LONG unlock_calls;
    PmpHostMini *shutdown_during_lock;
    HRESULT nested_shutdown;
} TestServerLock;

static ULONG STDMETHODCALLTYPE test_lock_addref(void *iface) {
    TestServerLock *self = (TestServerLock *)iface;
    InterlockedIncrement(&self->addref_calls);
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG STDMETHODCALLTYPE test_lock_release(void *iface) {
    TestServerLock *self = (TestServerLock *)iface;
    InterlockedIncrement(&self->release_calls);
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT STDMETHODCALLTYPE test_lock_qi(void *iface, REFIID riid, void **ppv) {
    if (!ppv) {
        return E_POINTER;
    }
    *ppv = NULL;
    if (!riid) {
        return E_INVALIDARG;
    }
    if (guid_eq(riid, &LOCAL_IID_IUnknown)) {
        *ppv = iface;
        test_lock_addref(iface);
        return S_OK;
    }
    return E_NOINTERFACE;
}

static HRESULT STDMETHODCALLTYPE test_lock_lock_process(void *iface) {
    TestServerLock *self = (TestServerLock *)iface;
    InterlockedIncrement(&self->lock_calls);
    if (self->shutdown_during_lock) {
        PmpHostMini *host = self->shutdown_during_lock;
        self->nested_shutdown = host->lpVtbl->Shutdown(host);
    }
    return E_FAIL; // CPMPHost ignores the lock's return register.
}

static HRESULT STDMETHODCALLTYPE test_lock_unlock_process(void *iface) {
    TestServerLock *self = (TestServerLock *)iface;
    InterlockedIncrement(&self->unlock_calls);
    return S_OK;
}

static const TestServerLockVtbl TEST_LOCK_VTBL = {
    test_lock_qi,
    test_lock_addref,
    test_lock_release,
    test_lock_lock_process,
    test_lock_unlock_process
};

static void init_test_lock(TestServerLock *lock) {
    lock->lpVtbl = &TEST_LOCK_VTBL;
    lock->refs = 1;
    lock->addref_calls = 0;
    lock->release_calls = 0;
    lock->lock_calls = 0;
    lock->unlock_calls = 0;
    lock->shutdown_during_lock = NULL;
    lock->nested_shutdown = E_FAIL;
}

static void append_wstr(WCHAR *dst, size_t cap, const WCHAR *src) {
    size_t dlen = wcslen(dst);
    size_t slen = wcslen(src);
    if (dlen + slen + 1u <= cap) {
        memcpy(dst + dlen, src, (slen + 1u) * sizeof(WCHAR));
    }
}

static void append_u32_dec(WCHAR *dst, size_t cap, uint32_t value) {
    WCHAR rev[16];
    size_t n = 0u;
    do {
        rev[n++] = (WCHAR)(L'0' + (value % 10u));
        value /= 10u;
    } while (value != 0u);
    WCHAR tmp[17];
    for (size_t i = 0u; i < n; ++i) {
        tmp[i] = rev[n - 1u - i];
    }
    tmp[n] = L'\0';
    append_wstr(dst, cap, tmp);
}

typedef struct QueueNames {
    WCHAR prefix[128];
    WCHAR queue[128];
    WCHAR header[128];
    WCHAR write_ev[128];
    WCHAR read_sem[128];
} QueueNames;

static void build_queue_names(QueueNames *out, const WCHAR *tag, uint32_t pid) {
    memset(out, 0, sizeof(*out));
    append_wstr(out->prefix, 128u, L"zero_pmp530_");
    append_wstr(out->prefix, 128u, tag);
    append_wstr(out->prefix, 128u, L"_");
    append_u32_dec(out->prefix, 128u, pid);

    append_wstr(out->queue, 128u, out->prefix);
    append_wstr(out->queue, 128u, L"/SessionToEngine");

    append_wstr(out->header, 128u, out->queue);
    append_wstr(out->header, 128u, L"/header");

    append_wstr(out->write_ev, 128u, out->queue);
    append_wstr(out->write_ev, 128u, L"/write");

    append_wstr(out->read_sem, 128u, out->queue);
    append_wstr(out->read_sem, 128u, L"/read");
}

static void *qi_identity_unk(void *iface) {
    UnkMini *u = (UnkMini *)iface;
    void *unk = NULL;
    if (u->lpVtbl->QueryInterface(iface, &LOCAL_IID_IUnknown, &unk) != S_OK) {
        return NULL;
    }
    return unk;
}

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll");
    CHECK(mf != NULL);

    PFN_MFCreatePMPHost pMFCreatePMPHost =
        (PFN_MFCreatePMPHost)(void *)GetProcAddress(mf, "MFCreatePMPHost");
    CHECK(pMFCreatePMPHost != NULL);

    uint32_t pid = (uint32_t)GetCurrentProcessId();
    void *sentinel = (void *)(uintptr_t)0xdeadbeef12345678ULL;
    TestServerLock lock;
    QueueNames names;

    // Without a ready header the local implementation refuses to block.
    build_queue_names(&names, L"nomap", pid);
    init_test_lock(&lock);
    void *out_fail = sentinel;
    HRESULT hr = pMFCreatePMPHost(&lock, names.prefix, &out_fail);
    CHECK(hr == HR_FILE_NOT_FOUND);
    CHECK(out_fail == sentinel);
    CHECK(lock.refs == 1);
    CHECK(lock.addref_calls == lock.release_calls);
    CHECK(lock.lock_calls == 0 && lock.unlock_calls == 0);

    // OpenEventQueue logs a missing section but returns S_OK (0x75bc4).
    // The host still delegates to its lock, with no queue signaling objects.
    HANDLE ev_header1 = CreateEventW(NULL, TRUE, TRUE, names.header);
    CHECK(ev_header1 != NULL);
    void *disconnected = NULL;
    CHECK(pMFCreatePMPHost(&lock, names.prefix, &disconnected) == S_OK);
    CHECK(disconnected && lock.refs == 2);
    CHECK(OpenEventW(0x1f0003u, FALSE, names.write_ev) == NULL);
    CHECK(OpenSemaphoreW(0x1f0003u, FALSE, names.read_sem) == NULL);
    PmpHostMini *partial = (PmpHostMini *)disconnected;
    lock.shutdown_during_lock = partial;
    CHECK(partial->lpVtbl->LockProcess(partial) == S_OK);
    CHECK(lock.nested_shutdown == S_OK && lock.refs == 1);
    CHECK(partial->lpVtbl->UnlockProcess(partial) == LOCAL_MF_E_SHUTDOWN);
    CHECK(partial->lpVtbl->Release(partial) == 0);
    CHECK(lock.addref_calls == lock.release_calls);
    CHECK(CloseHandle(ev_header1));

    // 2. Full caller-created process-local queue: signaled /header event +
    //    4096-byte shared mapping with total size DWORD at +0x1c.
    build_queue_names(&names, L"ok", pid);
    HANDLE ev_header2 = CreateEventW(NULL, TRUE, TRUE, names.header);
    CHECK(ev_header2 != NULL);

    HANDLE hmap2 = CreateFileMappingW(
        INVALID_HANDLE_VALUE,
        NULL,
        PAGE_READWRITE,
        0u,
        QUEUE_MAPPING_BYTES,
        names.queue);
    CHECK(hmap2 != NULL);

    BYTE *view2 = (BYTE *)MapViewOfFile(
        hmap2,
        FILE_MAP_ALL_ACCESS,
        0u,
        0u,
        QUEUE_MAPPING_BYTES);
    CHECK(view2 != NULL);
    memset(view2, 0, QUEUE_MAPPING_BYTES);
    uint32_t map_size = QUEUE_MAPPING_BYTES;
    memcpy(view2 + QUEUE_SIZE_OFFSET, &map_size, sizeof(map_size));

    CHECK(OpenEventW(0x1f0003u, FALSE, names.write_ev) == NULL);
    CHECK(OpenSemaphoreW(0x1f0003u, FALSE, names.read_sem) == NULL);

    init_test_lock(&lock);
    void *host_raw = NULL;
    hr = pMFCreatePMPHost(&lock, names.prefix, &host_raw);
    CHECK(hr == S_OK && host_raw != NULL);
    CHECK(lock.refs == 2);
    CHECK(lock.addref_calls == lock.release_calls + 1);

    // Verify /write event is observable, manual-reset, and initially signaled.
    HANDLE ev_write = OpenEventW(0x1f0003u, FALSE, names.write_ev);
    CHECK(ev_write != NULL);
    CHECK(WaitForSingleObject(ev_write, 0u) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(ev_write, 0u) == WAIT_OBJECT_0);
    CHECK(CloseHandle(ev_write));

    // Verify /read semaphore is observable with initial count 0.
    HANDLE sem_read = OpenSemaphoreW(0x1f0003u, FALSE, names.read_sem);
    CHECK(sem_read != NULL);
    CHECK(WaitForSingleObject(sem_read, 0u) == WAIT_TIMEOUT);
    LONG prev_count = -1;
    CHECK(ReleaseSemaphore(sem_read, 1, &prev_count) && prev_count == 0);
    CHECK(WaitForSingleObject(sem_read, 0u) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(sem_read, 0u) == WAIT_TIMEOUT);
    CHECK(CloseHandle(sem_read));

    PmpHostMini *host = (PmpHostMini *)host_raw;

    // Verify QI for IUnknown, IMFPMPHost, IMFPMPHostInternal share COM identity.
    void *unk_host = qi_identity_unk(host);
    CHECK(unk_host != NULL);

    void *host_qi = NULL;
    CHECK(host->lpVtbl->QueryInterface(host, &LOCAL_IID_IMFPMPHost, &host_qi) == S_OK);
    CHECK(host_qi != NULL);
    void *unk_host_qi = qi_identity_unk(host_qi);
    CHECK(unk_host_qi == unk_host);

    void *internal_raw = NULL;
    CHECK(host->lpVtbl->QueryInterface(host, &LOCAL_IID_IMFPMPHostInternal, &internal_raw) == S_OK);
    CHECK(internal_raw != NULL);
    PmpHostMini *internal = (PmpHostMini *)internal_raw;
    void *unk_internal = qi_identity_unk(internal);
    CHECK(unk_internal == unk_host);
    CHECK(internal_raw == host_raw && host_raw == unk_host);
    void *session = sentinel;
    CHECK(internal->lpVtbl->GetSession(internal, &session) == E_POINTER && session == sentinel);
    CHECK(internal->lpVtbl->GetSession(internal, NULL) == E_INVALIDARG);

    void *created = sentinel;
    CHECK(host->lpVtbl->CreateObjectByCLSID(host, &CLSID_RESOLVER, NULL,
          &LOCAL_IID_BOGUS, &created) == E_NOINTERFACE && created == sentinel);
    CHECK(host->lpVtbl->CreateObjectByCLSID(host, &CLSID_RESOLVER, NULL,
          &IID_RESOLVER, &created) == S_OK && created && created != sentinel);
    CHECK(qi_identity_unk(created) == created);
    CHECK(((UnkMini *)created)->lpVtbl->Release(created) == 1);
    CHECK(((UnkMini *)created)->lpVtbl->Release(created) == 0);
    created = NULL;
    CHECK(host->lpVtbl->CreateObjectByCLSID(host, &CLSID_AUDIO_ACTIVATE, NULL,
          &IID_ACTIVATE, &created) == S_OK && created);
    void **attrs = *(void ***)created;
    typedef HRESULT (STDMETHODCALLTYPE *SetU32)(void *, REFGUID, UINT32);
    typedef HRESULT (STDMETHODCALLTYPE *GetU32)(void *, REFGUID, UINT32 *);
    UINT32 value = 0;
    CHECK(((SetU32)attrs[21])(created, &LOCAL_IID_BOGUS, 742u) == S_OK);
    CHECK(((GetU32)attrs[7])(created, &LOCAL_IID_BOGUS, &value) == S_OK && value == 742u);
    CHECK(((UnkMini *)created)->lpVtbl->Release(created) == 0);

    void *bad_qi = sentinel;
    CHECK(host->lpVtbl->QueryInterface(host, &LOCAL_IID_BOGUS, &bad_qi) == E_NOINTERFACE);
    CHECK(bad_qi == NULL);

    // Verify IMFGetService slot 3 GetService(MF_PMP_SERVICE, ...).
    void *get_svc_raw = NULL;
    CHECK(host->lpVtbl->QueryInterface(host, &LOCAL_IID_IMFGetService, &get_svc_raw) == S_OK);
    CHECK((BYTE *)get_svc_raw + 8 == (BYTE *)host_raw);
    GetServiceMini *get_svc = (GetServiceMini *)get_svc_raw;
    void *unk_get_svc = qi_identity_unk(get_svc);
    CHECK(unk_get_svc == unk_host);

    void *svc_host = NULL;
    hr = get_svc->lpVtbl->GetService(
        get_svc, &LOCAL_MF_PMP_SERVICE, &LOCAL_IID_IMFPMPHost, &svc_host);
    CHECK(hr == S_OK && svc_host != NULL);
    void *unk_svc_host = qi_identity_unk(svc_host);
    CHECK(unk_svc_host == unk_host);
    ((UnkMini *)unk_svc_host)->lpVtbl->Release(unk_svc_host);
    ((UnkMini *)svc_host)->lpVtbl->Release(svc_host);

    void *svc_internal = NULL;
    hr = get_svc->lpVtbl->GetService(
        get_svc, &LOCAL_MF_PMP_SERVICE, &LOCAL_IID_IMFPMPHostInternal, &svc_internal);
    CHECK(hr == S_OK && svc_internal != NULL);
    void *unk_svc_internal = qi_identity_unk(svc_internal);
    CHECK(unk_svc_internal == unk_host);
    ((UnkMini *)unk_svc_internal)->lpVtbl->Release(unk_svc_internal);
    ((UnkMini *)svc_internal)->lpVtbl->Release(svc_internal);

    void *bad_svc = sentinel;
    hr = get_svc->lpVtbl->GetService(
        get_svc, &LOCAL_IID_BOGUS, &LOCAL_IID_IMFPMPHost, &bad_svc);
    CHECK(FAILED(hr) && bad_svc == NULL);

    bad_svc = sentinel;
    hr = get_svc->lpVtbl->GetService(
        get_svc, &LOCAL_MF_PMP_SERVICE, &LOCAL_IID_BOGUS, &bad_svc);
    CHECK(hr == E_NOINTERFACE && bad_svc == NULL);

    hr = get_svc->lpVtbl->GetService(
        get_svc, &LOCAL_MF_PMP_SERVICE, &LOCAL_IID_IMFPMPHost, NULL);
    CHECK(hr == E_POINTER);

    // Check LockProcess / UnlockProcess delegation before Shutdown.
    CHECK(host->lpVtbl->LockProcess(host) == S_OK);
    CHECK(lock.lock_calls == 1 && lock.unlock_calls == 0);
    CHECK(host->lpVtbl->UnlockProcess(host) == S_OK);
    CHECK(lock.lock_calls == 1 && lock.unlock_calls == 1);

    CHECK(internal->lpVtbl->LockProcess(internal) == S_OK);
    CHECK(lock.lock_calls == 2 && lock.unlock_calls == 1);
    CHECK(internal->lpVtbl->UnlockProcess(internal) == S_OK);
    CHECK(lock.lock_calls == 2 && lock.unlock_calls == 2);

    // Release temporary QI refs while keeping host + internal alive.
    CHECK(((UnkMini *)unk_get_svc)->lpVtbl->Release(unk_get_svc) >= 2u);
    CHECK(get_svc->lpVtbl->Release(get_svc) >= 2u);
    CHECK(((UnkMini *)unk_internal)->lpVtbl->Release(unk_internal) >= 2u);
    CHECK(((UnkMini *)unk_host_qi)->lpVtbl->Release(unk_host_qi) >= 2u);
    CHECK(((UnkMini *)host_qi)->lpVtbl->Release(host_qi) >= 2u);
    CHECK(((UnkMini *)unk_host)->lpVtbl->Release(unk_host) == 2u);

    // Shutdown (IMFPMPHostInternal slot 6), then LockProcess / UnlockProcess fail MF_E_SHUTDOWN.
    CHECK(internal->lpVtbl->Shutdown(internal) == S_OK);
    CHECK(lock.refs == 1);
    HANDLE retained = OpenEventW(0x1f0003u, FALSE, names.write_ev);
    CHECK(retained && CloseHandle(retained));
    CHECK(host->lpVtbl->LockProcess(host) == LOCAL_MF_E_SHUTDOWN);
    CHECK(host->lpVtbl->UnlockProcess(host) == LOCAL_MF_E_SHUTDOWN);
    CHECK(internal->lpVtbl->LockProcess(internal) == LOCAL_MF_E_SHUTDOWN);
    CHECK(lock.lock_calls == 2 && lock.unlock_calls == 2);

    CHECK(internal->lpVtbl->Release(internal) == 1u);
    CHECK(host->lpVtbl->Release(host) == 0u);
    CHECK(lock.refs == 1);
    CHECK(lock.addref_calls == lock.release_calls);

    // Queue sync handles held by host must be closed after Shutdown + final Release.
    CHECK(OpenEventW(0x1f0003u, FALSE, names.write_ev) == NULL);
    CHECK(OpenSemaphoreW(0x1f0003u, FALSE, names.read_sem) == NULL);

    CHECK(UnmapViewOfFile(view2));
    CHECK(CloseHandle(hmap2));
    CHECK(CloseHandle(ev_header2));

    // 3. Final Release without explicit Shutdown also releases lock and closes handles.
    build_queue_names(&names, L"rel", pid);
    HANDLE ev_header3 = CreateEventW(NULL, TRUE, TRUE, names.header);
    CHECK(ev_header3 != NULL);

    HANDLE hmap3 = CreateFileMappingW(
        INVALID_HANDLE_VALUE,
        NULL,
        PAGE_READWRITE,
        0u,
        QUEUE_MAPPING_BYTES,
        names.queue);
    CHECK(hmap3 != NULL);

    BYTE *view3 = (BYTE *)MapViewOfFile(
        hmap3,
        FILE_MAP_ALL_ACCESS,
        0u,
        0u,
        QUEUE_MAPPING_BYTES);
    CHECK(view3 != NULL);
    memset(view3, 0, QUEUE_MAPPING_BYTES);
    memcpy(view3 + QUEUE_SIZE_OFFSET, &map_size, sizeof(map_size));

    init_test_lock(&lock);
    void *host3_raw = NULL;
    hr = pMFCreatePMPHost(&lock, names.prefix, &host3_raw);
    CHECK(hr == S_OK && host3_raw != NULL);
    CHECK(lock.refs == 2);

    HANDLE ev_write3 = OpenEventW(0x1f0003u, FALSE, names.write_ev);
    HANDLE sem_read3 = OpenSemaphoreW(0x1f0003u, FALSE, names.read_sem);
    CHECK(ev_write3 != NULL && sem_read3 != NULL);
    CHECK(CloseHandle(ev_write3));
    CHECK(CloseHandle(sem_read3));

    PmpHostMini *host3 = (PmpHostMini *)host3_raw;
    CHECK(host3->lpVtbl->Release(host3) == 0u);
    CHECK(lock.refs == 1);
    CHECK(lock.addref_calls == lock.release_calls);
    CHECK(OpenEventW(0x1f0003u, FALSE, names.write_ev) == NULL);
    CHECK(OpenSemaphoreW(0x1f0003u, FALSE, names.read_sem) == NULL);

    CHECK(UnmapViewOfFile(view3));
    CHECK(CloseHandle(hmap3));
    CHECK(CloseHandle(ev_header3));

    CHECK(FreeLibrary(mf));
    puts("PASS zero_pmp530");
    return 0;
}
