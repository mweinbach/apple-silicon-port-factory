// Historical NtDCompositionCreateDwmChannel and NtDCompositionSubmitDWMBatch
// on the local 26100 explicit-frame transport.
#include "check.h"
#include <stddef.h>

#define STATUS_SUCCESS              ((LONG)0x00000000)
#define STATUS_ACCESS_VIOLATION     ((LONG)0xc0000005)
#define STATUS_INVALID_HANDLE       ((LONG)0xc0000008)
#define STATUS_INVALID_PARAMETER    ((LONG)0xc000000d)
#define STATUS_ACCESS_DENIED        ((LONG)0xc0000022)
#define STATUS_OBJECT_TYPE_MISMATCH ((LONG)0xc0000024)

#define PAGE_STRIDE 0x4000u

typedef struct UCE_RDP_HEADER {
    UINT32 kind;
    UINT32 size;
    const struct UCE_RDP_HEADER *next;
    DWORD channel;
    DWORD pid;
    UINT64 value;
    UINT64 padding;
} UCE_RDP_HEADER;

_Static_assert(sizeof(UCE_RDP_HEADER) == 40, "UCE_RDP_HEADER size");
_Static_assert(offsetof(UCE_RDP_HEADER, kind) == 0, "kind offset");
_Static_assert(offsetof(UCE_RDP_HEADER, size) == 4, "size offset");
_Static_assert(offsetof(UCE_RDP_HEADER, next) == 8, "next offset");
_Static_assert(offsetof(UCE_RDP_HEADER, channel) == 16, "channel offset");
_Static_assert(offsetof(UCE_RDP_HEADER, pid) == 20, "pid offset");
_Static_assert(offsetof(UCE_RDP_HEADER, value) == 24, "value offset");
_Static_assert(offsetof(UCE_RDP_HEADER, padding) == 32, "padding offset");

typedef LONG (WINAPI *ConnectFn)(BOOL, HANDLE, HANDLE *);
typedef LONG (WINAPI *BeginFn)(HANDLE, const void *, UINT64 *);
typedef LONG (WINAPI *DrainFn)(HANDLE, const UINT64 *, const UCE_RDP_HEADER **);
typedef LONG (WINAPI *ConfirmFn)(HANDLE, const void *);
typedef LONG (WINAPI *CreateDwmFn)(UINT32 *);
typedef LONG (WINAPI *SubmitDwmFn)(UINT32, UINT64, HANDLE);
typedef LONG (WINAPI *CreateResourceFn)(UINT32, HANDLE *);
typedef LONG (WINAPI *ReferenceFn)(UINT32, HANDLE, UINT32, UINT32 *, UINT32 *);
typedef LONG (WINAPI *CreateChannelFn)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *DestroyChannelFn)(HANDLE);
typedef LONG (WINAPI *CommitChannelFn)(HANDLE, ULONG *, BYTE *, BYTE, HANDLE);
typedef LONG (WINAPI *GetBatchIdFn)(ULONG, ULONG, ULONG *);
typedef LONG (WINAPI *CreateSyncFn)(HANDLE *);
typedef LONG (WINAPI *CommitSyncFn)(HANDLE);
typedef LONG (WINAPI *SetCommitCompletionEventFn)(ULONG, HANDLE, LONG);

#define GET(t, name) ((t)(void *)GetProcAddress(u, "NtDComposition" #name))

static UINT64 read_u64(const void *p) {
    UINT64 v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static int is_ro_mapping(const void *ptr, SIZE_T min_bytes) {
    MEMORY_BASIC_INFORMATION mbi;
    memset(&mbi, 0, sizeof(mbi));
    if (!ptr || VirtualQuery(ptr, &mbi, sizeof(mbi)) != sizeof(mbi)) {
        return 0;
    }
    if (mbi.State != MEM_COMMIT || mbi.Protect != PAGE_READONLY) {
        return 0;
    }
    const BYTE *base = (const BYTE *)mbi.BaseAddress;
    const BYTE *cur = (const BYTE *)ptr;
    if (cur < base) {
        return 0;
    }
    SIZE_T offset = (SIZE_T)(cur - base);
    return offset <= mbi.RegionSize && (mbi.RegionSize - offset) >= min_bytes;
}

static LONG confirm_frame(ConfirmFn confirm, HANDLE conn, UINT64 frame_id, const UINT64 clock[17]) {
    UINT64 period = clock[2];
    UINT64 start = clock[1] > period ? clock[1] - period : 0u;
    UINT64 record[6] = {frame_id, start, clock[1], period, 0u, 0u};
    _Static_assert(sizeof(record) == 48, "48-byte confirmation record");
    return confirm(conn, record);
}

int main(void) {
    HMODULE u = LoadLibraryW(L"win32u.dll");
    CHECK(u != NULL);

    ConnectFn connect_peer = GET(ConnectFn, CreateConnection);
    BeginFn begin = GET(BeginFn, BeginFrame);
    DrainFn drain = GET(DrainFn, GetConnectionBatch);
    ConfirmFn confirm = GET(ConfirmFn, ConfirmFrame);
    CreateDwmFn create_dwm = GET(CreateDwmFn, CreateDwmChannel);
    SubmitDwmFn submit_dwm = GET(SubmitDwmFn, SubmitDWMBatch);
    CreateResourceFn create_resource = GET(CreateResourceFn, CreateSharedResourceHandle);
    ReferenceFn reference = GET(ReferenceFn, ReferenceSharedResourceOnDwmChannel);
    CHECK(create_resource && reference);
    CreateChannelFn create_app = GET(CreateChannelFn, CreateChannel);
    DestroyChannelFn destroy_ch = GET(DestroyChannelFn, DestroyChannel);
    CommitChannelFn commit_app = GET(CommitChannelFn, CommitChannel);
    GetBatchIdFn get_batch_id = GET(GetBatchIdFn, GetBatchId);
    CreateSyncFn create_sync = GET(CreateSyncFn, CreateSynchronizationObject);
    CommitSyncFn commit_sync = GET(CommitSyncFn, CommitSynchronizationObject);
    SetCommitCompletionEventFn set_completion_ev =
        GET(SetCommitCompletionEventFn, SetChannelCommitCompletionEvent);
    CHECK(connect_peer && begin && drain && confirm);
    CHECK(create_dwm && submit_dwm && create_app && destroy_ch);
    CHECK(commit_app && get_batch_id && create_sync && commit_sync && set_completion_ev);

    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, 2u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *ro_page = pages;
    BYTE *noaccess_page = pages + PAGE_STRIDE;
    const UINT32 sentinel = 0x55aa1234u;
    memcpy(ro_page, &sentinel, sizeof(sentinel));
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(noaccess_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // Pre-connection validation and protection checks.
    UINT32 ch = 0xdeadbeefu;
    SetLastError(0x65901234u);
    CHECK(create_dwm(NULL) == STATUS_INVALID_PARAMETER);
    CHECK(create_dwm((UINT32 *)(uintptr_t)1) == STATUS_ACCESS_VIOLATION);
    CHECK(create_dwm((UINT32 *)ro_page) == STATUS_ACCESS_VIOLATION);
    CHECK(memcmp(ro_page, &sentinel, sizeof(sentinel)) == 0);
    CHECK(create_dwm((UINT32 *)noaccess_page) == STATUS_ACCESS_VIOLATION);
    CHECK(create_dwm(&ch) == STATUS_ACCESS_DENIED && ch == 0xdeadbeefu);
    CHECK(submit_dwm(0u, 1u, NULL) == STATUS_ACCESS_DENIED);
    CHECK(submit_dwm(1u, 1u, NULL) == STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x65901234u);

    // 3-arg CreateConnection with notification event, then create first DWM channel.
    HANDLE conn_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(conn_ev != NULL);
    HANDLE conn = NULL;
    CHECK(connect_peer(TRUE, conn_ev, &conn) == STATUS_SUCCESS && conn != NULL);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    SetLastError(0x65905678u);
    CHECK(create_dwm(NULL) == STATUS_INVALID_PARAMETER);
    CHECK(create_dwm((UINT32 *)(uintptr_t)1) == STATUS_ACCESS_VIOLATION);
    CHECK(create_dwm((UINT32 *)ro_page) == STATUS_ACCESS_VIOLATION);
    CHECK(memcmp(ro_page, &sentinel, sizeof(sentinel)) == 0);
    CHECK(create_dwm((UINT32 *)noaccess_page) == STATUS_ACCESS_VIOLATION);

    BYTE ch_buf[6];
    memset(ch_buf, 0xaa, sizeof(ch_buf));
    CHECK(create_dwm((UINT32 *)(ch_buf + 1)) == STATUS_SUCCESS);
    CHECK(ch_buf[0] == 0xaa && ch_buf[5] == 0xaa);
    memcpy(&ch, ch_buf + 1, sizeof(ch));
    CHECK(ch != 0u);
    CHECK(GetLastError() == 0x65905678u);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    // Invalid handles, application-channel mismatch, and bad/stale sync handles.
    HANDLE app_ch = NULL;
    SIZE_T app_sz = 0x1000u;
    void *app_map = NULL;
    CHECK(create_app(&app_ch, &app_sz, &app_map) == STATUS_SUCCESS && app_ch != NULL);
    UINT32 app_id = (UINT32)(uintptr_t)app_ch;
    CHECK(app_id != 0u && app_id != ch);

    ULONG app_batch = 0x77777777u;
    BYTE in_sync = 0x55u;
    CHECK(submit_dwm(app_id, 0x10u, NULL) == STATUS_INVALID_PARAMETER);
    CHECK(get_batch_id(ch, 2u, &app_batch) == STATUS_INVALID_PARAMETER && app_batch == 0x77777777u);
    CHECK(commit_app((HANDLE)(uintptr_t)ch, &app_batch, &in_sync, 0, NULL)
          == STATUS_INVALID_PARAMETER);
    CHECK(app_batch == 0x77777777u && in_sync == 0x55u);
    CHECK(destroy_ch(app_ch) == STATUS_SUCCESS);
    CHECK(submit_dwm(app_id, 0x10u, NULL) == STATUS_ACCESS_DENIED);

    HANDLE closed_sync = NULL;
    CHECK(create_sync(&closed_sync) == STATUS_SUCCESS && closed_sync != NULL);
    CHECK(CloseHandle(closed_sync));

    SetLastError(0x65909abcu);
    CHECK(submit_dwm(0u, 0x11u, NULL) == STATUS_ACCESS_DENIED);
    CHECK(submit_dwm(ch ^ 0x7fff0000u, 0x11u, NULL) == STATUS_ACCESS_DENIED);
    CHECK(submit_dwm(ch, 0x11u, (HANDLE)(uintptr_t)0x77776660ULL) == STATUS_INVALID_HANDLE);
    CHECK(submit_dwm(ch, 0x11u, closed_sync) == STATUS_INVALID_HANDLE);
    CHECK(submit_dwm(ch, 0x11u, conn_ev) == STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(submit_dwm(ch, 0x11u, conn) == STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(destroy_ch((HANDLE)(((ULONG_PTR)1u << 32) | (ULONG_PTR)ch)) == STATUS_INVALID_HANDLE);
    CHECK(GetLastError() == 0x65909abcu);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    // The local resource creator accepts 26100 MIL types. The historical
    // consumer takes 19041 types and returns IDs in the system channel.
    HANDLE visual = NULL, region = NULL, write_only = NULL;
    UINT32 sys = 0, rid = 0, same = 0;
    CHECK(!create_resource(0xb5, &visual) && !create_resource(0x80, &region));
    CHECK(reference(ch, visual, 0x8e, &sys, &rid) == STATUS_ACCESS_DENIED);
    CHECK(reference(ch, conn_ev, 0xc3, &sys, &rid) == STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(!sys && !rid);
    CHECK(DuplicateHandle(GetCurrentProcess(), visual, GetCurrentProcess(),
                          &write_only, 2, FALSE, 0));
    CHECK(reference(ch, write_only, 0xc3, &sys, &rid) == STATUS_ACCESS_DENIED);
    CHECK(CloseHandle(write_only));
    CHECK(reference(ch, visual, 0xc3, &sys, (UINT32 *)ro_page) == STATUS_ACCESS_VIOLATION);
    CHECK(!sys && reference(ch, visual, 0xc3, &sys, &sys) == STATUS_ACCESS_VIOLATION);
    CHECK(!sys && !reference(ch, visual, 0xc3, &sys, &rid) && sys == 1 && rid);
    CHECK(!reference(ch, visual, 0x85, &sys, &same) && same == rid);
    CHECK(!reference(ch, region, 0x41, &sys, &same) && same && same != rid);
    CHECK(CloseHandle(visual) && CloseHandle(region));
    CHECK(reference(ch, visual, 0xc3, &sys, &rid) == STATUS_INVALID_HANDLE);

    // Local 26100 explicit-frame clock setup (matching zero_transport651.c).
    LARGE_INTEGER now, freq;
    CHECK(QueryPerformanceCounter(&now) && QueryPerformanceFrequency(&freq));
    UINT64 period = (UINT64)freq.QuadPart / 60u;
    if (!period) {
        period = 1u;
    }
    UINT64 clock[17];
    memset(clock, 0, sizeof(clock));
    clock[1] = (UINT64)now.QuadPart;
    clock[2] = period;
    clock[3] = (UINT64)now.QuadPart + period / 2u;
    const ULONG caps[5] = {0x9100u, 0x9100u, 1u, 0u, 0u};
    memcpy(clock + 14, caps, sizeof(caps));

    // First submit signals connection event; zero drain never returns DWM.
    const UINT64 batch1 = 0x1122334455667788ULL;
    CHECK(submit_dwm(ch, batch1, NULL) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    UINT64 zero = 0u;
    const UCE_RDP_HEADER *head = (const UCE_RDP_HEADER *)(uintptr_t)0xdeadbeefULL;
    CHECK(drain(conn, &zero, &head) == STATUS_SUCCESS && head == NULL);

    // Nonzero BeginFrame + drain returns RO type 5 followed by RO type 8.
    UINT64 frame1 = 0u;
    CHECK(begin(conn, clock, &frame1) == STATUS_SUCCESS && frame1 != 0u);
    CHECK(drain(conn, &frame1, &head) == STATUS_SUCCESS && head != NULL);

    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));
    CHECK(create_dwm((UINT32 *)(uintptr_t)head) == STATUS_ACCESS_VIOLATION);
    CHECK(head->kind == 5u && head->size == 40u);
    CHECK(head->channel == ch);
    CHECK(head->pid == GetCurrentProcessId());
    const UINT64 proc_seq = head->value;
    CHECK(proc_seq != 0u);
    CHECK(head->padding == 0u);
    CHECK(head->next != NULL);

    const UCE_RDP_HEADER *first_batch = head->next;
    CHECK(is_ro_mapping(first_batch, sizeof(UCE_RDP_HEADER) + sizeof(UINT64)));
    CHECK(create_dwm((UINT32 *)(uintptr_t)first_batch) == STATUS_ACCESS_VIOLATION);
    CHECK(first_batch->kind == 8u && first_batch->size == 40u && first_batch->next == NULL);
    CHECK(first_batch->channel == ch && first_batch->pid == 0u);
    CHECK(first_batch->value == batch1 && first_batch->padding == 0u);
    CHECK(read_u64((const BYTE *)first_batch + sizeof(UCE_RDP_HEADER)) == batch1);

    CHECK(confirm_frame(confirm, conn, frame1, clock) == STATUS_SUCCESS);
    CHECK(is_ro_mapping(first_batch, 48));
    CHECK(!VirtualProtect((void *)first_batch, 4096, PAGE_READWRITE, &old_prot));
    CHECK(!VirtualFree((void *)first_batch, 0, MEM_RELEASE));

    // Second submit returns type 8 only (no second type 5).
    const UINT64 batch2 = 0x2233445566778899ULL;
    CHECK(submit_dwm(ch, batch2, NULL) == STATUS_SUCCESS);
    CHECK(!is_ro_mapping(first_batch, 48));
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    head = (const UCE_RDP_HEADER *)(uintptr_t)0xdeadbeefULL;
    CHECK(drain(conn, &zero, &head) == STATUS_SUCCESS && head == NULL);

    UINT64 frame2 = 0u;
    CHECK(begin(conn, clock, &frame2) == STATUS_SUCCESS && frame2 > frame1);
    CHECK(drain(conn, &frame2, &head) == STATUS_SUCCESS && head != NULL);
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER) + sizeof(UINT64)));
    CHECK(create_dwm((UINT32 *)(uintptr_t)head) == STATUS_ACCESS_VIOLATION);
    CHECK(head->kind == 8u && head->size == 40u && head->next == NULL);
    CHECK(head->channel == ch && head->pid == 0u);
    CHECK(head->value == batch2 && head->padding == 0u);
    CHECK(read_u64((const BYTE *)head + sizeof(UCE_RDP_HEADER)) == batch2);
    CHECK(confirm_frame(confirm, conn, frame2, clock) == STATUS_SUCCESS);

    // Sync deferral via CreateSynchronizationObject / CommitSynchronizationObject.
    HANDLE sync = NULL;
    CHECK(create_sync(&sync) == STATUS_SUCCESS && sync != NULL);
    CHECK(WaitForSingleObject(sync, 0) == WAIT_TIMEOUT);

    const UINT64 batch3 = 0x33445566778899aaULL;
    const UINT64 batch4 = 0x445566778899aabbULL;
    CHECK(submit_dwm(ch, batch3, sync) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(sync, 0) == WAIT_TIMEOUT);
    CHECK(submit_dwm(ch, batch4, NULL) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);

    // Application commit on a channel created during this peer signals conn_ev on
    // submission even when deferred, without prematurely committing sync or releasing
    // the deferred DWM sync group.
    HANDLE sync_app_ch = NULL;
    SIZE_T sync_app_sz = 0x1000u;
    void *sync_app_map = NULL;
    CHECK(create_app(&sync_app_ch, &sync_app_sz, &sync_app_map) == STATUS_SUCCESS
          && sync_app_ch != NULL);
    ULONG sync_app_id = (ULONG)(uintptr_t)sync_app_ch;
    HANDLE sync_app_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(sync_app_ev != NULL);
    CHECK(set_completion_ev(sync_app_id, sync_app_ev, 0) == STATUS_SUCCESS);
    ULONG sync_app_batch = 0u;
    BYTE sync_app_in = 1u;
    CHECK(commit_app(sync_app_ch, &sync_app_batch, &sync_app_in, 1, sync) == STATUS_SUCCESS);
    CHECK(sync_app_batch == 1u && sync_app_in == 0u);
    CHECK(WaitForSingleObject(sync, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(sync_app_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    // Deferred batch blocks its own channel until sync is committed.
    UINT64 frame3 = 0u;
    CHECK(begin(conn, clock, &frame3) == STATUS_SUCCESS && frame3 > frame2);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    head = (const UCE_RDP_HEADER *)(uintptr_t)0xdeadbeefULL;
    CHECK(drain(conn, &frame3, &head) == STATUS_SUCCESS && head == NULL);
    CHECK(confirm_frame(confirm, conn, frame3, clock) == STATUS_SUCCESS);

    // A separate DWM channel is not blocked by ch's deferred sync.
    UINT32 ch2 = 0u;
    CHECK(create_dwm(&ch2) == STATUS_SUCCESS && ch2 != 0u && ch2 != ch);
    const UINT64 batch_ch2 = 0x5566778899aabbccULL;
    CHECK(submit_dwm(ch2, batch_ch2, NULL) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);

    UINT64 frame3b = 0u;
    CHECK(begin(conn, clock, &frame3b) == STATUS_SUCCESS && frame3b > frame3);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(drain(conn, &frame3b, &head) == STATUS_SUCCESS && head != NULL);
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));
    CHECK(head->kind == 5u && head->size == 40u && head->channel == ch2);
    CHECK(head->pid == GetCurrentProcessId() && head->value == proc_seq && head->padding == 0u);
    CHECK(head->next != NULL);
    const UCE_RDP_HEADER *ch2_batch = head->next;
    CHECK(is_ro_mapping(ch2_batch, sizeof(UCE_RDP_HEADER) + sizeof(UINT64)));
    CHECK(ch2_batch->kind == 8u && ch2_batch->size == 40u && ch2_batch->next == NULL);
    CHECK(ch2_batch->channel == ch2 && ch2_batch->pid == 0u);
    CHECK(ch2_batch->value == batch_ch2 && ch2_batch->padding == 0u);
    CHECK(read_u64((const BYTE *)ch2_batch + sizeof(UCE_RDP_HEADER)) == batch_ch2);
    CHECK(confirm_frame(confirm, conn, frame3b, clock) == STATUS_SUCCESS);

    // Committing sync wakes local sync and releases app completion without signaling
    // conn_ev, and unblocks both deferred batches on ch in order.
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(commit_sync(sync) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(sync, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(sync_app_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(commit_sync(sync) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(destroy_ch(sync_app_ch) == STATUS_SUCCESS);
    CHECK(CloseHandle(sync_app_ev));

    UINT64 frame4 = 0u;
    CHECK(begin(conn, clock, &frame4) == STATUS_SUCCESS && frame4 > frame3b);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(drain(conn, &frame4, &head) == STATUS_SUCCESS && head != NULL);
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER) + sizeof(UINT64)));
    CHECK(head->kind == 8u && head->size == 40u && head->channel == ch && head->pid == 0u);
    CHECK(head->value == batch3 && head->padding == 0u);
    CHECK(read_u64((const BYTE *)head + sizeof(UCE_RDP_HEADER)) == batch3);
    CHECK(head->next != NULL);

    const UCE_RDP_HEADER *fourth_batch = head->next;
    CHECK(is_ro_mapping(fourth_batch, sizeof(UCE_RDP_HEADER) + sizeof(UINT64)));
    CHECK(fourth_batch->kind == 8u && fourth_batch->size == 40u && fourth_batch->next == NULL);
    CHECK(fourth_batch->channel == ch && fourth_batch->pid == 0u);
    CHECK(fourth_batch->value == batch4 && fourth_batch->padding == 0u);
    CHECK(read_u64((const BYTE *)fourth_batch + sizeof(UCE_RDP_HEADER)) == batch4);
    CHECK(confirm_frame(confirm, conn, frame4, clock) == STATUS_SUCCESS);

    // Already-committed sync does not defer; zero is a valid opaque batch ID.
    CHECK(submit_dwm(ch, 0ULL, sync) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    UINT64 frame5 = 0u;
    CHECK(begin(conn, clock, &frame5) == STATUS_SUCCESS && frame5 > frame4);
    CHECK(drain(conn, &frame5, &head) == STATUS_SUCCESS && head != NULL);
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER) + sizeof(UINT64)));
    CHECK(head->kind == 8u && head->size == 40u && head->next == NULL);
    CHECK(head->channel == ch && head->pid == 0u && head->value == 0ULL && head->padding == 0u);
    CHECK(read_u64((const BYTE *)head + sizeof(UCE_RDP_HEADER)) == 0ULL);
    CHECK(confirm_frame(confirm, conn, frame5, clock) == STATUS_SUCCESS);
    CHECK(CloseHandle(sync));

    // Destroying an unsubmitted DWM channel does not queue type 6.
    UINT32 ch_unused = 0u;
    CHECK(create_dwm(&ch_unused) == STATUS_SUCCESS && ch_unused != 0u);
    CHECK(ch_unused != ch && ch_unused != ch2);
    CHECK(destroy_ch((HANDLE)(uintptr_t)ch_unused) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(submit_dwm(ch_unused, 1u, NULL) == STATUS_ACCESS_DENIED);
    CHECK(destroy_ch((HANDLE)(uintptr_t)ch_unused) == STATUS_INVALID_HANDLE);

    // DestroyChannel after confirm queues type 6 with channel id; stale ch fails.
    CHECK(destroy_ch((HANDLE)(uintptr_t)ch) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(submit_dwm(ch, 0x99ULL, NULL) == STATUS_ACCESS_DENIED);
    CHECK(destroy_ch((HANDLE)(uintptr_t)ch) == STATUS_INVALID_HANDLE);

    head = (const UCE_RDP_HEADER *)(uintptr_t)0xdeadbeefULL;
    CHECK(drain(conn, &zero, &head) == STATUS_SUCCESS && head == NULL);

    UINT64 frame6 = 0u;
    CHECK(begin(conn, clock, &frame6) == STATUS_SUCCESS && frame6 > frame5);
    CHECK(drain(conn, &frame6, &head) == STATUS_SUCCESS && head != NULL);
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));
    CHECK(create_dwm((UINT32 *)(uintptr_t)head) == STATUS_ACCESS_VIOLATION);
    CHECK(head->kind == 6u && head->size == 40u && head->next == NULL);
    CHECK(head->channel == ch && head->pid == 0u && head->value == 0ULL && head->padding == 0u);
    CHECK(confirm_frame(confirm, conn, frame6, clock) == STATUS_SUCCESS);

    // Queue is now empty.
    UINT64 frame7 = 0u;
    CHECK(begin(conn, clock, &frame7) == STATUS_SUCCESS && frame7 > frame6);
    head = (const UCE_RDP_HEADER *)(uintptr_t)0xdeadbeefULL;
    CHECK(drain(conn, &frame7, &head) == STATUS_SUCCESS && head == NULL);
    CHECK(confirm_frame(confirm, conn, frame7, clock) == STATUS_SUCCESS);

    // Closing the connection invalidates both the connection and remaining DWM channels.
    CHECK(CloseHandle(conn));
    CHECK(drain(conn, &zero, &head) == STATUS_ACCESS_DENIED);
    UINT64 frame8 = 1u;
    CHECK(begin(conn, clock, &frame8) == STATUS_ACCESS_DENIED && frame8 == 0u);
    UINT32 ch_after = 0x12345678u;
    CHECK(create_dwm(&ch_after) == STATUS_ACCESS_DENIED && ch_after == 0x12345678u);
    CHECK(submit_dwm(ch2, 0xaaULL, NULL) == STATUS_ACCESS_DENIED);
    CHECK(destroy_ch((HANDLE)(uintptr_t)ch2) == STATUS_INVALID_HANDLE);

    CHECK(CloseHandle(conn_ev));
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    puts("PASS zero_dwm659");
    return 0;
}
