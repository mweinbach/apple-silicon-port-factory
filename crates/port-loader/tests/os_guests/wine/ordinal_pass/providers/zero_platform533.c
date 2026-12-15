// Dynamic Win64 guest test for retail Win7 AMD64 mfplat.dll!MFGetPlatform
// (RVA 0xd1ec, ordinal #96):
//   - Returns NULL when the MF platform is not started.
//   - While started, returns a stable read-only platform projection with:
//       u32 +0x43c: startup refcount
//       u32 +0x418: flags (0xffffffff NOSOCKET, 0xfffffffe after FULL;
//                   persists across nested startup/shutdown until final shutdown)
//       *(HANDLE *)(*(u64 *)(*(u64 *)(p + 0x00) + 0x78) + 0x80):
//                   live MF IOCP matching MFGetIoPortHandle().
//   - Refreshed across nested MFStartup/MFShutdown, retired/nulled on final shutdown.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>

typedef HRESULT (WINAPI *PfnMFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PfnMFShutdown)(void);
typedef const BYTE *(WINAPI *PfnMFGetPlatform)(void);
typedef HANDLE (WINAPI *PfnMFGetIoPortHandle)(void);
typedef HRESULT (WINAPI *PfnMFJoinIoPort)(HANDLE);
typedef HRESULT (WINAPI *PfnMFCreateAsyncResult)(void *, void *, void *, void **);

#define HR_OK                      ((HRESULT)0x00000000L)
#define HR_NOINTERFACE             ((HRESULT)0x80004002L)
#define HR_POINTER                 ((HRESULT)0x80004003L)
#define HR_FAIL                    ((HRESULT)0x80004005L)
#define HR_INVALIDARG              ((HRESULT)0x80070057L)
#define HR_MF_BAD_STARTUP_VERSION  ((HRESULT)0xC00D36E3L)

#define MF_VERSION_C               0x00020070u
#define MF_BAD_VERSION_C           0x00030070u
#define MFSTARTUP_FULL_C           0u
#define MFSTARTUP_NOSOCKET_C       1u
#define MFASYNC_CALLBACK_QUEUE_IO_C 3u

#define PLAT_OFF_WQMGR             0x00u
#define PLAT_OFF_FLAGS             0x418u
#define PLAT_OFF_REFS              0x43cu
#define PLAT_MIN_SPAN              0x440u
#define WQMGR_OFF_IOCP_OBJ         0x78u
#define WQMGR_MIN_SPAN             0x80u
#define IOCP_OBJ_OFF_HANDLE        0x80u
#define IOCP_OBJ_MIN_SPAN          0x88u

#define PLAT_FLAGS_NOSOCKET        0xffffffffu
#define PLAT_FLAGS_FULL            0xfffffffeu

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID kIID_IMFAsyncCallback = {
    0xa27003cfu, 0x2354u, 0x4f2au,
    { 0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e }
};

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
    if (flags) *flags = 0u;
    if (queue) *queue = MFASYNC_CALLBACK_QUEUE_IO_C;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE cb_invoke(void *self, void *pAsyncResult) {
    GuestAsyncCb *c = (GuestAsyncCb *)self;
    MFAsyncResultObj *ar = (MFAsyncResultObj *)pAsyncResult;
    DWORD xfer = 0u;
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

static GuestAsyncCb g_cb_post1;
static GuestAsyncCb g_cb_pipe;
static GuestAsyncCb g_cb_post2;

static uint32_t rd_u32(const BYTE *p) {
    uint32_t v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint64_t rd_u64(const BYTE *p) {
    uint64_t v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static int check_readonly_span(const BYTE *p, size_t len) {
    if (!p || len == 0u) return 0;
    MEMORY_BASIC_INFORMATION mbi;
    memset(&mbi, 0, sizeof(mbi));
    if (VirtualQuery(p, &mbi, sizeof(mbi)) != sizeof(mbi)) return 0;
    if (mbi.State != (DWORD)MEM_COMMIT || mbi.Protect != (DWORD)PAGE_READONLY) return 0;
    uintptr_t start = (uintptr_t)p;
    uintptr_t end = start + len;
    if (end < start) return 0;
    uintptr_t reg_end = (uintptr_t)mbi.BaseAddress + mbi.RegionSize;
    if (end <= reg_end) return 1;
    memset(&mbi, 0, sizeof(mbi));
    if (VirtualQuery(p + len - 1u, &mbi, sizeof(mbi)) != sizeof(mbi)) return 0;
    return mbi.State == (DWORD)MEM_COMMIT && mbi.Protect == (DWORD)PAGE_READONLY;
}

static int decode_iocp_chain(const BYTE *plat,
                             const BYTE **out_p0,
                             const BYTE **out_p1,
                             HANDLE *out_iocp) {
    if (!check_readonly_span(plat, PLAT_MIN_SPAN)) return 0;
    const BYTE *p0 = (const BYTE *)(uintptr_t)rd_u64(plat + PLAT_OFF_WQMGR);
    if (!check_readonly_span(p0, WQMGR_MIN_SPAN)) return 0;
    const BYTE *p1 = (const BYTE *)(uintptr_t)rd_u64(p0 + WQMGR_OFF_IOCP_OBJ);
    if (!check_readonly_span(p1, IOCP_OBJ_MIN_SPAN)) return 0;
    HANDLE iocp = (HANDLE)(uintptr_t)rd_u64(p1 + IOCP_OBJ_OFF_HANDLE);
    if (iocp == NULL || iocp == INVALID_HANDLE_VALUE) return 0;
    if (out_p0) *out_p0 = p0;
    if (out_p1) *out_p1 = p1;
    if (out_iocp) *out_iocp = iocp;
    return 1;
}

static int check_retired_record(const BYTE *plat) {
    if (!check_readonly_span(plat, PLAT_MIN_SPAN)) return 0;
    if (rd_u64(plat + PLAT_OFF_WQMGR) != 0ULL) return 0;
    if (rd_u32(plat + PLAT_OFF_REFS) != 0u) return 0;
    uint32_t flags = rd_u32(plat + PLAT_OFF_FLAGS);
    if (flags != 0u && flags != PLAT_FLAGS_NOSOCKET) return 0;
    return 1;
}

static int verify_direct_post(PfnMFCreateAsyncResult mf_create_ar,
                              GuestAsyncCb *cb,
                              HANDLE iocp,
                              DWORD xfer_bytes) {
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!ev) return 0;
    cb->lpVtbl = &g_cb_vtbl;
    cb->refs = 1;
    cb->done_event = ev;
    cb->invoked = 0;
    cb->bytes = 0u;
    cb->status = HR_FAIL;

    void *ar = NULL;
    if (mf_create_ar(NULL, cb, NULL, &ar) != HR_OK || !ar) {
        CloseHandle(ev);
        return 0;
    }
    int ok = PostQueuedCompletionStatus(iocp, xfer_bytes, 0, (LPOVERLAPPED)((BYTE *)ar + 8)) &&
             WaitForSingleObject(ev, 3000) == WAIT_OBJECT_0 &&
             cb->invoked == 1 &&
             cb->bytes == xfer_bytes &&
             cb->status == HR_OK;
    ((MFAsyncResultObj *)ar)->lpVtbl->Release(ar);
    CloseHandle(ev);
    return ok;
}

static int verify_overlapped_pipe(PfnMFCreateAsyncResult mf_create_ar,
                                  PfnMFJoinIoPort join_ioport,
                                  GuestAsyncCb *cb,
                                  HANDLE iocp) {
    const WCHAR pipe_name[] = L"\\\\.\\pipe\\zero_platform533_pipe";
    HANDLE srv = CreateNamedPipeW(
        pipe_name,
        PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
        1, 4096, 4096, 1000, NULL);
    if (srv == INVALID_HANDLE_VALUE) return 0;

    HANDLE cev = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!cev) {
        CloseHandle(srv);
        return 0;
    }
    OVERLAPPED cov;
    memset(&cov, 0, sizeof(cov));
    cov.hEvent = cev;
    ConnectNamedPipe(srv, &cov);

    HANDLE cli = CreateFileW(
        pipe_name, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    if (cli == INVALID_HANDLE_VALUE) {
        CloseHandle(cev);
        CloseHandle(srv);
        return 0;
    }
    if (WaitForSingleObject(cev, 2000) != WAIT_OBJECT_0) {
        CloseHandle(cev);
        CloseHandle(cli);
        CloseHandle(srv);
        return 0;
    }
    CloseHandle(cev);

    // Associate pipe directly with the IOCP decoded from MFGetPlatform();
    // a subsequent MFJoinIoPort on the same handle must report E_INVALIDARG.
    if (CreateIoCompletionPort(srv, iocp, 0, 0) != iocp ||
        join_ioport(srv) != HR_INVALIDARG) {
        CloseHandle(cli);
        CloseHandle(srv);
        return 0;
    }

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!ev) {
        CloseHandle(cli);
        CloseHandle(srv);
        return 0;
    }
    cb->lpVtbl = &g_cb_vtbl;
    cb->refs = 1;
    cb->done_event = ev;
    cb->invoked = 0;
    cb->bytes = 0u;
    cb->status = HR_FAIL;

    void *ar = NULL;
    if (mf_create_ar(NULL, cb, NULL, &ar) != HR_OK || !ar) {
        CloseHandle(ev);
        CloseHandle(cli);
        CloseHandle(srv);
        return 0;
    }

    BYTE rbuf[16];
    memset(rbuf, 0, sizeof(rbuf));
    ReadFile(srv, rbuf, (DWORD)sizeof(rbuf), NULL, (LPOVERLAPPED)((BYTE *)ar + 8));

    DWORD written = 0u;
    int ok = WriteFile(cli, "plat533", 7u, &written, NULL) &&
             written == 7u &&
             WaitForSingleObject(ev, 3000) == WAIT_OBJECT_0 &&
             cb->invoked == 1 &&
             cb->bytes == 7u &&
             cb->status == HR_OK &&
             memcmp(rbuf, "plat533", 7u) == 0;

    ((MFAsyncResultObj *)ar)->lpVtbl->Release(ar);
    CloseHandle(ev);
    CloseHandle(cli);
    CloseHandle(srv);
    return ok;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mf = LoadLibraryW(L"mfplat.dll");
    CHECK(k32 != NULL && mf != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(mf));

    PfnMFStartup mf_startup = (PfnMFStartup)(void *)GetProcAddress(mf, "MFStartup");
    PfnMFShutdown mf_shutdown = (PfnMFShutdown)(void *)GetProcAddress(mf, "MFShutdown");
    PfnMFGetPlatform get_platform = (PfnMFGetPlatform)(void *)GetProcAddress(mf, "MFGetPlatform");
    PfnMFGetIoPortHandle get_ioport = (PfnMFGetIoPortHandle)(void *)GetProcAddress(mf, "MFGetIoPortHandle");
    PfnMFJoinIoPort join_ioport = (PfnMFJoinIoPort)(void *)GetProcAddress(mf, "MFJoinIoPort");
    PfnMFCreateAsyncResult mf_create_ar =
        (PfnMFCreateAsyncResult)(void *)GetProcAddress(mf, "MFCreateAsyncResult");
    CHECK(mf_startup && mf_shutdown && get_platform && get_ioport && join_ioport && mf_create_ar);

    // 1. Pre-startup: MFGetPlatform and MFGetIoPortHandle return NULL.
    CHECK(get_platform() == NULL);
    CHECK(get_ioport() == NULL);
    CHECK(mf_startup(MF_BAD_VERSION_C, MFSTARTUP_FULL_C) == HR_MF_BAD_STARTUP_VERSION);
    CHECK(get_platform() == NULL);
    CHECK(mf_shutdown() == HR_OK);
    CHECK(get_platform() == NULL);

    // 2. Startup with MFSTARTUP_NOSOCKET: first MFGetPlatform query lazily creates IOCP.
    CHECK(mf_startup(MF_VERSION_C, MFSTARTUP_NOSOCKET_C) == HR_OK);
    const BYTE *p = get_platform();
    CHECK(p != NULL);
    CHECK(get_platform() == p);
    CHECK(check_readonly_span(p, PLAT_MIN_SPAN));
    CHECK(rd_u32(p + PLAT_OFF_REFS) == 1u);
    CHECK(rd_u32(p + PLAT_OFF_FLAGS) == PLAT_FLAGS_NOSOCKET);

    // Decode IOCP chain before calling MFGetIoPortHandle().
    const BYTE *p0 = NULL;
    const BYTE *p1 = NULL;
    HANDLE decoded_iocp = NULL;
    CHECK(decode_iocp_chain(p, &p0, &p1, &decoded_iocp));

    // Real guest I/O operations consuming the decoded IOCP, then compare to MFGetIoPortHandle.
    CHECK(verify_direct_post(mf_create_ar, &g_cb_post1, decoded_iocp, 73u));
    CHECK(verify_overlapped_pipe(mf_create_ar, join_ioport, &g_cb_pipe, decoded_iocp));
    CHECK(get_ioport() == decoded_iocp);

    // 3. Nested MFSTARTUP_FULL upgrade: flags transition 0xffffffff -> 0xfffffffe in place.
    CHECK(mf_startup(MF_VERSION_C, MFSTARTUP_FULL_C) == HR_OK);
    CHECK(rd_u32(p + PLAT_OFF_REFS) == 2u);
    CHECK(rd_u32(p + PLAT_OFF_FLAGS) == PLAT_FLAGS_FULL);
    CHECK(get_platform() == p);
    {
        const BYTE *p0_now = NULL;
        const BYTE *p1_now = NULL;
        HANDLE iocp_now = NULL;
        CHECK(decode_iocp_chain(p, &p0_now, &p1_now, &iocp_now));
        CHECK(p0_now == p0 && p1_now == p1 && iocp_now == decoded_iocp);
        CHECK(get_ioport() == decoded_iocp);
    }

    // 4. Further nested MFSTARTUP_NOSOCKET preserves FULL flag (0xfffffffe).
    CHECK(mf_startup(MF_VERSION_C, MFSTARTUP_NOSOCKET_C) == HR_OK);
    CHECK(rd_u32(p + PLAT_OFF_REFS) == 3u);
    CHECK(rd_u32(p + PLAT_OFF_FLAGS) == PLAT_FLAGS_FULL);
    CHECK(get_platform() == p);

    // 5. Nested MFShutdown decrements refcount while FULL flag & stable records persist.
    CHECK(mf_shutdown() == HR_OK);
    CHECK(rd_u32(p + PLAT_OFF_REFS) == 2u);
    CHECK(rd_u32(p + PLAT_OFF_FLAGS) == PLAT_FLAGS_FULL);
    CHECK(get_platform() == p);
    {
        const BYTE *p0_now = NULL;
        const BYTE *p1_now = NULL;
        HANDLE iocp_now = NULL;
        CHECK(decode_iocp_chain(p, &p0_now, &p1_now, &iocp_now));
        CHECK(p0_now == p0 && p1_now == p1 && iocp_now == decoded_iocp);
        CHECK(get_ioport() == decoded_iocp);
    }

    CHECK(mf_shutdown() == HR_OK);
    CHECK(rd_u32(p + PLAT_OFF_REFS) == 1u);
    CHECK(rd_u32(p + PLAT_OFF_FLAGS) == PLAT_FLAGS_FULL);
    CHECK(get_platform() == p);
    CHECK(get_ioport() == decoded_iocp);

    // 6. Final MFShutdown: MFGetPlatform/MFGetIoPortHandle return NULL and old record is nulled.
    CHECK(mf_shutdown() == HR_OK);
    CHECK(get_platform() == NULL);
    CHECK(get_ioport() == NULL);
    CHECK(check_retired_record(p));

    // 7. Fresh NOSOCKET generation after final shutdown resets flags to 0xffffffff and creates a live IOCP.
    CHECK(mf_startup(MF_VERSION_C, MFSTARTUP_NOSOCKET_C) == HR_OK);
    const BYTE *p2 = get_platform();
    CHECK(p2 != NULL && get_platform() == p2);
    CHECK(check_readonly_span(p2, PLAT_MIN_SPAN));
    CHECK(rd_u32(p2 + PLAT_OFF_REFS) == 1u);
    CHECK(rd_u32(p2 + PLAT_OFF_FLAGS) == PLAT_FLAGS_NOSOCKET);
    if (p2 != p) {
        CHECK(check_retired_record(p));
    }

    HANDLE iocp2 = NULL;
    CHECK(decode_iocp_chain(p2, NULL, NULL, &iocp2));
    CHECK(verify_direct_post(mf_create_ar, &g_cb_post2, iocp2, 41u));
    CHECK(get_ioport() == iocp2);

    CHECK(mf_shutdown() == HR_OK);
    CHECK(get_platform() == NULL);
    CHECK(get_ioport() == NULL);
    CHECK(check_retired_record(p2));

    // 8. Cold MFSTARTUP_FULL starts directly at flags 0xfffffffe and retires cleanly.
    CHECK(mf_startup(MF_VERSION_C, MFSTARTUP_FULL_C) == HR_OK);
    const BYTE *p3 = get_platform();
    CHECK(p3 != NULL && get_platform() == p3);
    CHECK(check_readonly_span(p3, PLAT_MIN_SPAN));
    CHECK(rd_u32(p3 + PLAT_OFF_REFS) == 1u);
    CHECK(rd_u32(p3 + PLAT_OFF_FLAGS) == PLAT_FLAGS_FULL);
    {
        HANDLE iocp3 = NULL;
        CHECK(decode_iocp_chain(p3, NULL, NULL, &iocp3));
        CHECK(get_ioport() == iocp3);
    }
    CHECK(mf_shutdown() == HR_OK);
    CHECK(get_platform() == NULL);
    CHECK(get_ioport() == NULL);
    CHECK(check_retired_record(p3));

    CHECK(FreeLibrary(mf));
    puts("PASS zero_platform533");
    return 0;
}
