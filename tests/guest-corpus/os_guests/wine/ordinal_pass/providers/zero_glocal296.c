// Dynamic Win64 guest test for retail-verified gdi32.dll ordinal-only
// DWM composition session query export (#1005, DwmQueryCompositionId).
//
// Retail evidence:
// - Win10 x64 gdi32.dll (10240 RVA 0x46110; later delay-load RVA 0xa450),
//   gdi32full.dll (RVA 0x3e800 / 0x5aa60), x86 gdi32.dll (RVA 0xe75b0):
//   ordinal #1005 (`DwmQueryCompositionId`, () -> DWORD) loads
//   pGdiSharedMemory + 0x18009c without touching TEB.LastErrorValue.
// - Win10 10.0.19041 x64 win32kfull.sys!GrepDwmCreateComposedEvent
//   (0x2dffc..0x2e1f2): creates manual-reset DwmComposedEvent_%x retrying ++id
//   on STATUS_OBJECT_NAME_COLLISION (0xc0000035) and stores the winning id.
// - Retail x64 dwmapi.dll imports GDI32.dll!#1005 (0x180017470), formats
//   DwmComposedEvent_%x (0x180006590), calls OpenEventW(SYNCHRONIZE, FALSE, ...)
//   and WaitForSingleObject(hEvent, 30) (0x18000429c).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#ifndef SYNCHRONIZE
#define SYNCHRONIZE 0x00100000u
#endif
#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif
#ifndef WAIT_TIMEOUT
#define WAIT_TIMEOUT 0x00000102u
#endif
#ifndef S_OK
#define S_OK ((HRESULT)0)
#endif

typedef struct {
    uint32_t Data1;
    uint16_t Data2;
    uint16_t Data3;
    uint8_t  Data4[8];
} LocalGuid;

typedef DWORD   (WINAPI *PFN_DwmQueryCompositionId)(void);
typedef DWORD   (WINAPI *PFN_UniqQuery)(void);
typedef HRESULT (WINAPI *PFN_DwmIsCompositionEnabled)(BOOL *);
typedef HRESULT (WINAPI *PFN_DCompositionCreateDevice)(void *, const LocalGuid *, void **);
typedef ULONG   (WINAPI *PFN_ComRelease)(void *);
typedef HRESULT (WINAPI *PFN_DCompCommit)(void *);

// IID_IDCompositionDevice = {c37ea93a-e7aa-450d-b16f-9746cb0407f3}
static const LocalGuid kIidIDCompositionDevice = {
    0xc37ea93au, 0xe7aau, 0x450du,
    { 0xb1u, 0x6fu, 0x97u, 0x46u, 0xcbu, 0x04u, 0x07u, 0xf3u }
};

static LPCWSTR format_composed_event_unaligned(
    unsigned char *raw,
    size_t raw_cap,
    uint32_t id,
    size_t *out_bytes
) {
    static const char prefix[] = "DwmComposedEvent_";
    static const char hex[] = "0123456789abcdef";
    wchar_t tmp[40];
    size_t len = 0;

    for (size_t i = 0; prefix[i] != '\0'; ++i) {
        tmp[len++] = (wchar_t)(unsigned char)prefix[i];
    }

    wchar_t digits[8];
    size_t nd = 0;
    uint32_t v = id;
    do {
        digits[nd++] = (wchar_t)(unsigned char)hex[v & 0xFu];
        v >>= 4;
    } while (v != 0);
    while (nd > 0) {
        tmp[len++] = digits[--nd];
    }
    tmp[len++] = 0;

    size_t bytes = len * sizeof(wchar_t);
    if (bytes + 2 > raw_cap) {
        return NULL;
    }
    memset(raw, 0xA5, raw_cap);
    memcpy(raw + 1, tmp, bytes);
    *out_bytes = bytes;
    return (LPCWSTR)(const void *)(raw + 1);
}

typedef struct {
    DWORD expected_id;
    HANDLE ready_ev;
} PreCommitWaiterCtx;

static DWORD WINAPI pre_commit_waiter(LPVOID param) {
    const PreCommitWaiterCtx *ctx = (const PreCommitWaiterCtx *)param;
    unsigned char raw[96];
    size_t name_bytes = 0;
    LPCWSTR name = format_composed_event_unaligned(raw, sizeof(raw), ctx->expected_id, &name_bytes);
    if (name == NULL) {
        return 1;
    }

    HANDLE h = OpenEventW(SYNCHRONIZE, FALSE, name);
    if (h == NULL) {
        return 2;
    }
    if (WaitForSingleObject(h, 0) != WAIT_TIMEOUT) {
        CloseHandle(h);
        return 3;
    }
    if (!SetEvent(ctx->ready_ev)) {
        CloseHandle(h);
        return 4;
    }
    DWORD w = WaitForSingleObject(h, 5000);
    BOOL closed = CloseHandle(h);
    if (w != WAIT_OBJECT_0 || !closed) {
        return 5;
    }
    if (raw[0] != 0xA5 || raw[1 + name_bytes] != 0xA5) {
        return 6;
    }
    return 0;
}

typedef struct {
    PFN_DwmQueryCompositionId query_fn;
    DWORD expected_id;
} WorkerCtx;

static DWORD WINAPI composition_worker(LPVOID param) {
    const WorkerCtx *ctx = (const WorkerCtx *)param;
    SetLastError(0xCAFEBABEu);
    DWORD wid = ctx->query_fn();
    if (wid != ctx->expected_id || GetLastError() != 0xCAFEBABEu) {
        return 1;
    }

    unsigned char raw[96];
    size_t name_bytes = 0;
    LPCWSTR name = format_composed_event_unaligned(raw, sizeof(raw), wid, &name_bytes);
    if (name == NULL) {
        return 2;
    }

    HANDLE h = OpenEventW(SYNCHRONIZE, FALSE, name);
    if (h == NULL) {
        return 3;
    }
    DWORD w = WaitForSingleObject(h, 0);
    BOOL closed = CloseHandle(h);
    if (w != WAIT_OBJECT_0 || !closed) {
        return 4;
    }
    if (raw[0] != 0xA5 || raw[1 + name_bytes] != 0xA5) {
        return 5;
    }
    return 0;
}

int main(void) {
    CHECK(sizeof(LocalGuid) == 16u);

    HMODULE gdi = LoadLibraryA("gdi32.dll");
    HMODULE dwm = LoadLibraryA("dwmapi.dll");
    HMODULE dcomp = LoadLibraryA("dcomp.dll");
    CHECK(gdi != NULL && dwm != NULL && dcomp != NULL);

    // 1. Ordinal-only visibility: #1005 resolves by ordinal and never by name or "#1005".
    PFN_DwmQueryCompositionId pDwmQueryCompositionId =
        (PFN_DwmQueryCompositionId)(void *)GetProcAddress(gdi, MAKEINTRESOURCEA(1005));
    PFN_UniqQuery pAdapterUniq =
        (PFN_UniqQuery)(void *)GetProcAddress(gdi, MAKEINTRESOURCEA(1004));
    PFN_UniqQuery pDisplayChangeUniq =
        (PFN_UniqQuery)(void *)GetProcAddress(gdi, MAKEINTRESOURCEA(1015));
    PFN_UniqQuery pMonitorUniq =
        (PFN_UniqQuery)(void *)GetProcAddress(gdi, MAKEINTRESOURCEA(1016));
    CHECK(pDwmQueryCompositionId != NULL);
    CHECK(pAdapterUniq != NULL && pDisplayChangeUniq != NULL && pMonitorUniq != NULL);
    CHECK((void *)pDwmQueryCompositionId != (void *)pAdapterUniq);
    CHECK((void *)pDwmQueryCompositionId != (void *)pDisplayChangeUniq);
    CHECK((void *)pDwmQueryCompositionId != (void *)pMonitorUniq);
    CHECK(GetProcAddress(gdi, "DwmQueryCompositionId") == NULL);
    CHECK(GetProcAddress(gdi, "#1005") == NULL);

    PFN_DwmIsCompositionEnabled pDwmIsCompositionEnabled =
        (PFN_DwmIsCompositionEnabled)(void *)GetProcAddress(dwm, "DwmIsCompositionEnabled");
    CHECK(pDwmIsCompositionEnabled != NULL);

    PFN_DCompositionCreateDevice pDCompositionCreateDevice =
        (PFN_DCompositionCreateDevice)(void *)GetProcAddress(dcomp, "DCompositionCreateDevice");
    CHECK(pDCompositionCreateDevice != NULL);

    // 2. Collision avoidance matching win32kfull!GrepDwmCreateComposedEvent:
    //    pre-occupy DwmComposedEvent_1 (unsignaled event) and DwmComposedEvent_2 (mutex)
    //    before the first #1005 call so #1005 must probe forward to id == 3.
    unsigned char raw1[96], raw2[96], raw3[96];
    size_t len1 = 0, len2 = 0, len3 = 0;
    LPCWSTR name1 = format_composed_event_unaligned(raw1, sizeof(raw1), 1u, &len1);
    LPCWSTR name2 = format_composed_event_unaligned(raw2, sizeof(raw2), 2u, &len2);
    CHECK(name1 != NULL && name2 != NULL);

    SetLastError(0);
    HANDLE h_ev1 = CreateEventW(NULL, TRUE, FALSE, name1);
    CHECK(h_ev1 != NULL && GetLastError() == 0);
    HANDLE h_mtx2 = CreateMutexW(NULL, FALSE, name2);
    CHECK(h_mtx2 != NULL && GetLastError() == 0);

    SetLastError(0x13572468u);
    DWORD id = pDwmQueryCompositionId();
    CHECK(GetLastError() == 0x13572468u);
    CHECK(id == 3u);
    CHECK(pDwmQueryCompositionId() == id);
    CHECK(GetLastError() == 0x13572468u);

    // Colliding event DwmComposedEvent_1 must remain unsignaled and untouched.
    CHECK(WaitForSingleObject(h_ev1, 0) == WAIT_TIMEOUT);

    // 3. Consistency with dwmapi!DwmIsCompositionEnabled (unaligned BOOL output):
    //    composition is enabled, yet DwmComposedEvent_<id> must NOT be pre-signaled.
    unsigned char enabled_raw[sizeof(BOOL) + 2];
    memset(enabled_raw, 0x5A, sizeof(enabled_raw));
    BOOL *unaligned_enabled = (BOOL *)(void *)(enabled_raw + 1);
    CHECK(pDwmIsCompositionEnabled(unaligned_enabled) == S_OK);
    BOOL enabled_val = FALSE;
    memcpy(&enabled_val, unaligned_enabled, sizeof(enabled_val));
    CHECK(enabled_val == TRUE);
    CHECK(enabled_raw[0] == 0x5A && enabled_raw[sizeof(BOOL) + 1] == 0x5A);

    // 4. Pre-commit negative checks: consumer OpenEventW(SYNCHRONIZE) succeeds,
    //    waits time out before any guest DirectComposition frame is committed.
    LPCWSTR name3 = format_composed_event_unaligned(raw3, sizeof(raw3), id, &len3);
    CHECK(name3 != NULL);

    HANDLE h_comp = OpenEventW(SYNCHRONIZE, FALSE, name3);
    CHECK(h_comp != NULL);
    CHECK(WaitForSingleObject(h_comp, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h_comp, 20) == WAIT_TIMEOUT);

    // Negative: SYNCHRONIZE-only handle cannot modify event state.
    SetLastError(0);
    CHECK(!SetEvent(h_comp) && GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(!ResetEvent(h_comp) && GetLastError() == ERROR_ACCESS_DENIED);

    // Closing the guest handle before commit keeps the unsignaled kernel event alive.
    CHECK(CloseHandle(h_comp));
    h_comp = OpenEventW(SYNCHRONIZE, FALSE, name3);
    CHECK(h_comp != NULL);
    CHECK(WaitForSingleObject(h_comp, 0) == WAIT_TIMEOUT);

    // 5. Real guest DirectComposition device + Commit drives composed-event readiness.
    HANDLE h_ready = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(h_ready != NULL);
    PreCommitWaiterCtx waiter_ctx;
    waiter_ctx.expected_id = id;
    waiter_ctx.ready_ev = h_ready;
    HANDLE wth = CreateThread(NULL, 0, pre_commit_waiter, &waiter_ctx, 0, NULL);
    CHECK(wth != NULL);
    CHECK(WaitForSingleObject(h_ready, 5000) == WAIT_OBJECT_0);

    // Pass unaligned IID and unaligned output pointer with guard bytes.
    unsigned char iid_raw[sizeof(LocalGuid) + 2];
    memset(iid_raw, 0x3C, sizeof(iid_raw));
    memcpy(iid_raw + 1, &kIidIDCompositionDevice, sizeof(LocalGuid));

    unsigned char dev_raw[sizeof(void *) + 2];
    memset(dev_raw, 0x69, sizeof(dev_raw));

    HRESULT hr = pDCompositionCreateDevice(
        NULL,
        (const LocalGuid *)(const void *)(iid_raw + 1),
        (void **)(void *)(dev_raw + 1)
    );
    CHECK(hr == S_OK);
    CHECK(iid_raw[0] == 0x3C && iid_raw[sizeof(LocalGuid) + 1] == 0x3C);
    CHECK(dev_raw[0] == 0x69 && dev_raw[sizeof(void *) + 1] == 0x69);

    void *dev = NULL;
    memcpy(&dev, dev_raw + 1, sizeof(dev));
    CHECK(dev != NULL);

    // Creating a DComp device alone must not signal DwmComposedEvent_<id>.
    CHECK(WaitForSingleObject(h_comp, 0) == WAIT_TIMEOUT);

    void **vtbl = NULL;
    memcpy(&vtbl, dev, sizeof(vtbl));
    CHECK(vtbl != NULL);
    PFN_ComRelease pRelease = NULL;
    PFN_DCompCommit pCommit = NULL;
    memcpy(&pRelease, &vtbl[2], sizeof(pRelease));
    memcpy(&pCommit, &vtbl[3], sizeof(pCommit));
    CHECK(pRelease != NULL && pCommit != NULL);

    // Actual IDCompositionDevice::Commit transitions DwmComposedEvent_<id> to signaled.
    CHECK(pCommit(dev) == S_OK);

    // Waiter blocked before Commit wakes cleanly.
    CHECK(WaitForSingleObject(wth, 5000) == WAIT_OBJECT_0);
    DWORD waiter_exit = 99u;
    CHECK(GetExitCodeThread(wth, &waiter_exit) && waiter_exit == 0u);
    CHECK(CloseHandle(wth));
    CHECK(CloseHandle(h_ready));

    // 6. Positive post-commit checks: manual-reset signaled state persists across
    //    repeated waits and close/reopen; colliding event stays untouched.
    CHECK(WaitForSingleObject(h_comp, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h_comp, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h_ev1, 0) == WAIT_TIMEOUT);

    CHECK(CloseHandle(h_comp));
    HANDLE h_comp2 = OpenEventW(SYNCHRONIZE, FALSE, name3);
    CHECK(h_comp2 != NULL);
    CHECK(WaitForSingleObject(h_comp2, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(h_comp2));

    pRelease(dev);

    // 7. Closing colliding objects must not perturb the published composition ID or event.
    CHECK(CloseHandle(h_mtx2));
    CHECK(CloseHandle(h_ev1));
    CHECK(pDwmQueryCompositionId() == id);

    // 8. Cross-thread consistency and LastError isolation.
    WorkerCtx ctx;
    ctx.query_fn = pDwmQueryCompositionId;
    ctx.expected_id = id;
    HANDLE th = CreateThread(NULL, 0, composition_worker, &ctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    DWORD exit_code = 99u;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u);
    CHECK(CloseHandle(th));

    CHECK(raw1[0] == 0xA5 && raw1[1 + len1] == 0xA5);
    CHECK(raw2[0] == 0xA5 && raw2[1 + len2] == 0xA5);
    CHECK(raw3[0] == 0xA5 && raw3[1 + len3] == 0xA5);

    CHECK(FreeLibrary(dcomp));
    CHECK(FreeLibrary(dwm));
    CHECK(FreeLibrary(gdi));

    puts("PASS zero_glocal296");
    return 0;
}
