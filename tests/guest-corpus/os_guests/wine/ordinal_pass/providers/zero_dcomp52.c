// Win64 guest verification for win32u.dll DirectComposition channel commit
// syscall (`NtDCompositionCommitChannel`): live channel validation, odd-aligned
// optional output copyout, per-channel monotonic batch IDs, armed channel
// commit-completion event signaling, cross-thread DCompSynchronizationObject
// commit, and peer-bound connection event notification.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define STATUS_SUCCESS              ((LONG)0x00000000)
#define STATUS_ACCESS_VIOLATION     ((LONG)0xC0000005)
#define STATUS_INVALID_HANDLE       ((LONG)0xC0000008)
#define STATUS_INVALID_PARAMETER    ((LONG)0xC000000D)

typedef LONG (WINAPI *CreateChannelFn)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *DestroyChannelFn)(HANDLE);
typedef LONG (WINAPI *CommitChannelFn)(HANDLE, ULONG *, BYTE *, BYTE, HANDLE);
typedef LONG (WINAPI *CreateConnFn)(BOOL, void *, HANDLE *);
typedef LONG (WINAPI *DestroyConnFn)(HANDLE);
typedef LONG (WINAPI *CreateSyncObjFn)(HANDLE *);
typedef LONG (WINAPI *CommitSyncObjFn)(HANDLE);
typedef LONG (WINAPI *SetCommitCompletionEventFn)(ULONG, HANDLE, LONG);
typedef LONG (WINAPI *WaitCompositorClockFn)(ULONG, const HANDLE *, ULONG);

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
    CHECK(w32u != NULL);

    CreateChannelFn create_ch =
        (CreateChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateChannel");
    DestroyChannelFn destroy_ch =
        (DestroyChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyChannel");
    CommitChannelFn commit_ch =
        (CommitChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCommitChannel");
    CreateConnFn create_conn =
        (CreateConnFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateConnection");
    DestroyConnFn destroy_conn =
        (DestroyConnFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyConnection");
    CreateSyncObjFn create_sync =
        (CreateSyncObjFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateSynchronizationObject");
    CommitSyncObjFn commit_sync =
        (CommitSyncObjFn)(void *)GetProcAddress(w32u, "NtDCompositionCommitSynchronizationObject");
    SetCommitCompletionEventFn set_completion_ev =
        (SetCommitCompletionEventFn)(void *)GetProcAddress(
            w32u, "NtDCompositionSetChannelCommitCompletionEvent");
    WaitCompositorClockFn wait_clock =
        (WaitCompositorClockFn)(void *)GetProcAddress(
            w32u, "NtDCompositionWaitForCompositorClock");

    typedef LONG (WINAPI *GetBatchFn)(ULONG, ULONG, ULONG *);
    typedef LONG (WINAPI *WaitChannelFn)(ULONG, BOOL);
    WaitChannelFn wait_channel = (WaitChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionWaitForChannel");
    CHECK(wait_channel);
    typedef LONG (WINAPI *BindFn)(ULONG, ULONG, SIZE_T, HANDLE *);
    typedef LONG (WINAPI *ReleaseAllFn)(ULONG, BYTE *);
    GetBatchFn batch = (GetBatchFn)(void *)GetProcAddress(w32u, "NtDCompositionGetBatchId");
    BindFn bind_section = (BindFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateAndBindSharedSection");
    ReleaseAllFn release_all = (ReleaseAllFn)(void *)GetProcAddress(w32u, "NtDCompositionReleaseAllResources");
    CHECK(create_ch && destroy_ch && commit_ch && batch && release_all && bind_section);
    CHECK(create_conn && destroy_conn && create_sync && commit_sync);
    CHECK(set_completion_ev && wait_clock);

    CHECK(wait_channel(0, FALSE) == (LONG)0xc0000022);
    // 1. Create two live channels and arm a commit-completion event on channel 1.
    HANDLE ch1 = NULL, ch2 = NULL;
    SIZE_T sz1 = 0x1000, sz2 = 0x1000;
    void *map1 = NULL, *map2 = NULL;
    CHECK(create_ch(&ch1, &sz1, &map1) == STATUS_SUCCESS && ch1 != NULL && map1 != NULL);
    CHECK(create_ch(&ch2, &sz2, &map2) == STATUS_SUCCESS && ch2 != NULL && map2 != NULL);
    CHECK(ch1 != ch2);
    ULONG cid1 = (ULONG)(ULONG_PTR)ch1;
    CHECK(wait_channel(cid1, FALSE) == STATUS_SUCCESS);

    HANDLE ch_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE conn_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ch_ev != NULL && conn_ev != NULL);
    CHECK(set_completion_ev(cid1, ch_ev, 0) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_TIMEOUT);

    HANDLE conn = NULL;
    CHECK(create_conn(TRUE, conn_ev, &conn) == STATUS_SUCCESS && conn != NULL);

    // Odd-aligned (+1 byte) output buffers with guard sentinels.
    BYTE batch_buf[6];
    BYTE sync_buf[6];
    memset(batch_buf, 0xAA, sizeof(batch_buf));
    memset(sync_buf, 0xBB, sizeof(sync_buf));
    ULONG sentinel_batch = 0xDEADC0DEu;
    BYTE sentinel_sync = 0x55;
    memcpy(batch_buf + 1, &sentinel_batch, sizeof(sentinel_batch));
    memcpy(sync_buf + 1, &sentinel_sync, sizeof(sentinel_sync));

    // 2. Negative checks: invalid channel, bad or overlapping output pointers.
    SetLastError(0x52001357u);
    CHECK(commit_ch(NULL, (ULONG *)(batch_buf + 1), (BYTE *)(sync_buf + 1), FALSE, NULL)
          == STATUS_INVALID_HANDLE);
    CHECK(commit_ch(
              (HANDLE)(((ULONG_PTR)1u << 32) | (ULONG_PTR)cid1),
              (ULONG *)(batch_buf + 1),
              (BYTE *)(sync_buf + 1),
              FALSE,
              NULL)
          == STATUS_INVALID_HANDLE);
    CHECK(commit_ch(
              (HANDLE)(ULONG_PTR)(cid1 ^ 0x7FFFu),
              (ULONG *)(batch_buf + 1),
              (BYTE *)(sync_buf + 1),
              FALSE,
              NULL)
          == STATUS_INVALID_HANDLE);
    CHECK(commit_ch(ch1, (ULONG *)(ULONG_PTR)0x10u, (BYTE *)(sync_buf + 1), FALSE, NULL)
          == STATUS_ACCESS_VIOLATION);
    CHECK(commit_ch(ch1, (ULONG *)(batch_buf + 1), (BYTE *)(ULONG_PTR)0x10u, FALSE, NULL)
          == STATUS_ACCESS_VIOLATION);
    CHECK(commit_ch(ch1, (ULONG *)(batch_buf + 1), batch_buf + 4, FALSE, NULL)
          == STATUS_INVALID_PARAMETER);

    ULONG got_batch = 0;
    BYTE got_sync = FALSE;
    memcpy(&got_batch, batch_buf + 1, sizeof(got_batch));
    memcpy(&got_sync, sync_buf + 1, sizeof(got_sync));
    CHECK(got_batch == sentinel_batch && got_sync == sentinel_sync);
    CHECK(batch_buf[0] == 0xAA && batch_buf[5] == 0xAA);
    CHECK(sync_buf[0] == 0xBB && sync_buf[2] == 0xBB);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(GetLastError() == 0x52001357u);

    // 3. Positive commit without sync object: odd-aligned copyout + completion-event signaling.
    CHECK(commit_ch(ch1, (ULONG *)(batch_buf + 1), (BYTE *)(sync_buf + 1), FALSE, NULL)
          == STATUS_SUCCESS);
    memcpy(&got_batch, batch_buf + 1, sizeof(got_batch));
    memcpy(&got_sync, sync_buf + 1, sizeof(got_sync));
    CHECK(got_batch == 1u && got_sync == FALSE);
    CHECK(wait_channel(cid1, TRUE) == STATUS_SUCCESS);
    CHECK(batch_buf[0] == 0xAA && batch_buf[5] == 0xAA);
    CHECK(sync_buf[0] == 0xBB && sync_buf[2] == 0xBB);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(ResetEvent(ch_ev));

    CHECK(commit_ch(ch1, NULL, NULL, FALSE, NULL) == STATUS_INVALID_PARAMETER);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_TIMEOUT);
    CHECK(commit_ch(ch1, NULL, &got_sync, FALSE, NULL) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_OBJECT_0);
    CHECK(ResetEvent(ch_ev));

    // Independent per-channel batch counter on channel 2.
    ULONG ch2_batch = 0;
    BYTE ch2_sync = TRUE;
    CHECK(commit_ch(ch2, &ch2_batch, &ch2_sync, FALSE, NULL) == STATUS_SUCCESS);
    CHECK(ch2_batch == 1u && ch2_sync == FALSE);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_TIMEOUT);
    ULONG saved_batch = 0;
    CHECK(batch(cid1, 2, &saved_batch) == 0 && saved_batch == 2);
    HANDLE first = NULL, second = NULL;
    BYTE pending[2] = {0x5a, 0x5a};
    CHECK(bind_section(cid1, 1, 4096, &first) == 0);
    CHECK(release_all(cid1, NULL) == STATUS_ACCESS_VIOLATION);
    CHECK(bind_section(cid1, 1, 4096, &second) == STATUS_INVALID_PARAMETER);
    CHECK(release_all(cid1, pending) == 0 && !pending[0] && pending[1] == 0x5a);
    CHECK(bind_section(cid1, 1, 4096, &second) == 0);
    CHECK(CloseHandle(first) && CloseHandle(second));
    CHECK(ResetEvent(ch_ev));

    // 4. Commit with uncommitted DCompSynchronizationObject defers app completion
    //    until explicit NtDCompositionCommitSynchronizationObject.
    HANDLE h_sync = NULL;
    CHECK(create_sync(&h_sync) == STATUS_SUCCESS && h_sync != NULL);
    CHECK(WaitForSingleObject(h_sync, 0) == WAIT_TIMEOUT);

    SyncWaitCtx wait_ctx;
    wait_ctx.sync_obj = h_sync;
    wait_ctx.wait_result = 0xFFFFFFFFu;
    HANDLE th = CreateThread(NULL, 0, wait_sync_thread, &wait_ctx, 0, NULL);
    CHECK(th != NULL);

    SetLastError(0x52002468u);
    BYTE preset_true = TRUE;
    memcpy(sync_buf + 1, &preset_true, sizeof(preset_true));
    CHECK(commit_ch(ch1, (ULONG *)(batch_buf + 1), (BYTE *)(sync_buf + 1), TRUE, h_sync)
          == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x52002468u);
    memcpy(&got_batch, batch_buf + 1, sizeof(got_batch));
    memcpy(&got_sync, sync_buf + 1, sizeof(got_sync));
    CHECK(got_batch == 3u && got_sync == FALSE);
    CHECK(batch_buf[0] == 0xAA && batch_buf[5] == 0xAA);
    CHECK(sync_buf[0] == 0xBB && sync_buf[2] == 0xBB);
    CHECK(WaitForSingleObject(h_sync, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(th, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_TIMEOUT);

    CHECK(commit_sync(h_sync) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CHECK(wait_ctx.wait_result == WAIT_OBJECT_0);
    CHECK(CloseHandle(th));
    CHECK(WaitForSingleObject(h_sync, 0) == WAIT_OBJECT_0);
    CHECK(wait_clock(1, &h_sync, 0) == 0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_OBJECT_0);

    // Repeat explicit sync commit is idempotent and never signals conn_ev.
    CHECK(commit_sync(h_sync) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    // Submitting an already-committed sync object ignores it and commits unsynchronized.
    CHECK(ResetEvent(ch_ev));
    CHECK(commit_ch(ch1, (ULONG *)(batch_buf + 1), (BYTE *)(sync_buf + 1), TRUE, h_sync)
          == STATUS_SUCCESS);
    memcpy(&got_batch, batch_buf + 1, sizeof(got_batch));
    memcpy(&got_sync, sync_buf + 1, sizeof(got_sync));
    CHECK(got_batch == 4u && got_sync == FALSE);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    // Next valid commit on ch1 advances to batch 5.
    CHECK(commit_ch(ch1, (ULONG *)(batch_buf + 1), &got_sync, FALSE, NULL) == STATUS_SUCCESS);
    memcpy(&got_batch, batch_buf + 1, sizeof(got_batch));
    CHECK(got_batch == 5u);

    // Unresolvable optional groups commit immediately, including wrong types.
    HANDLE ignored[] = {(HANDLE)(ULONG_PTR)0x77776660ULL, ch_ev, conn};
    for (ULONG i = 0; i < 3; ++i) {
        CHECK(ResetEvent(ch_ev));
        CHECK(commit_ch(ch1, &got_batch, &got_sync, TRUE, ignored[i]) == STATUS_SUCCESS);
        CHECK(got_batch == 6u + i && got_sync == FALSE);
        CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_OBJECT_0);
    }

    // 5. Destroy ch1 -> commits on ch1 fail while ch2 continues normally.
    CHECK(destroy_ch(ch1) == STATUS_SUCCESS);
    CHECK(commit_ch(ch1, (ULONG *)(batch_buf + 1), (BYTE *)(sync_buf + 1), FALSE, NULL)
          == STATUS_INVALID_HANDLE);
    CHECK(commit_ch(ch2, &ch2_batch, &ch2_sync, FALSE, NULL) == STATUS_SUCCESS);
    CHECK(ch2_batch == 2u && ch2_sync == FALSE);
    CHECK(GetLastError() == 0x52002468u);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    // 6. Channel created during an active peer signals conn_ev on every successful
    //    commit (including deferred commits), while commit_sync never signals conn_ev.
    //    Channels bound to id 0 or a retired peer never signal a new peer.
    HANDLE ch_peer = NULL;
    SIZE_T sz_peer = 0x1000;
    void *map_peer = NULL;
    CHECK(create_ch(&ch_peer, &sz_peer, &map_peer) == STATUS_SUCCESS
          && ch_peer != NULL && map_peer != NULL);
    ULONG cid_peer = (ULONG)(ULONG_PTR)ch_peer;
    HANDLE peer_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(peer_ev != NULL);
    CHECK(set_completion_ev(cid_peer, peer_ev, 0) == STATUS_SUCCESS);

    ULONG peer_batch = 0u;
    BYTE peer_sync = TRUE;
    CHECK(commit_ch(ch_peer, &peer_batch, &peer_sync, FALSE, NULL) == STATUS_SUCCESS);
    CHECK(peer_batch == 1u && peer_sync == FALSE);
    CHECK(WaitForSingleObject(peer_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(ResetEvent(peer_ev));

    HANDLE h_sync_peer = NULL;
    CHECK(create_sync(&h_sync_peer) == STATUS_SUCCESS && h_sync_peer != NULL);
    peer_sync = TRUE;
    CHECK(commit_ch(ch_peer, &peer_batch, &peer_sync, TRUE, h_sync_peer) == STATUS_SUCCESS);
    CHECK(peer_batch == 2u && peer_sync == FALSE);
    CHECK(WaitForSingleObject(h_sync_peer, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(peer_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    CHECK(commit_sync(h_sync_peer) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_sync_peer, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(peer_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    CHECK(commit_ch(ch_peer, &peer_batch, &peer_sync, FALSE, NULL) == STATUS_SUCCESS);
    CHECK(peer_batch == 3u && peer_sync == FALSE);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    CHECK(destroy_conn(conn) == STATUS_SUCCESS);
    HANDLE conn2 = NULL;
    CHECK(create_conn(TRUE, conn_ev, &conn2) == STATUS_SUCCESS && conn2 != NULL);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(commit_ch(ch_peer, &peer_batch, &peer_sync, FALSE, NULL) == STATUS_SUCCESS);
    CHECK(peer_batch == 4u && peer_sync == FALSE);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(commit_ch(ch2, &ch2_batch, &ch2_sync, FALSE, NULL) == STATUS_SUCCESS);
    CHECK(ch2_batch == 3u && ch2_sync == FALSE);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    CHECK(destroy_ch(ch_peer) == STATUS_SUCCESS);
    CHECK(destroy_ch(ch2) == STATUS_SUCCESS);
    CHECK(destroy_conn(conn2) == STATUS_SUCCESS);
    CHECK(CloseHandle(h_sync_peer));
    CHECK(CloseHandle(peer_ev));
    CHECK(CloseHandle(h_sync));
    CHECK(CloseHandle(ch_ev));
    CHECK(CloseHandle(conn_ev));

    puts("PASS zero_dcomp52");
    return 0;
}
