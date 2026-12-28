// Dynamic Win64 guest test for verified historic Windows 7 SP1 x64 mfplat.dll exports:
//   MFCreateSystemUnderlyingClock (IMFClock + IMFClockRateMatch),
//   MFGetPrivateWorkqueues, MFGetIoPortHandle, MFJoinIoPort.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <winreg.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

typedef HRESULT (WINAPI *PfnMFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PfnMFShutdown)(void);
typedef HRESULT (WINAPI *PfnMFCreateAsyncResult)(void *, void *, void *, void **);
typedef HRESULT (WINAPI *PfnMFCreateSystemUnderlyingClock)(void **);
typedef HRESULT (WINAPI *PfnMFGetPrivateWorkqueues)(DWORD *);
typedef HANDLE  (WINAPI *PfnMFGetIoPortHandle)(void);
typedef HRESULT (WINAPI *PfnMFJoinIoPort)(HANDLE);
static BOOL (WINAPI *on_queue)(DWORD);
static HRESULT (WINAPI *block_worker)(void);
static HRESULT (WINAPI *unblock_worker)(void);
static HRESULT (WINAPI *put_work)(DWORD, void *, void *);

typedef LONG (WINAPI *PfnRegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *PfnRegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, HKEY *);
typedef LONG (WINAPI *PfnRegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *PfnRegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *PfnRegCloseKey)(HKEY);

#define HR_OK                         ((HRESULT)0x00000000L)
#define HR_NOINTERFACE                ((HRESULT)0x80004002L)
#define HR_POINTER                    ((HRESULT)0x80004003L)
#define HR_HANDLE                     ((HRESULT)0x80070006L)
#define HR_INVALIDARG                 ((HRESULT)0x80070057L)
#define HR_MF_PLATFORM_NOT_INIT       ((HRESULT)0xC00D36B0L)
#define HR_MF_CLOCK_INVALID_CONT_KEY  ((HRESULT)0xC00D9C40L)

#define MF_VERSION_C                  0x00020070u
#define MFASYNC_CALLBACK_QUEUE_IO_C   3u

static const GUID kIID_IUnknown = {
    0x00000000, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID kIID_IMFClock = {
    0x2eb1e945, 0x18b8, 0x4139, { 0x9b, 0x1a, 0xd5, 0xd5, 0x84, 0x81, 0x85, 0x30 }
};
static const GUID kIID_IMFClockRateMatch = {
    0x828e7c7e, 0x84f2, 0x4b45, { 0x8c, 0xee, 0x5b, 0xb3, 0xd8, 0x27, 0xfc, 0xf5 }
};
static const GUID kIID_IMFAsyncCallback = {
    0xa27003cf, 0x2354, 0x4f2a, { 0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e }
};
static const GUID kIID_Bogus = {
    0x11111111, 0x2222, 0x3333, { 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55 }
};

typedef struct MFClockVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetClockCharacteristics)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetCorrelatedTime)(void *, DWORD, LONGLONG *, LONGLONG *);
    HRESULT (STDMETHODCALLTYPE *GetContinuityKey)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetState)(void *, DWORD, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetProperties)(void *, void *);
} MFClockVtbl;
typedef struct { const MFClockVtbl *lpVtbl; } MFClockObj;

typedef struct MFClockRateMatchVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *AdjustSpeed)(void *, double, LONGLONG);
    HRESULT (STDMETHODCALLTYPE *Reset)(void *);
} MFClockRateMatchVtbl;
typedef struct { const MFClockRateMatchVtbl *lpVtbl; } MFClockRateMatchObj;

typedef struct MFAsyncResultVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetState)(void *, void **);
    HRESULT (STDMETHODCALLTYPE *GetStatus)(void *);
    HRESULT (STDMETHODCALLTYPE *SetStatus)(void *, HRESULT);
    HRESULT (STDMETHODCALLTYPE *GetObject)(void *, void **);
    void   *(STDMETHODCALLTYPE *GetStateNoAddRef)(void *);
} MFAsyncResultVtbl;
typedef struct { const MFAsyncResultVtbl *lpVtbl; } MFAsyncResultObj;

typedef struct GuestAsyncCbVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(void *, void *);
} GuestAsyncCbVtbl;

typedef struct GuestAsyncCb {
    const GuestAsyncCbVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE done_event;
    volatile LONG invoked;
    DWORD bytes;
    HRESULT status;
} GuestAsyncCb;

static GuestAsyncCb blocker, follower;

static HRESULT STDMETHODCALLTYPE cb_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &kIID_IMFAsyncCallback, sizeof(GUID)) == 0) {
        GuestAsyncCb *c = (GuestAsyncCb *)self;
        InterlockedIncrement(&c->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE cb_addref(void *self) {
    GuestAsyncCb *c = (GuestAsyncCb *)self;
    return (ULONG)InterlockedIncrement(&c->refs);
}

static ULONG STDMETHODCALLTYPE cb_release(void *self) {
    GuestAsyncCb *c = (GuestAsyncCb *)self;
    return (ULONG)InterlockedDecrement(&c->refs);
}

static HRESULT STDMETHODCALLTYPE cb_get_params(void *self, DWORD *flags, DWORD *queue) {
    (void)self;
    if (flags) *flags = 0;
    if (queue) *queue = MFASYNC_CALLBACK_QUEUE_IO_C;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE cb_invoke(void *self, void *pAsyncResult) {
    GuestAsyncCb *c = (GuestAsyncCb *)self;
    if (c == &blocker || c == &follower) {
        c->status = on_queue(1) && !on_queue(3) ? S_OK : E_FAIL;
        if (c == &blocker) {
            if (block_worker() != S_OK || put_work(1, &follower, NULL) != S_OK ||
                WaitForSingleObject(follower.done_event, 3000) != WAIT_OBJECT_0 ||
                follower.status != S_OK)
                c->status = E_FAIL;
            if (unblock_worker() != S_OK) c->status = E_FAIL;
        }
        SetEvent(c->done_event);
        return S_OK;
    }
    MFAsyncResultObj *ar = (MFAsyncResultObj *)pAsyncResult;
    DWORD xfer = 0;
    memcpy(&xfer, (const BYTE *)pAsyncResult + 0x34, sizeof(xfer));
    c->bytes = xfer;
    c->status = ar->lpVtbl->GetStatus(ar);
    InterlockedIncrement(&c->invoked);
    SetEvent(c->done_event);
    return HR_OK;
}

static const GuestAsyncCbVtbl g_cb_vtbl = {
    cb_qi,
    cb_addref,
    cb_release,
    cb_get_params,
    cb_invoke,
};

static GuestAsyncCb g_cb1;
static GuestAsyncCb g_cb2;

static DWORD get_u32(const BYTE *p) { DWORD v = 0; memcpy(&v, p, 4); return v; }
static uint64_t get_u64(const BYTE *p) { uint64_t v = 0; memcpy(&v, p, 8); return v; }

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mf  = LoadLibraryW(L"mfplat.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 && mf && adv);
    CHECK(is_port_builtin(k32) && is_port_builtin(mf));

    PfnMFStartup mf_startup = (PfnMFStartup)(void *)GetProcAddress(mf, "MFStartup");
    PfnMFShutdown mf_shutdown = (PfnMFShutdown)(void *)GetProcAddress(mf, "MFShutdown");
    PfnMFCreateAsyncResult mf_create_ar = (PfnMFCreateAsyncResult)(void *)GetProcAddress(mf, "MFCreateAsyncResult");
    PfnMFCreateSystemUnderlyingClock create_uclock =
        (PfnMFCreateSystemUnderlyingClock)(void *)GetProcAddress(mf, "MFCreateSystemUnderlyingClock");
    PfnMFGetPrivateWorkqueues get_priv_wq =
        (PfnMFGetPrivateWorkqueues)(void *)GetProcAddress(mf, "MFGetPrivateWorkqueues");
    PfnMFGetIoPortHandle get_ioport =
        (PfnMFGetIoPortHandle)(void *)GetProcAddress(mf, "MFGetIoPortHandle");
    PfnMFJoinIoPort join_ioport =
        (PfnMFJoinIoPort)(void *)GetProcAddress(mf, "MFJoinIoPort");

    PfnRegCreateKeyExW reg_create = (PfnRegCreateKeyExW)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    PfnRegOpenKeyExW reg_open = (PfnRegOpenKeyExW)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    PfnRegSetValueExW reg_set = (PfnRegSetValueExW)(void *)GetProcAddress(adv, "RegSetValueExW");
    PfnRegDeleteValueW reg_del_val = (PfnRegDeleteValueW)(void *)GetProcAddress(adv, "RegDeleteValueW");
    PfnRegCloseKey reg_close = (PfnRegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");

    CHECK(mf_startup && mf_shutdown && mf_create_ar);
    CHECK(create_uclock && get_priv_wq && get_ioport && join_ioport);
    CHECK(reg_create && reg_open && reg_set && reg_del_val && reg_close);

    // 1. Pre-MFStartup checks.
    CHECK(get_ioport() == NULL);
    CHECK(join_ioport(NULL) == HR_MF_PLATFORM_NOT_INIT);
    CHECK(get_priv_wq(NULL) == HR_INVALIDARG);
    {
        BYTE raw[6];
        memset(raw, 0x5A, sizeof(raw));
        CHECK(get_priv_wq((DWORD *)(raw + 1)) == HR_OK);
        CHECK(get_u32(raw + 1) == 0u);
        CHECK(raw[0] == 0x5A && raw[5] == 0x5A);
    }

    // 2. MFCreateSystemUnderlyingClock: IMFClock + IMFClockRateMatch.
    {
        CHECK(create_uclock(NULL) == HR_INVALIDARG);

        BYTE ptr_buf[10];
        memset(ptr_buf, 0xAA, sizeof(ptr_buf));
        CHECK(create_uclock((void **)(ptr_buf + 1)) == HR_OK);
        CHECK(ptr_buf[0] == 0xAA && ptr_buf[9] == 0xAA);
        MFClockObj *clock = NULL;
        memcpy(&clock, ptr_buf + 1, sizeof(clock));
        CHECK(clock != NULL);

        // QI error and dual-interface identity checks.
        void *unk = (void *)0x1234;
        CHECK(clock->lpVtbl->QueryInterface(clock, &kIID_IUnknown, NULL) == HR_INVALIDARG);
        CHECK(clock->lpVtbl->QueryInterface(clock, &kIID_Bogus, &unk) == HR_NOINTERFACE);
        CHECK(unk == NULL);

        void *clk2 = NULL;
        CHECK(clock->lpVtbl->QueryInterface(clock, &kIID_IMFClock, &clk2) == HR_OK);
        CHECK(clk2 == (void *)clock);
        CHECK(clock->lpVtbl->Release(clock) == 1u);

        MFClockRateMatchObj *rm = NULL;
        CHECK(clock->lpVtbl->QueryInterface(clock, &kIID_IMFClockRateMatch, (void **)&rm) == HR_OK);
        CHECK(rm != NULL && (void *)rm != (void *)clock);

        void *rm_unk = NULL;
        CHECK(rm->lpVtbl->QueryInterface(rm, &kIID_IUnknown, &rm_unk) == HR_OK);
        CHECK(rm_unk == (void *)clock);
        CHECK(clock->lpVtbl->Release(clock) == 2u);

        // IMFClock properties and state.
        DWORD chars = 0u, cont = 99u, state = 0u;
        CHECK(clock->lpVtbl->GetClockCharacteristics(clock, NULL) == HR_POINTER);
        CHECK(clock->lpVtbl->GetClockCharacteristics(clock, &chars) == HR_OK && chars == 0x0Eu);

        CHECK(clock->lpVtbl->GetContinuityKey(clock, NULL) == HR_POINTER);
        CHECK(clock->lpVtbl->GetContinuityKey(clock, &cont) == HR_OK && cont == 0u);

        CHECK(clock->lpVtbl->GetState(clock, 1u, &state) == HR_MF_CLOCK_INVALID_CONT_KEY);
        CHECK(clock->lpVtbl->GetState(clock, 0u, NULL) == HR_POINTER);
        CHECK(clock->lpVtbl->GetState(clock, 0u, &state) == HR_OK && state == 1u);

        CHECK(clock->lpVtbl->GetProperties(clock, NULL) == HR_POINTER);
        BYTE pbuf[50];
        memset(pbuf, 0xCC, sizeof(pbuf));
        CHECK(clock->lpVtbl->GetProperties(clock, pbuf + 1) == HR_OK);
        CHECK(pbuf[0] == 0xCC && pbuf[49] == 0xCC);
        CHECK(get_u64(pbuf + 1 + 0) == 0ULL);          // qwCorrelationRate
        CHECK(get_u64(pbuf + 1 + 8) == 0ULL);          // guidClockId low
        CHECK(get_u64(pbuf + 1 + 16) == 0ULL);         // guidClockId high
        CHECK(get_u32(pbuf + 1 + 24) == 0u);           // dwClockFlags
        CHECK(get_u64(pbuf + 1 + 32) == 10000000ULL);  // qwClockFrequency
        CHECK(get_u32(pbuf + 1 + 40) == 50000u);       // dwClockTolerance
        CHECK(get_u32(pbuf + 1 + 44) == 1u);           // dwClockJitter

        // GetCorrelatedTime + IMFClockRateMatch::AdjustSpeed / Reset.
        LONGLONG ct1 = 0, st1 = 0, ct2 = 0, st2 = 0, ct3 = 0, st3 = 0;
        CHECK(clock->lpVtbl->GetCorrelatedTime(clock, 1u, &ct1, &st1) == HR_MF_CLOCK_INVALID_CONT_KEY);
        CHECK(clock->lpVtbl->GetCorrelatedTime(clock, 0u, NULL, &st1) == HR_POINTER);
        CHECK(clock->lpVtbl->GetCorrelatedTime(clock, 0u, &ct1, NULL) == HR_POINTER);
        CHECK(clock->lpVtbl->GetCorrelatedTime(clock, 0u, &ct1, &st1) == HR_OK);

        CHECK(rm->lpVtbl->AdjustSpeed(rm, 1.20, 0) == HR_OK);
        CHECK(clock->lpVtbl->GetCorrelatedTime(clock, 0u, &ct2, &st2) == HR_OK);
        CHECK(ct2 >= ct1 && st2 >= st1);

        CHECK(rm->lpVtbl->Reset(rm) == HR_OK);
        CHECK(clock->lpVtbl->GetCorrelatedTime(clock, 0u, &ct3, &st3) == HR_OK);
        CHECK(ct3 >= ct2 && st3 >= st2);

        CHECK(rm->lpVtbl->Release(rm) == 1u);
        CHECK(clock->lpVtbl->Release(clock) == 0u);
    }

    // 3. MFStartup + MFGetPrivateWorkqueues with RT\AssignQueues toggle.
    CHECK(mf_startup(MF_VERSION_C, 0u) == HR_OK);
    on_queue = (void *)GetProcAddress(mf, "MFIsQueueThread");
    block_worker = (void *)GetProcAddress(mf, "MFBlockThread");
    unblock_worker = (void *)GetProcAddress(mf, "MFUnblockThread");
    put_work = (void *)GetProcAddress(mf, "MFPutWorkItem");
    CHECK(on_queue && block_worker && unblock_worker && put_work);
    CHECK(!on_queue(1) && !on_queue(3) && !on_queue(0xffffffff));
    CHECK(block_worker() == S_OK && unblock_worker() == S_OK);
    blocker.lpVtbl = follower.lpVtbl = &g_cb_vtbl;
    blocker.refs = follower.refs = 1;
    blocker.done_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    follower.done_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(blocker.done_event && follower.done_event);
    CHECK(put_work(1, &blocker, NULL) == S_OK);
    CHECK(WaitForSingleObject(blocker.done_event, 5000) == WAIT_OBJECT_0);
    CHECK(blocker.status == S_OK);
    CloseHandle(blocker.done_event);
    CloseHandle(follower.done_event);
    {
        DWORD pq = 99u;
        CHECK(get_priv_wq(&pq) == HR_OK && pq == 0u);

        HKEY hrt = NULL;
        DWORD disp = 0u;
        CHECK(reg_create(
            HKEY_LOCAL_MACHINE,
            L"SOFTWARE\\Microsoft\\Windows Media Foundation\\RT",
            0, NULL, 0, KEY_ALL_ACCESS, NULL, &hrt, &disp) == 0 && hrt);
        DWORD one = 1u;
        CHECK(reg_set(hrt, L"AssignQueues", 0, REG_DWORD, (const BYTE *)&one, 4) == 0);
        reg_close(hrt);

        CHECK(get_priv_wq(&pq) == HR_OK && pq == 0u);
        CHECK(mf_shutdown() == HR_OK);
        CHECK(mf_startup(MF_VERSION_C, 0u) == HR_OK);
        CHECK(get_priv_wq(&pq) == HR_OK && pq == 1u);

        HKEY hdel = NULL;
        if (reg_open(HKEY_LOCAL_MACHINE, L"SOFTWARE\\Microsoft\\Windows Media Foundation\\RT",
                     0, KEY_ALL_ACCESS, &hdel) == 0) {
            reg_del_val(hdel, L"AssignQueues");
            reg_close(hdel);
        }
        CHECK(get_priv_wq(&pq) == HR_OK && pq == 1u);
        CHECK(mf_shutdown() == HR_OK);
        CHECK(mf_startup(MF_VERSION_C, 0u) == HR_OK);
        CHECK(get_priv_wq(&pq) == HR_OK && pq == 0u);
    }

    // 4. MFGetIoPortHandle + MFJoinIoPort: direct post and real overlapped named pipe I/O.
    {
        HANDLE iocp = get_ioport();
        CHECK(iocp != NULL && iocp != INVALID_HANDLE_VALUE);
        CHECK(get_ioport() == iocp);

        CHECK(join_ioport(NULL) == HR_HANDLE);
        CHECK(join_ioport(INVALID_HANDLE_VALUE) == HR_INVALIDARG);

        // 4a. Direct PostQueuedCompletionStatus onto MFGetIoPortHandle().
        HANDLE ev1 = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(ev1 != NULL);
        g_cb1.lpVtbl = &g_cb_vtbl;
        g_cb1.refs = 1;
        g_cb1.done_event = ev1;
        g_cb1.invoked = 0;
        g_cb1.bytes = 0;
        g_cb1.status = (HRESULT)0x80004005L;
        void *ar1 = NULL;
        CHECK(mf_create_ar(NULL, &g_cb1, NULL, &ar1) == HR_OK && ar1 != NULL);
        CHECK(PostQueuedCompletionStatus(iocp, 55u, 0, (LPOVERLAPPED)((BYTE *)ar1 + 8)));
        CHECK(WaitForSingleObject(ev1, 3000) == WAIT_OBJECT_0);
        CHECK(g_cb1.invoked == 1 && g_cb1.bytes == 55u && g_cb1.status == HR_OK);
        ((MFAsyncResultObj *)ar1)->lpVtbl->Release(ar1);
        CloseHandle(ev1);

        // 4b. Overlapped named pipe joined via MFJoinIoPort().
        const WCHAR pipe_name[] = L"\\\\.\\pipe\\zero_work94_pipe";
        HANDLE srv = CreateNamedPipeW(
            pipe_name,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1, 4096, 4096, 1000, NULL);
        CHECK(srv != INVALID_HANDLE_VALUE);

        HANDLE cev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(cev != NULL);
        OVERLAPPED cov;
        memset(&cov, 0, sizeof(cov));
        cov.hEvent = cev;
        ConnectNamedPipe(srv, &cov);

        HANDLE cli = CreateFileW(
            pipe_name, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(cli != INVALID_HANDLE_VALUE);
        CHECK(WaitForSingleObject(cev, 2000) == WAIT_OBJECT_0);
        CloseHandle(cev);

        CHECK(join_ioport(srv) == HR_OK);
        // Second join on same handle fails (already associated with an IOCP).
        CHECK(join_ioport(srv) == HR_INVALIDARG);

        HANDLE ev2 = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(ev2 != NULL);
        g_cb2.lpVtbl = &g_cb_vtbl;
        g_cb2.refs = 1;
        g_cb2.done_event = ev2;
        g_cb2.invoked = 0;
        g_cb2.bytes = 0;
        g_cb2.status = (HRESULT)0x80004005L;
        void *ar2 = NULL;
        CHECK(mf_create_ar(NULL, &g_cb2, NULL, &ar2) == HR_OK && ar2 != NULL);

        BYTE rbuf[16];
        memset(rbuf, 0, sizeof(rbuf));
        ReadFile(srv, rbuf, (DWORD)sizeof(rbuf), NULL, (LPOVERLAPPED)((BYTE *)ar2 + 8));

        DWORD written = 0u;
        CHECK(WriteFile(cli, "work94", 6u, &written, NULL) && written == 6u);
        CHECK(WaitForSingleObject(ev2, 3000) == WAIT_OBJECT_0);
        CHECK(g_cb2.invoked == 1 && g_cb2.bytes == 6u && g_cb2.status == HR_OK);
        CHECK(memcmp(rbuf, "work94", 6) == 0);

        ((MFAsyncResultObj *)ar2)->lpVtbl->Release(ar2);
        CloseHandle(ev2);
        CloseHandle(cli);
        CloseHandle(srv);
    }

    CHECK(mf_shutdown() == HR_OK);
    puts("PASS zero_work94");
    return 0;
}
