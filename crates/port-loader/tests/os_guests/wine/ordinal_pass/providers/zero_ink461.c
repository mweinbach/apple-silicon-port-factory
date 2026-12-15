// Win64 guest verification for win32u.dll!NtDCompositionNotifySuperWetInkWork
// using real DirectComposition application channels and active connection event
// signaling (retail Win11 win32kbase.sys / win32u.dll / dcomp.dll ABI).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define STATUS_SUCCESS          ((LONG)0x00000000)
#define STATUS_ACCESS_DENIED    ((LONG)0xC0000022)

typedef LONG (WINAPI *CreateConnFn)(BOOL, void *, HANDLE *);
typedef LONG (WINAPI *DestroyConnFn)(HANDLE);
typedef LONG (WINAPI *CreateChannelFn)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *DestroyChannelFn)(HANDLE);
typedef LONG (WINAPI *CreateSyncObjFn)(HANDLE *);
typedef LONG (WINAPI *SetCommitCompletionEventFn)(ULONG, HANDLE, LONG);
typedef LONG (WINAPI *GetBatchIdFn)(ULONG, ULONG, ULONG *);
typedef LONG (WINAPI *NotifySuperWetInkWorkFn)(ULONG);
typedef LONG (WINAPI *NotifySuperWetInkWorkRawFn)(ULONG_PTR);

typedef struct {
    HANDLE ready_ev;
    HANDLE conn_ev;
    DWORD wait_result;
} ConnWaitCtx;

static DWORD WINAPI wait_conn_event_thread(LPVOID param) {
    ConnWaitCtx *ctx = (ConnWaitCtx *)param;
    SetEvent(ctx->ready_ev);
    ctx->wait_result = WaitForSingleObject(ctx->conn_ev, 5000);
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(w32u != NULL);

    CreateConnFn create_conn =
        (CreateConnFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateConnection");
    DestroyConnFn destroy_conn =
        (DestroyConnFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyConnection");
    CreateChannelFn create_ch =
        (CreateChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateChannel");
    DestroyChannelFn destroy_ch =
        (DestroyChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyChannel");
    CreateSyncObjFn create_sync =
        (CreateSyncObjFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateSynchronizationObject");
    SetCommitCompletionEventFn set_completion_ev =
        (SetCommitCompletionEventFn)(void *)GetProcAddress(
            w32u, "NtDCompositionSetChannelCommitCompletionEvent");
    GetBatchIdFn get_batch_id =
        (GetBatchIdFn)(void *)GetProcAddress(w32u, "NtDCompositionGetBatchId");
    void *notify_proc = (void *)GetProcAddress(w32u, "NtDCompositionNotifySuperWetInkWork");

    CHECK(create_conn && destroy_conn && create_ch && destroy_ch);
    CHECK(create_sync && set_completion_ev && get_batch_id && notify_proc);

    NotifySuperWetInkWorkFn notify_ink = (NotifySuperWetInkWorkFn)notify_proc;
    NotifySuperWetInkWorkRawFn notify_ink_raw = (NotifySuperWetInkWorkRawFn)notify_proc;

    HANDLE conn_ev1 = CreateEventW(NULL, FALSE, FALSE, NULL);
    HANDLE conn_ev2 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ch_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(conn_ev1 && conn_ev2 && ch_ev && ready_ev);

    HANDLE h_sync = NULL;
    CHECK(create_sync(&h_sync) == STATUS_SUCCESS && h_sync != NULL);

    HANDLE h_ch1 = NULL;
    SIZE_T sz1 = 0x1000;
    void *map1 = NULL;
    CHECK(create_ch(&h_ch1, &sz1, &map1) == STATUS_SUCCESS);
    CHECK(h_ch1 != NULL && map1 != NULL);
    ULONG cid1 = (ULONG)(ULONG_PTR)h_ch1;

    HANDLE h_ch2 = NULL;
    SIZE_T sz2 = 0x1000;
    void *map2 = NULL;
    CHECK(create_ch(&h_ch2, &sz2, &map2) == STATUS_SUCCESS);
    CHECK(h_ch2 != NULL && map2 != NULL);
    ULONG cid2 = (ULONG)(ULONG_PTR)h_ch2;
    CHECK(cid1 != cid2);

    CHECK(set_completion_ev(cid1, ch_ev, 0) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_TIMEOUT);

    // 1. Disconnected state: invalid channels fail with STATUS_ACCESS_DENIED,
    //    live channel succeeds cleanly without mutating LastError or batch/event state.
    SetLastError(0x46100001u);
    CHECK(notify_ink(0u) == STATUS_ACCESS_DENIED);
    CHECK(notify_ink(cid1 ^ 0x40000000u) == STATUS_ACCESS_DENIED);
    CHECK(notify_ink(0xFFFFFFFFu) == STATUS_ACCESS_DENIED);
    CHECK(notify_ink_raw((ULONG_PTR)0xDEAD000000000000ULL) == STATUS_ACCESS_DENIED);
    CHECK(notify_ink(cid1) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x46100001u);

    ULONG batch = 0xBAD0u;
    CHECK(get_batch_id(cid1, 2u, &batch) == STATUS_SUCCESS && batch == 0u);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h_sync, 0) == WAIT_TIMEOUT);

    // 2. Active connection with auto-reset event conn_ev1.
    HANDLE h_conn1 = NULL;
    CHECK(create_conn(TRUE, conn_ev1, &h_conn1) == STATUS_SUCCESS && h_conn1 != NULL);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);
    CHECK(notify_ink(cid1) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);
    CHECK(destroy_ch(h_ch1) == STATUS_SUCCESS);
    CHECK(create_ch(&h_ch1, &sz1, &map1) == STATUS_SUCCESS);
    cid1 = (ULONG)(ULONG_PTR)h_ch1;
    CHECK(set_completion_ev(cid1, ch_ev, 0) == STATUS_SUCCESS);

    // Invalid channels must not signal conn_ev1 and must preserve LastError.
    SetLastError(0x46100002u);
    CHECK(notify_ink(0u) == STATUS_ACCESS_DENIED);
    CHECK(notify_ink(cid1 ^ 0x40000000u) == STATUS_ACCESS_DENIED);
    CHECK(notify_ink(0xFFFFFFFFu) == STATUS_ACCESS_DENIED);
    CHECK(notify_ink_raw((ULONG_PTR)0xDEAD000000000000ULL) == STATUS_ACCESS_DENIED);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);
    CHECK(GetLastError() == 0x46100002u);

    // Live channels signal conn_ev1 without advancing batch ID or signaling channel/sync objects.
    CHECK(notify_ink(cid1) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x46100002u);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);
    CHECK(get_batch_id(cid1, 2u, &batch) == STATUS_SUCCESS && batch == 0u);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h_sync, 0) == WAIT_TIMEOUT);

    // Retail ABI uses 32-bit ecx channel ID (upper 32 bits of rcx ignored).
    CHECK(notify_ink_raw((ULONG_PTR)0xBEEF000000000000ULL | (ULONG_PTR)cid1) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);

    // The second channel was created without a peer.
    CHECK(notify_ink(cid2) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);

    // 3. Cross-thread consumer blocked on conn_ev1 wakes on NtDCompositionNotifySuperWetInkWork.
    ConnWaitCtx ctx;
    ctx.ready_ev = ready_ev;
    ctx.conn_ev = conn_ev1;
    ctx.wait_result = 0xFFFFFFFFu;
    HANDLE th = CreateThread(NULL, 0, wait_conn_event_thread, &ctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(ready_ev, 5000) == WAIT_OBJECT_0);
    Sleep(5);

    SetLastError(0x46100003u);
    CHECK(notify_ink(cid1) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x46100003u);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CHECK(ctx.wait_result == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(th));

    // 4. Connection disconnect / NULL-event / reconnect lifecycle.
    CHECK(destroy_conn(h_conn1) == STATUS_SUCCESS);
    CHECK(notify_ink(cid1) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);

    HANDLE h_conn2 = NULL;
    CHECK(create_conn(FALSE, NULL, &h_conn2) == STATUS_SUCCESS && h_conn2 != NULL);
    CHECK(notify_ink(cid1) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(h_conn2));

    HANDLE h_conn3 = NULL;
    CHECK(create_conn(TRUE, conn_ev2, &h_conn3) == STATUS_SUCCESS && h_conn3 != NULL);
    CHECK(WaitForSingleObject(conn_ev2, 0) == WAIT_TIMEOUT);
    CHECK(notify_ink(cid1) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev2, 0) == WAIT_TIMEOUT);
    CHECK(destroy_ch(h_ch2) == STATUS_SUCCESS);
    CHECK(create_ch(&h_ch2, &sz2, &map2) == STATUS_SUCCESS);
    cid2 = (ULONG)(ULONG_PTR)h_ch2;
    CHECK(notify_ink(cid2) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev2, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev2, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev1, 0) == WAIT_TIMEOUT);
    CHECK(ResetEvent(conn_ev2));

    // 5. Destroying ch1 rejects cid1 with STATUS_ACCESS_DENIED while ch2 stays live.
    SetLastError(0x46100004u);
    CHECK(destroy_ch(h_ch1) == STATUS_SUCCESS);
    CHECK(notify_ink(cid1) == STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x46100004u);
    CHECK(WaitForSingleObject(conn_ev2, 0) == WAIT_TIMEOUT);

    CHECK(notify_ink(cid2) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x46100004u);
    CHECK(WaitForSingleObject(conn_ev2, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h_sync, 0) == WAIT_TIMEOUT);

    CHECK(destroy_ch(h_ch2) == STATUS_SUCCESS);
    CHECK(destroy_conn(h_conn3) == STATUS_SUCCESS);
    CHECK(CloseHandle(h_sync));
    CHECK(CloseHandle(ready_ev));
    CHECK(CloseHandle(ch_ev));
    CHECK(CloseHandle(conn_ev1));
    CHECK(CloseHandle(conn_ev2));

    puts("PASS zero_ink461");
    return 0;
}
