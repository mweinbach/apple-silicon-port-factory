// DirectComposition NtDCompositionSyncWait connection notification,
// blocking until guest DComp frame confirmation, and no implicit batch
// confirmation on bare channel commits.
//
// Primary binary references:
// - win32kbase.sys 10.0.26100.863:
//   - NtDCompositionSyncWait(BOOL deferred) (RVA 0x5da30): creates private
//     event, returns STATUS_ACCESS_DENIED when no default connection exists,
//     calls CConnection::Synchronize (0x5dc6c) -> CSystemChannel::Synchronize
//     (0x5de40, command 0x10a), and waits on the private event (2s timeout).
// - dwmcore.dll 10.0.26100.1000:
//   - CGlobalComposition::Partition_Synchronize (RVA 0x219e28),
//     CEventResponse vtable (0x2f1c80), OnPresentComplete (0x2061d0),
//     SendResponse (0x200800).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#ifndef STATUS_SUCCESS
#define STATUS_SUCCESS       ((LONG)0x00000000)
#endif
#ifndef STATUS_UNSUCCESSFUL
#define STATUS_UNSUCCESSFUL  ((LONG)0xC0000001)
#endif
#ifndef STATUS_ACCESS_DENIED
#define STATUS_ACCESS_DENIED ((LONG)0xC0000022)
#endif
#ifndef STATUS_NOT_FOUND
#define STATUS_NOT_FOUND     ((LONG)0xC0000225)
#endif

#define COMPOSITION_FRAME_ID_CONFIRMED 1
#define SYNC_WAIT_BOUND_MS             5000u

typedef LONG (WINAPI *SyncWaitFn)(BOOL);
typedef LONG (WINAPI *CreateConnFn)(BOOL, void *, HANDLE *);
typedef LONG (WINAPI *DestroyConnFn)(HANDLE);
typedef LONG (WINAPI *CreateChannelFn)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *DestroyChannelFn)(HANDLE);
typedef LONG (WINAPI *CommitChannelFn)(HANDLE, ULONG *, BYTE *, BYTE, HANDLE);
typedef LONG (WINAPI *GetFrameIdFn)(INT32, UINT64 *);
typedef LONG (WINAPI *GetFrameIdFromBatchFn)(ULONG, ULONG, UINT64 *);

typedef HRESULT (WINAPI *DCompCreateDeviceFn)(void *, const GUID *, void **);
typedef ATOM (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND (WINAPI *CreateWinExWFn)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int,
    HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);

typedef ULONG (WINAPI *ComReleaseFn)(void *);
typedef HRESULT (WINAPI *DevCommitFn)(void *);
typedef HRESULT (WINAPI *DevCreateTargetFn)(void *, HWND, BOOL, void **);
typedef HRESULT (WINAPI *DevCreateVisualFn)(void *, void **);
typedef HRESULT (WINAPI *TargetSetRootFn)(void *, void *);

static const GUID kIID_IDCompositionDevice = {
    0xc37ea93a, 0xe7aa, 0x450d,
    { 0xb1, 0x6f, 0x97, 0x46, 0xcb, 0x04, 0x07, 0xf3 }
};

typedef struct {
    SyncWaitFn sync_wait;
    BOOL deferred;
    volatile LONG done;
    LONG status;
    DWORD err_seed;
    DWORD last_error;
} SyncWorkerCtx;

static DWORD WINAPI sync_wait_worker(LPVOID param) {
    SyncWorkerCtx *ctx = (SyncWorkerCtx *)param;
    SetLastError(ctx->err_seed);
    ctx->status = ctx->sync_wait(ctx->deferred);
    ctx->last_error = GetLastError();
    InterlockedExchange(&ctx->done, 1);
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    CHECK(w32u && dcomp && u32);

    SyncWaitFn sync_wait =
        (SyncWaitFn)(void *)GetProcAddress(w32u, "NtDCompositionSyncWait");
    CreateConnFn create_conn =
        (CreateConnFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateConnection");
    DestroyConnFn destroy_conn =
        (DestroyConnFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyConnection");
    CreateChannelFn create_ch =
        (CreateChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateChannel");
    DestroyChannelFn destroy_ch =
        (DestroyChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyChannel");
    CommitChannelFn commit_ch =
        (CommitChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCommitChannel");
    GetFrameIdFn get_frame_id =
        (GetFrameIdFn)(void *)GetProcAddress(w32u, "NtDCompositionGetFrameId");
    GetFrameIdFromBatchFn get_frame_from_batch =
        (GetFrameIdFromBatchFn)(void *)GetProcAddress(
            w32u, "NtDCompositionGetFrameIdFromBatchId");

    DCompCreateDeviceFn create_device =
        (DCompCreateDeviceFn)(void *)GetProcAddress(dcomp, "DCompositionCreateDevice");
    RegClassExWFn reg_class =
        (RegClassExWFn)(void *)GetProcAddress(u32, "RegisterClassExW");
    UnregClassWFn unreg_class =
        (UnregClassWFn)(void *)GetProcAddress(u32, "UnregisterClassW");
    CreateWinExWFn create_win =
        (CreateWinExWFn)(void *)GetProcAddress(u32, "CreateWindowExW");
    DestroyWinFn destroy_win =
        (DestroyWinFn)(void *)GetProcAddress(u32, "DestroyWindow");
    DefWinProcWFn def_wndproc =
        (DefWinProcWFn)(void *)GetProcAddress(u32, "DefWindowProcW");

    CHECK(sync_wait && create_conn && destroy_conn);
    CHECK(create_ch && destroy_ch && commit_ch && get_frame_id && get_frame_from_batch);
    CHECK(create_device && reg_class && unreg_class && create_win && destroy_win && def_wndproc);

    // 1. Without a live connection, NtDCompositionSyncWait returns STATUS_ACCESS_DENIED.
    SetLastError(0x53800001u);
    CHECK(sync_wait(FALSE) == STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x53800001u);

    // 2. Establish an active connection with a notification event, a live channel,
    //    and a real guest DComp device + HWND target + visual root (as in zero_frame68).
    HANDLE conn_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(conn_ev != NULL);
    HANDLE conn = NULL;
    CHECK(create_conn(TRUE, conn_ev, &conn) == STATUS_SUCCESS && conn != NULL);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    HANDLE ch = NULL;
    SIZE_T ch_sz = 0x1000;
    void *ch_map = NULL;
    CHECK(create_ch(&ch, &ch_sz, &ch_map) == STATUS_SUCCESS && ch && ch_map);
    ULONG cid = (ULONG)(ULONG_PTR)ch;
    CHECK(cid != 0u);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = def_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroSync538GuestWindow";
    CHECK(reg_class(&wc) != 0);

    HWND hwnd = create_win(
        0, wc.lpszClassName, L"ZeroSync538", WS_POPUP,
        0, 0, 64, 64, NULL, NULL, wc.hInstance, NULL);
    CHECK(hwnd != NULL);

    void *dev = NULL;
    CHECK(create_device(NULL, &kIID_IDCompositionDevice, &dev) == S_OK && dev != NULL);
    void **dev_vtbl = *(void ***)dev;
    ComReleaseFn dev_release = (ComReleaseFn)dev_vtbl[2];
    DevCommitFn dev_commit = (DevCommitFn)dev_vtbl[3];
    DevCreateTargetFn dev_create_target = (DevCreateTargetFn)dev_vtbl[6];
    DevCreateVisualFn dev_create_visual = (DevCreateVisualFn)dev_vtbl[7];

    void *target = NULL;
    void *visual = NULL;
    CHECK(dev_create_target(dev, hwnd, TRUE, &target) == S_OK && target != NULL);
    CHECK(dev_create_visual(dev, &visual) == S_OK && visual != NULL);
    void **target_vtbl = *(void ***)target;
    ComReleaseFn target_release = (ComReleaseFn)target_vtbl[2];
    TargetSetRootFn target_set_root = (TargetSetRootFn)target_vtbl[3];
    void **visual_vtbl = *(void ***)visual;
    ComReleaseFn visual_release = (ComReleaseFn)visual_vtbl[2];
    CHECK(target_set_root(target, visual) == S_OK);

    UINT64 f0 = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f0) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    // 3. Worker NtDCompositionSyncWait(FALSE) notifies the active connection and blocks.
    //    A bare NtDCompositionCommitChannel must neither confirm the batch nor unblock wait.
    //    Committing an actual DComp frame confirms the batch and wakes the waiter.
    SyncWorkerCtx worker1;
    worker1.sync_wait = sync_wait;
    worker1.deferred = FALSE;
    worker1.done = 0;
    worker1.status = STATUS_UNSUCCESSFUL;
    worker1.err_seed = 0x53801111u;
    worker1.last_error = 0u;
    HANDLE th1 = CreateThread(NULL, 0, sync_wait_worker, &worker1, 0, NULL);
    CHECK(th1 != NULL);

    CHECK(WaitForSingleObject(conn_ev, SYNC_WAIT_BOUND_MS) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(InterlockedCompareExchange(&worker1.done, 0, 0) == 0);
    CHECK(WaitForSingleObject(th1, 0) == WAIT_TIMEOUT);

    ULONG b1 = 0;
    BYTE in_sync = 1;
    SetLastError(0x53800002u);
    CHECK(commit_ch(ch, &b1, &in_sync, 0, NULL) == STATUS_SUCCESS && b1 == 1u);
    CHECK(GetLastError() == 0x53800002u);

    UINT64 f_after_bare = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f_after_bare) == STATUS_SUCCESS);
    CHECK(f_after_bare == f0);

    UINT64 fid = 0x1122334455667788ULL;
    CHECK(get_frame_from_batch(cid, b1, &fid) == STATUS_NOT_FOUND && fid == 0ULL);
    CHECK(InterlockedCompareExchange(&worker1.done, 0, 0) == 0);
    CHECK(WaitForSingleObject(th1, 0) == WAIT_TIMEOUT);

    CHECK(dev_commit(dev) == S_OK);
    CHECK(WaitForSingleObject(th1, SYNC_WAIT_BOUND_MS) == WAIT_OBJECT_0);
    CHECK(InterlockedCompareExchange(&worker1.done, 0, 0) == 1);
    CHECK(worker1.status == STATUS_SUCCESS);
    CHECK(worker1.last_error == 0x53801111u);
    CHECK(CloseHandle(th1));

    UINT64 f1 = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f1) == STATUS_SUCCESS && f1 > f0);
    fid = 0;
    CHECK(get_frame_from_batch(cid, b1, &fid) == STATUS_SUCCESS && fid == f1);

    // 4. Subsequent bare channel commit still does not implicitly confirm a frame,
    //    and a deferred request needs two distinct passes.
    ULONG b2 = 0;
    in_sync = 1;
    SetLastError(0x53800003u);
    CHECK(commit_ch(ch, &b2, &in_sync, 0, NULL) == STATUS_SUCCESS && b2 == 2u);
    CHECK(GetLastError() == 0x53800003u);

    UINT64 f_after_b2 = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f_after_b2) == STATUS_SUCCESS);
    CHECK(f_after_b2 == f1);
    fid = 0x1122334455667788ULL;
    CHECK(get_frame_from_batch(cid, b2, &fid) == STATUS_NOT_FOUND && fid == 0ULL);
    fid = 0;
    CHECK(get_frame_from_batch(cid, b1, &fid) == STATUS_SUCCESS && fid == f1);

    CHECK(ResetEvent(conn_ev));
    SyncWorkerCtx worker2;
    worker2.sync_wait = sync_wait;
    worker2.deferred = TRUE;
    worker2.done = 0;
    worker2.status = STATUS_UNSUCCESSFUL;
    worker2.err_seed = 0x53802222u;
    worker2.last_error = 0u;
    HANDLE th2 = CreateThread(NULL, 0, sync_wait_worker, &worker2, 0, NULL);
    CHECK(th2 != NULL);

    CHECK(WaitForSingleObject(conn_ev, SYNC_WAIT_BOUND_MS) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(InterlockedCompareExchange(&worker2.done, 0, 0) == 0);
    CHECK(WaitForSingleObject(th2, 0) == WAIT_TIMEOUT);
    fid = 0x1122334455667788ULL;
    CHECK(get_frame_from_batch(cid, b2, &fid) == STATUS_NOT_FOUND && fid == 0ULL);

    CHECK(dev_commit(dev) == S_OK);
    UINT64 f2 = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f2) == STATUS_SUCCESS && f2 > f1);
    CHECK(get_frame_from_batch(cid, b2, &fid) == STATUS_SUCCESS && fid == f2);
    CHECK(WaitForSingleObject(th2, 0) == WAIT_TIMEOUT);
    CHECK(dev_commit(dev) == S_OK);
    CHECK(WaitForSingleObject(th2, SYNC_WAIT_BOUND_MS) == WAIT_OBJECT_0);
    CHECK(InterlockedCompareExchange(&worker2.done, 0, 0) == 1);
    CHECK(worker2.status == STATUS_SUCCESS);
    CHECK(worker2.last_error == 0x53802222u);
    CHECK(CloseHandle(th2));

    UINT64 f3 = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f3) == STATUS_SUCCESS && f3 > f2);
    fid = 0;
    CHECK(get_frame_from_batch(cid, b2, &fid) == STATUS_SUCCESS && fid == f2);
    fid = 0;
    CHECK(get_frame_from_batch(cid, b1, &fid) == STATUS_SUCCESS && fid == f1);

    // 5. Teardown and verify no-connection STATUS_ACCESS_DENIED after destroy.
    CHECK(destroy_ch(ch) == STATUS_SUCCESS);
    visual_release(visual);
    target_release(target);
    dev_release(dev);
    CHECK(destroy_win(hwnd));
    CHECK(unreg_class(wc.lpszClassName, wc.hInstance));

    SetLastError(0x53800004u);
    CHECK(destroy_conn(conn) == STATUS_SUCCESS);
    CHECK(sync_wait(FALSE) == STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x53800004u);
    CHECK(CloseHandle(conn_ev));

    puts("PASS zero_sync538");
    return 0;
}
