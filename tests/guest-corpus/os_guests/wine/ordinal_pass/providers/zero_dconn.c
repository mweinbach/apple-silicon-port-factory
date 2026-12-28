// Win64 guest verification for win32u.dll DirectComposition connection lifecycle,
// shared-section binding, waitable synchronization objects, and channel commit
// completion events.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define STATUS_SUCCESS              ((LONG)0x00000000)
#define STATUS_ACCESS_VIOLATION     ((LONG)0xC0000005)
#define STATUS_INVALID_HANDLE       ((LONG)0xC0000008)
#define STATUS_INVALID_PARAMETER    ((LONG)0xC000000D)
#define STATUS_ACCESS_DENIED        ((LONG)0xC0000022)
#define STATUS_OBJECT_TYPE_MISMATCH ((LONG)0xC0000024)

#define SEC_COMMIT_ATTR             0x08000000u

typedef struct {
    PVOID BaseAddress;
    ULONG Attributes;
    ULONG Pad;
    LARGE_INTEGER Size;
} SectionBasicInfo;

_Static_assert(sizeof(SectionBasicInfo) == 24, "SECTION_BASIC_INFORMATION size");

typedef LONG (WINAPI *CreateConnFn)(BOOL, void *, HANDLE *);
typedef LONG (WINAPI *DestroyConnFn)(HANDLE);
typedef LONG (WINAPI *CreateChannelFn)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *DestroyChannelFn)(HANDLE);
typedef LONG (WINAPI *CreateAndBindSharedSectionFn)(ULONG, ULONG, SIZE_T, HANDLE *);
typedef LONG (WINAPI *CreateSyncObjFn)(HANDLE *);
typedef LONG (WINAPI *CommitSyncObjFn)(HANDLE);
typedef LONG (WINAPI *CommitChannelFn)(HANDLE, ULONG *, BYTE *, ULONG, HANDLE);
typedef LONG (WINAPI *SetCommitCompletionEventFn)(ULONG, HANDLE, LONG);
typedef LONG (WINAPI *WaitCompositorClockFn)(ULONG, const HANDLE *, ULONG);
typedef LONG (WINAPI *NtQuerySectionFn)(HANDLE, ULONG, void *, SIZE_T, SIZE_T *);

typedef struct {
    HANDLE sync_obj;
    DWORD wait_result;
} SyncWaitCtx;

static DWORD WINAPI wait_sync_thread(LPVOID param) {
    SyncWaitCtx *ctx = (SyncWaitCtx *)param;
    ctx->wait_result = WaitForSingleObject(ctx->sync_obj, 5000);
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE ntdll = LoadLibraryW(L"ntdll.dll");
    CHECK(w32u && ntdll);

    CreateConnFn create_conn = (CreateConnFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateConnection");
    DestroyConnFn destroy_conn = (DestroyConnFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyConnection");
    CreateChannelFn create_ch = (CreateChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateChannel");
    DestroyChannelFn destroy_ch = (DestroyChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyChannel");
    CreateAndBindSharedSectionFn create_shared_sec =
        (CreateAndBindSharedSectionFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateAndBindSharedSection");
    CreateSyncObjFn create_sync =
        (CreateSyncObjFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateSynchronizationObject");
    CommitSyncObjFn commit_sync =
        (CommitSyncObjFn)(void *)GetProcAddress(w32u, "NtDCompositionCommitSynchronizationObject");
    SetCommitCompletionEventFn set_completion_ev =
        (SetCommitCompletionEventFn)(void *)GetProcAddress(w32u, "NtDCompositionSetChannelCommitCompletionEvent");
    WaitCompositorClockFn wait_clock =
        (WaitCompositorClockFn)(void *)GetProcAddress(w32u, "NtDCompositionWaitForCompositorClock");
    NtQuerySectionFn query_section =
        (NtQuerySectionFn)(void *)GetProcAddress(ntdll, "NtQuerySection");

    CHECK(create_conn && destroy_conn && create_ch && destroy_ch && create_shared_sec);
    CHECK(create_sync && commit_sync && set_completion_ev && wait_clock && query_section);
    CommitChannelFn commit_channel = (CommitChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCommitChannel");
    CHECK(commit_channel);

    // Pre-connection app channel (connection id 0 binding) never signals later peers.
    HANDLE h_pre_ch = NULL;
    SIZE_T pre_sz = 0x1000;
    void *pre_map = NULL;
    CHECK(create_ch(&h_pre_ch, &pre_sz, &pre_map) == STATUS_SUCCESS && h_pre_ch != NULL && pre_map != NULL);

    // 1. DirectComposition connection singleton lifecycle + event wrapper + unaligned copyout.
    HANDLE conn_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(conn_ev != NULL);

    SetLastError(0x13579BDF);

    BYTE conn_buf[10];
    memset(conn_buf, 0xAA, sizeof(conn_buf));
    HANDLE sentinel = (HANDLE)(ULONG_PTR)0xDEADBEEFULL;
    memcpy(conn_buf + 1, &sentinel, sizeof(sentinel));

    CHECK(create_conn(FALSE, NULL, NULL) == STATUS_INVALID_PARAMETER);
    CHECK(create_conn(TRUE, (void *)(ULONG_PTR)0x77777770ULL, (HANDLE *)(conn_buf + 1)) == STATUS_INVALID_HANDLE);
    HANDLE check_h = NULL;
    memcpy(&check_h, conn_buf + 1, sizeof(check_h));
    CHECK(check_h == sentinel);

    HANDLE sync_for_type_check = NULL;
    CHECK(create_sync(&sync_for_type_check) == STATUS_SUCCESS && sync_for_type_check != NULL);
    CHECK(create_conn(TRUE, sync_for_type_check, (HANDLE *)(conn_buf + 1)) == STATUS_OBJECT_TYPE_MISMATCH);
    memcpy(&check_h, conn_buf + 1, sizeof(check_h));
    CHECK(check_h == sentinel);

    CHECK(create_conn(TRUE, conn_ev, (HANDLE *)(conn_buf + 1)) == STATUS_SUCCESS);
    CHECK(conn_buf[0] == 0xAA && conn_buf[9] == 0xAA);
    HANDLE h_conn = NULL;
    memcpy(&h_conn, conn_buf + 1, sizeof(h_conn));
    CHECK(h_conn != NULL && h_conn != sentinel);

    // Second concurrent connection is rejected with STATUS_ACCESS_DENIED.
    HANDLE h_conn2 = sentinel;
    CHECK(create_conn(FALSE, NULL, &h_conn2) == STATUS_ACCESS_DENIED);
    CHECK(h_conn2 == sentinel);
    CHECK(GetLastError() == 0x13579BDF);

    // Connection event starts unsignaled; standalone sync commit wakes local waiters
    // without ever signaling the connection event.
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(sync_for_type_check, 0) == WAIT_TIMEOUT);
    SetLastError(0x13579BE0);
    CHECK(commit_sync(sync_for_type_check) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x13579BE0);
    CHECK(WaitForSingleObject(sync_for_type_check, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(commit_sync(sync_for_type_check) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    // Pre-connection channel (id 0) never signals active peer; channel created
    // during active peer signals conn_ev on every successful commit (even deferred).
    ULONG conn_batch = 0;
    BYTE conn_in_sync = 1;
    CHECK(commit_channel(h_pre_ch, &conn_batch, &conn_in_sync, 0, NULL) == STATUS_SUCCESS
          && conn_batch == 1 && conn_in_sync == 0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    HANDLE h_conn_ch = NULL;
    SIZE_T conn_ch_sz = 0x1000;
    void *conn_ch_map = NULL;
    CHECK(create_ch(&h_conn_ch, &conn_ch_sz, &conn_ch_map) == STATUS_SUCCESS
          && h_conn_ch != NULL && conn_ch_map != NULL);
    CHECK(commit_channel(h_conn_ch, &conn_batch, &conn_in_sync, 0, NULL) == STATUS_SUCCESS
          && conn_batch == 1 && conn_in_sync == 0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    HANDLE h_conn_sync = NULL;
    CHECK(create_sync(&h_conn_sync) == STATUS_SUCCESS && h_conn_sync != NULL);
    CHECK(commit_channel(h_conn_ch, &conn_batch, &conn_in_sync, 1, h_conn_sync) == STATUS_SUCCESS
          && conn_batch == 2 && conn_in_sync == 0);
    CHECK(WaitForSingleObject(h_conn_sync, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(commit_sync(h_conn_sync) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_conn_sync, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(h_conn_sync));

    // Destroy connection negative and positive checks.
    SetLastError(0x13579BE1);
    CHECK(destroy_conn(NULL) == STATUS_INVALID_HANDLE);
    CHECK(destroy_conn(conn_ev) == STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(destroy_conn(h_conn) == STATUS_SUCCESS);
    CHECK(destroy_conn(h_conn) == STATUS_INVALID_HANDLE);

    // Recreating connection after destruction succeeds; CloseHandle also clears singleton.
    CHECK(create_conn(FALSE, NULL, &h_conn2) == STATUS_SUCCESS && h_conn2 != NULL);
    CHECK(GetLastError() == 0x13579BE1);
    CHECK(CloseHandle(h_conn2));
    CHECK(destroy_conn(h_conn2) == STATUS_INVALID_HANDLE);

    HANDLE h_conn3 = NULL;
    CHECK(create_conn(TRUE, conn_ev, &h_conn3) == STATUS_SUCCESS && h_conn3 != NULL);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    // Channels created before connection (id 0) or on a retired connection never signal the new peer.
    CHECK(commit_channel(h_pre_ch, &conn_batch, &conn_in_sync, 0, NULL) == STATUS_SUCCESS
          && conn_batch == 2);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(commit_channel(h_conn_ch, &conn_batch, &conn_in_sync, 0, NULL) == STATUS_SUCCESS
          && conn_batch == 3);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(destroy_conn(h_conn3) == STATUS_SUCCESS);

    CHECK(destroy_ch(h_conn_ch) == STATUS_SUCCESS);
    CHECK(destroy_ch(h_pre_ch) == STATUS_SUCCESS);
    CHECK(CloseHandle(sync_for_type_check));
    CHECK(CloseHandle(conn_ev));

    // 2. Channel + NtDCompositionCreateAndBindSharedSection + real section mapping & query.
    SetLastError(0x2468ACE0);

    HANDLE h_ch = NULL;
    SIZE_T ch_sz = 0x1000;
    void *ch_map = NULL;
    CHECK(create_ch(&h_ch, &ch_sz, &ch_map) == STATUS_SUCCESS);
    CHECK(h_ch != NULL && ch_sz == 0x1000 && ch_map != NULL);
    ULONG cid = (ULONG)(ULONG_PTR)h_ch;

    BYTE sec_buf[10];
    memset(sec_buf, 0xBB, sizeof(sec_buf));
    memcpy(sec_buf + 1, &sentinel, sizeof(sentinel));

    CHECK(create_shared_sec(0, 1, 0x1000, (HANDLE *)(sec_buf + 1)) == STATUS_INVALID_HANDLE);
    CHECK(create_shared_sec(cid ^ 0x4000u, 1, 0x1000, (HANDLE *)(sec_buf + 1)) == STATUS_INVALID_HANDLE);
    CHECK(create_shared_sec(cid, 0, 0x1000, (HANDLE *)(sec_buf + 1)) == STATUS_INVALID_PARAMETER);
    CHECK(create_shared_sec(cid, 1, 0, (HANDLE *)(sec_buf + 1)) == STATUS_INVALID_PARAMETER);
    CHECK(create_shared_sec(cid, 1, (SIZE_T)(65u * 1024u * 1024u), (HANDLE *)(sec_buf + 1)) == STATUS_INVALID_PARAMETER);
    CHECK(create_shared_sec(cid, 1, 0x1000, NULL) == STATUS_ACCESS_VIOLATION);
    memcpy(&check_h, sec_buf + 1, sizeof(check_h));
    CHECK(check_h == sentinel);

    CHECK(create_shared_sec(cid, 9, 0x1500, (HANDLE *)(sec_buf + 1)) == STATUS_SUCCESS);
    CHECK(sec_buf[0] == 0xBB && sec_buf[9] == 0xBB);
    HANDLE h_sec = NULL;
    memcpy(&h_sec, sec_buf + 1, sizeof(h_sec));
    CHECK(h_sec != NULL && h_sec != sentinel);

    // Duplicate resource ID binding on the same live channel fails without mutating output.
    HANDLE dup_sec = sentinel;
    CHECK(create_shared_sec(cid, 9, 0x1000, &dup_sec) == STATUS_INVALID_PARAMETER);
    CHECK(dup_sec == sentinel);
    CHECK(GetLastError() == 0x2468ACE0);

    // Verify section handle via NtQuerySection and shared dual MapViewOfFile coherence.
    SectionBasicInfo sbi;
    memset(&sbi, 0, sizeof(sbi));
    SIZE_T ret_len = 0;
    CHECK(query_section(h_sec, 0, &sbi, sizeof(sbi), &ret_len) == STATUS_SUCCESS);
    CHECK(ret_len == sizeof(sbi));
    CHECK(sbi.Attributes == SEC_COMMIT_ATTR);
    CHECK(sbi.Size.QuadPart == 0x2000);

    BYTE *view1 = (BYTE *)MapViewOfFile(h_sec, FILE_MAP_ALL_ACCESS, 0, 0, 0x2000);
    BYTE *view2 = (BYTE *)MapViewOfFile(h_sec, FILE_MAP_ALL_ACCESS, 0, 0, 0x2000);
    CHECK(view1 != NULL && view2 != NULL);
    view1[0] = 0x3A;
    view1[0x1FFF] = 0xA3;
    CHECK(view2[0] == 0x3A && view2[0x1FFF] == 0xA3);

    // 3. Synchronization objects (cross-thread wait + compositor clock) & channel completion events.
    HANDLE ev1 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev2 = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev1 != NULL && ev2 != NULL);

    SetLastError(0x3579BDF1);
    BYTE sync_buf[10];
    memset(sync_buf, 0xCC, sizeof(sync_buf));
    CHECK(create_sync(NULL) == STATUS_ACCESS_VIOLATION);
    CHECK(create_sync((HANDLE *)(sync_buf + 1)) == STATUS_SUCCESS);
    CHECK(sync_buf[0] == 0xCC && sync_buf[9] == 0xCC);
    HANDLE h_sync = NULL;
    memcpy(&h_sync, sync_buf + 1, sizeof(h_sync));
    CHECK(h_sync != NULL);
    CHECK(GetLastError() == 0x3579BDF1);
    CHECK(WaitForSingleObject(h_sync, 0) == WAIT_TIMEOUT);

    SetLastError(0x3579BDF2);
    CHECK(commit_sync(NULL) == STATUS_INVALID_HANDLE);
    CHECK(commit_sync(ev1) == STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(commit_sync(h_sec) == STATUS_OBJECT_TYPE_MISMATCH);

    CHECK(set_completion_ev(0, ev1, 0) == STATUS_INVALID_HANDLE);
    CHECK(set_completion_ev(cid ^ 0x3333u, ev1, 0) == STATUS_INVALID_HANDLE);
    CHECK(set_completion_ev(cid, (HANDLE)(ULONG_PTR)0x77778880ULL, 0) == STATUS_INVALID_HANDLE);
    CHECK(set_completion_ev(cid, h_sync, 0) == STATUS_OBJECT_TYPE_MISMATCH);

    // Nonzero flag signals immediately on an idle local channel.
    CHECK(set_completion_ev(cid, ev1, 1) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x3579BDF2);
    CHECK(WaitForSingleObject(ev1, 0) == WAIT_OBJECT_0);
    CHECK(ResetEvent(ev1));

    // Replacing with ev2 (flags == 0) arms ev2 without signaling ev1 or ev2 yet.
    SetLastError(0x3579BDF3);
    CHECK(set_completion_ev(cid, ev2, 0) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x3579BDF3);
    CHECK(WaitForSingleObject(ev1, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(ev2, 0) == WAIT_TIMEOUT);

    // Cross-thread wait on h_sync woken by NtDCompositionCommitSynchronizationObject.
    SyncWaitCtx wait_ctx;
    wait_ctx.sync_obj = h_sync;
    wait_ctx.wait_result = 0xFFFFFFFFu;
    HANDLE th = CreateThread(NULL, 0, wait_sync_thread, &wait_ctx, 0, NULL);
    CHECK(th != NULL);

    SetLastError(0x3579BDF4);
    CHECK(commit_sync(h_sync) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x3579BDF4);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CHECK(wait_ctx.wait_result == WAIT_OBJECT_0);
    CHECK(CloseHandle(th));

    CHECK(WaitForSingleObject(h_sync, 0) == WAIT_OBJECT_0);
    CHECK(wait_clock(1, &h_sync, 0) == 0);
    CHECK(WaitForSingleObject(ev2, 0) == WAIT_TIMEOUT);
    BYTE in_sync = 0;
    ULONG batch = 0;
    CHECK(commit_channel(h_ch, &batch, &in_sync, 0, NULL) == STATUS_SUCCESS && batch == 1);
    CHECK(WaitForSingleObject(ev2, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(ev1, 0) == WAIT_TIMEOUT);

    // Clearing the completion event with NULL prevents signaling on subsequent commits.
    CHECK(ResetEvent(ev2));
    SetLastError(0x3579BDF5);
    CHECK(set_completion_ev(cid, NULL, 0) == STATUS_SUCCESS);

    HANDLE h_sync2 = NULL;
    CHECK(create_sync(&h_sync2) == STATUS_SUCCESS && h_sync2 != NULL);
    CHECK(commit_sync(h_sync2) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x3579BDF5);
    CHECK(commit_channel(h_ch, &batch, &in_sync, 0, NULL) == STATUS_SUCCESS && batch == 2);
    CHECK(WaitForSingleObject(ev2, 0) == WAIT_TIMEOUT);

    // Destroy channel -> further binds/completion-event registrations fail, caller section stays valid.
    SetLastError(0x3579BDF6);
    CHECK(destroy_ch(h_ch) == STATUS_SUCCESS);
    CHECK(create_shared_sec(cid, 10, 0x1000, &dup_sec) == STATUS_INVALID_HANDLE);
    CHECK(set_completion_ev(cid, ev1, 0) == STATUS_INVALID_HANDLE);
    CHECK(GetLastError() == 0x3579BDF6);
    CHECK(view2[0] == 0x3A);

    CHECK(UnmapViewOfFile(view1));
    CHECK(UnmapViewOfFile(view2));
    CHECK(CloseHandle(h_sec));
    CHECK(CloseHandle(h_sync));
    CHECK(CloseHandle(h_sync2));
    CHECK(CloseHandle(ev1));
    CHECK(CloseHandle(ev2));

    puts("PASS zero_dconn");
    return 0;
}
