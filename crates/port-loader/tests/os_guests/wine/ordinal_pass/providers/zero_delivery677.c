// Win11 26100 explicit interaction-only application-channel delivery over
// NtDCompositionCreateConnection(FALSE, ...), NtDCompositionBeginFrame,
// NtDCompositionGetConnectionBatch, and NtDCompositionConfirmFrame.
// Verified against win32kbase.sys 26100.863 (5b580, 5b2f0, 62c20, 63691,
// 63c20, 61c80, 8f770, 15fdd0, 16aa40, 5c520, 5c684, 5c7f0, c00e0, fa190)
// and dwmcore.dll 26100.1000 (ca160, c98c0, 52860, 1822a0, 1ad998, 1fbb30,
// 277f64, 21f6e0, 219530, 181d18).
#include "check.h"
#include <stddef.h>

#define STATUS_SUCCESS              ((LONG)0x00000000L)
#define STATUS_ACCESS_VIOLATION     ((LONG)0xC0000005L)
#define STATUS_INVALID_HANDLE       ((LONG)0xC0000008L)
#define STATUS_INVALID_PARAMETER    ((LONG)0xC000000DL)
#define STATUS_ACCESS_DENIED        ((LONG)0xC0000022L)
#define STATUS_NOT_SUPPORTED        ((LONG)0xC00000BBL)

#define PAGE_STRIDE                 0x4000u

#define CMD_CREATE_RESOURCE         2u
#define CMD_RELEASE_RESOURCE        4u
#define CMD_CAPTURE_POINTER         7u
#define MIL_TYPE_INTERACTION        0x57u
#define MIL_TYPE_VISUAL             0xB5u

#define MILCMD_CHANNEL_CREATE_RES   0x25u
#define MILCMD_CHANNEL_RELEASE_RES  0x26u
#define MILCMD_CHANNEL_SET_DESC     0x2Au
#define MILCMD_INTERACTION_CAP_MAN  0xA8u
#define MILCMD_INTERACTION_CAP_PTR  0xA9u
#define MILCMD_INTERACTION_SET_PID  0xAEu

typedef struct CMD_CREATE_RES {
    uint32_t cmd;
    uint32_t handle;
    uint32_t res_type;
    uint32_t shared;
} CMD_CREATE_RES;

typedef struct CMD_RELEASE_RES {
    uint32_t cmd;
    uint32_t handle;
} CMD_RELEASE_RES;

typedef struct CMD_CAPTURE_POINTER_REC {
    uint32_t cmd;
    uint32_t resource_id;
    uint32_t capture_type;
    uint32_t pointer_id;
    uint64_t timestamp;
} CMD_CAPTURE_POINTER_REC;

typedef struct UCE_RDP_HEADER {
    UINT32 kind;
    UINT32 size;
    const struct UCE_RDP_HEADER *next;
    UINT32 channel;
    UINT32 aux;
    UINT64 value;
    UINT64 extra;
} UCE_RDP_HEADER;

_Static_assert(sizeof(CMD_CREATE_RES) == 16, "cmd 2 size");
_Static_assert(sizeof(CMD_RELEASE_RES) == 8, "cmd 4 size");
_Static_assert(sizeof(CMD_CAPTURE_POINTER_REC) == 24, "cmd 7 size");
_Static_assert(sizeof(UCE_RDP_HEADER) == 40, "UCE_RDP_HEADER size");
_Static_assert(offsetof(UCE_RDP_HEADER, kind) == 0, "kind offset");
_Static_assert(offsetof(UCE_RDP_HEADER, size) == 4, "size offset");
_Static_assert(offsetof(UCE_RDP_HEADER, next) == 8, "next offset");
_Static_assert(offsetof(UCE_RDP_HEADER, channel) == 16, "channel offset");
_Static_assert(offsetof(UCE_RDP_HEADER, aux) == 20, "aux offset");
_Static_assert(offsetof(UCE_RDP_HEADER, value) == 24, "value offset");
_Static_assert(offsetof(UCE_RDP_HEADER, extra) == 32, "extra offset");

typedef LONG (WINAPI *PFN_CreateConnection)(BOOL, HANDLE, HANDLE *);
typedef LONG (WINAPI *PFN_DestroyConnection)(HANDLE);
typedef LONG (WINAPI *PFN_BeginFrame)(HANDLE, const void *, UINT64 *);
typedef LONG (WINAPI *PFN_GetConnectionBatch)(HANDLE, const UINT64 *, const UCE_RDP_HEADER **);
typedef LONG (WINAPI *PFN_ConfirmFrame)(HANDLE, const void *);
typedef LONG (WINAPI *PFN_CreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_DestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_ProcessBatch)(ULONG, ULONG, ULONG *, BYTE *);
typedef LONG (WINAPI *PFN_CommitChannel)(HANDLE, ULONG *, BYTE *, BYTE, HANDLE);
typedef LONG (WINAPI *PFN_GetBatchId)(ULONG, ULONG, ULONG *);
typedef LONG (WINAPI *PFN_GetBatchFrame)(ULONG, ULONG, UINT64 *);
typedef LONG (WINAPI *PFN_UpdatePointerCapture)(UINT32, UINT32);
typedef LONG (WINAPI *PFN_CreateSync)(HANDLE *);
typedef LONG (WINAPI *PFN_CommitSync)(HANDLE);
typedef LONG (WINAPI *PFN_SetCommitCompletionEvent)(ULONG, HANDLE, LONG);
typedef LONG (WINAPI *PFN_CreateDwmChannel)(UINT32 *);

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

static uint32_t rd_u32(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint64_t rd_u64(const uint8_t *p) {
    uint64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static int ascii_eq_nocase(const char *a, const char *b, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        unsigned char ca = (unsigned char)a[i];
        unsigned char cb = (unsigned char)b[i];
        if (ca >= 'A' && ca <= 'Z') {
            ca = (unsigned char)(ca - 'A' + 'a');
        }
        if (cb >= 'A' && cb <= 'Z') {
            cb = (unsigned char)(cb - 'A' + 'a');
        }
        if (ca != cb) {
            return 0;
        }
    }
    return 1;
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
    const uint8_t *base = (const uint8_t *)mbi.BaseAddress;
    const uint8_t *cur = (const uint8_t *)ptr;
    if (cur < base) {
        return 0;
    }
    SIZE_T offset = (SIZE_T)(cur - base);
    return offset <= mbi.RegionSize && (mbi.RegionSize - offset) >= min_bytes;
}

static ULONG append_create(void *map, ULONG off, uint32_t id, uint32_t res_type) {
    CMD_CREATE_RES rec = { CMD_CREATE_RESOURCE, id, res_type, 0u };
    memcpy((uint8_t *)map + off, &rec, sizeof(rec));
    return off + (ULONG)sizeof(rec);
}

static ULONG append_release(void *map, ULONG off, uint32_t id) {
    CMD_RELEASE_RES rec = { CMD_RELEASE_RESOURCE, id };
    memcpy((uint8_t *)map + off, &rec, sizeof(rec));
    return off + (ULONG)sizeof(rec);
}

static ULONG append_capture(
    void *map,
    ULONG off,
    uint32_t id,
    uint32_t capture_type,
    uint32_t pointer_id,
    uint64_t timestamp
) {
    CMD_CAPTURE_POINTER_REC rec = {
        CMD_CAPTURE_POINTER, id, capture_type, pointer_id, timestamp
    };
    memcpy((uint8_t *)map + off, &rec, sizeof(rec));
    return off + (ULONG)sizeof(rec);
}

static LONG confirm_frame(
    PFN_ConfirmFrame confirm,
    HANDLE conn,
    UINT64 frame_id,
    const UINT64 clock[17]
) {
    UINT64 period = clock[2];
    UINT64 start = clock[1] > period ? clock[1] - period : 0u;
    UINT64 record[6] = { frame_id, start, clock[1], period, 0u, 0u };
    _Static_assert(sizeof(record) == 48, "48-byte confirmation record");
    return confirm(conn, record);
}

typedef struct PKT_CURSOR {
    const uint8_t *base;
    uint32_t total;
    uint32_t off;
} PKT_CURSOR;

// Mirrors dwmcore!CComposition::ProcessDataOnChannel (0x1800c9970..0x1800c99a9).
static int next_pkt(
    PKT_CURSOR *c,
    const uint8_t **out_pkt,
    uint32_t *out_size,
    uint32_t *out_cmd
) {
    if (c->off >= c->total) {
        return 0;
    }
    uint32_t rem = c->total - c->off;
    if (rem < 8u) {
        return 0;
    }
    const uint8_t *pkt = c->base + c->off;
    uint32_t sz = rd_u32(pkt);
    if (sz < 8u || (sz & 3u) != 0u || sz > rem) {
        return 0;
    }
    *out_pkt = pkt;
    *out_size = sz;
    *out_cmd = rd_u32(pkt + 4u);
    c->off += sz;
    return 1;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(w32u != NULL);

    BIND(w32u, NtDCompositionCreateConnection, PFN_CreateConnection);
    BIND(w32u, NtDCompositionDestroyConnection, PFN_DestroyConnection);
    BIND(w32u, NtDCompositionBeginFrame, PFN_BeginFrame);
    BIND(w32u, NtDCompositionGetConnectionBatch, PFN_GetConnectionBatch);
    BIND(w32u, NtDCompositionConfirmFrame, PFN_ConfirmFrame);
    BIND(w32u, NtDCompositionCreateChannel, PFN_CreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_DestroyChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_ProcessBatch);
    BIND(w32u, NtDCompositionCommitChannel, PFN_CommitChannel);
    BIND(w32u, NtDCompositionGetBatchId, PFN_GetBatchId);
    BIND(w32u, NtDCompositionGetFrameIdFromBatchId, PFN_GetBatchFrame);
    BIND(w32u, NtDCompositionUpdatePointerCapture, PFN_UpdatePointerCapture);
    BIND(w32u, NtDCompositionCreateSynchronizationObject, PFN_CreateSync);
    BIND(w32u, NtDCompositionCommitSynchronizationObject, PFN_CommitSync);
    BIND(w32u, NtDCompositionSetChannelCommitCompletionEvent, PFN_SetCommitCompletionEvent);
    BIND(w32u, NtDCompositionCreateDwmChannel, PFN_CreateDwmChannel);

    const UINT32 my_pid = (UINT32)GetCurrentProcessId();
    CHECK(my_pid != 0u);
    const UINT32 other_pid = (my_pid == 4u) ? 8u : (my_pid ^ 0x400u);
    CHECK(other_pid != 0u && other_pid != my_pid);

    char exe_path[MAX_PATH];
    DWORD exe_len = GetModuleFileNameA(NULL, exe_path, (DWORD)sizeof(exe_path));
    CHECK(exe_len > 0u && exe_len < (DWORD)sizeof(exe_path));
    const char *exe_base = exe_path;
    for (DWORD i = 0; i < exe_len; ++i) {
        if (exe_path[i] == '\\' || exe_path[i] == '/') {
            exe_base = exe_path + i + 1;
        }
    }
    const size_t base_len = strlen(exe_base);
    CHECK(base_len > 0u);

    // Read-only and no-access guard pages plus odd-aligned output buffers.
    uint8_t *pages = (uint8_t *)VirtualAlloc(
        NULL, 2u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    uint8_t *ro_page = pages;
    uint8_t *noaccess_page = pages + PAGE_STRIDE;
    const uint32_t ro_sentinel = 0x6770CAFEu;
    wr_u32(ro_page, ro_sentinel);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(noaccess_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t bid_buf[6];
    uint8_t sync_buf[3];
    memset(bid_buf, 0xA5, sizeof(bid_buf));
    memset(sync_buf, 0x5A, sizeof(sync_buf));
    ULONG *odd_bid = (ULONG *)(bid_buf + 1);
    BYTE *odd_sync = (BYTE *)(sync_buf + 1);

    // Explicit-frame local clock matching zero_dwm659.c.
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
    const ULONG caps[5] = { 0x9100u, 0x9100u, 1u, 0u, 0u };
    memcpy(clock + 14, caps, sizeof(caps));

    // 1. Connect with first arg FALSE (conn+0xfd == 0 -> no extra telemetry packets
    //    in BuildBatch) and a modify-only event handle (CEvent::Initialize 5b316).
    HANDLE conn_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(conn_ev != NULL);
    HANDLE conn_ev_sync = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), conn_ev, GetCurrentProcess(),
                          &conn_ev_sync, SYNCHRONIZE, FALSE, 0));
    HANDLE conn_ev_mod = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), conn_ev, GetCurrentProcess(),
                          &conn_ev_mod, EVENT_MODIFY_STATE, FALSE, 0));

    HANDLE conn = NULL;
    SetLastError(0x67701111u);
    CHECK(pNtDCompositionCreateConnection(FALSE, conn_ev_sync, &conn) == STATUS_ACCESS_DENIED);
    CHECK(conn == NULL);
    CHECK(pNtDCompositionCreateConnection(FALSE, conn_ev_mod, (HANDLE *)ro_page)
          == STATUS_ACCESS_VIOLATION);
    CHECK(rd_u32(ro_page) == ro_sentinel);
    CHECK(pNtDCompositionCreateConnection(FALSE, conn_ev_mod, &conn) == STATUS_SUCCESS);
    CHECK(conn != NULL);
    CHECK(GetLastError() == 0x67701111u);
    CHECK(CloseHandle(conn_ev_mod));
    CHECK(CloseHandle(conn_ev_sync));
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    UINT64 zero = 0;
    const UCE_RDP_HEADER *system = NULL;
    CHECK(pNtDCompositionGetConnectionBatch(conn, &zero, &system) == 0);
    CHECK(is_ro_mapping(system, sizeof(*system)));
    CHECK(system->kind == 5 && system->channel == 1 && system->aux == my_pid);
    CHECK(system->value && !system->extra && is_ro_mapping(system->next, 60));
    const UCE_RDP_HEADER *description = system->next;
    CHECK(description->kind == 7 && description->channel == 1 && !description->next);
    CHECK(description->aux == 20 && description->value == (uintptr_t)(description + 1));
    const BYTE *bytes = (const BYTE *)(description + 1);
    CHECK(rd_u32(bytes) == 20 && rd_u32(bytes + 4) == 0x2a && rd_u32(bytes + 8) == 6);
    CHECK(!memcmp(bytes + 12, "System\0", 8));

    // 2. Create an application channel with ONLY private type 0x57 interaction
    //    and verify pointer ownership enforcement before queuing captures.
    HANDLE ch = NULL;
    SIZE_T sz = PAGE_STRIDE;
    void *map = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch, &sz, &map) == STATUS_SUCCESS);
    CHECK(ch != NULL && map != NULL && sz >= PAGE_STRIDE);
    const ULONG cid = (ULONG)(uintptr_t)ch;
    CHECK(cid != 0u && cid < 0x10000u);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);

    const UINT32 ptr1 = 0x111u;
    const UINT32 ptr2 = 0x222u;
    const UINT32 ptr3 = 0x333u;
    const UINT32 ptr4 = 0x444u;
    const uint64_t ts1 = 0x1122334455667788ULL;
    const uint64_t ts2 = 0x0102030405060708ULL;
    const uint64_t ts3 = 0x0F1E2D3C4B5A6978ULL;

    ULONG cnt = 0u;
    BYTE del = 0u;
    ULONG len = append_create(map, 0u, 10u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, (ULONG *)ro_page, &del)
          == STATUS_ACCESS_VIOLATION);
    CHECK(rd_u32(ro_page) == ro_sentinel);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == STATUS_SUCCESS);
    CHECK(cnt == 1u && del == 0u);

    // Pointer ownership gate: unowned and other-PID pointers fail with ACCESS_DENIED.
    len = append_capture(map, 0u, 10u, 0u, ptr1, 0ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del)
          == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(pNtDCompositionUpdatePointerCapture(other_pid, ptr1) == STATUS_SUCCESS);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del)
          == STATUS_ACCESS_DENIED && cnt == 1u);

    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_SUCCESS);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr2) == STATUS_SUCCESS);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr3) == STATUS_SUCCESS);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr4) == STATUS_SUCCESS);

    // Queue 3 pointer captures (0xa9, emitted LIFO: ptr3, ptr2, ptr1) and
    // 2 manipulation captures (0xa8, emitted LIFO: (ptr4, ts2), (ptr1, ts1)).
    len = append_capture(map, 0u, 10u, 0u, ptr1, 0ULL);
    len = append_capture(map, len, 10u, 0u, ptr2, 0ULL);
    len = append_capture(map, len, 10u, 0u, ptr3, 0ULL);
    len = append_capture(map, len, 10u, 1u, ptr1, ts1);
    len = append_capture(map, len, 10u, 1u, ptr4, ts2);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, (BYTE *)noaccess_page)
          == STATUS_ACCESS_VIOLATION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == STATUS_SUCCESS);
    CHECK(cnt == 5u && del == 0u);

    // Revoking ptr4 denies new captures without dropping already-queued work.
    CHECK(pNtDCompositionUpdatePointerCapture(0u, ptr4) == STATUS_SUCCESS);
    len = append_capture(map, 0u, 10u, 1u, ptr4, ts2);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del)
          == STATUS_ACCESS_DENIED && cnt == 1u);

    // 3. Commit 1: test retry on invalid output before succeeding with odd-aligned outputs.
    ULONG batch_id = 0x77777777u;
    BYTE in_sync = 0x55u;
    CHECK(pNtDCompositionCommitChannel(ch, (ULONG *)ro_page, &in_sync, 0, NULL)
          == STATUS_ACCESS_VIOLATION);
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, (BYTE *)ro_page, 0, NULL)
          == STATUS_ACCESS_VIOLATION);
    CHECK(pNtDCompositionCommitChannel(ch, (ULONG *)noaccess_page, &in_sync, 0, NULL)
          == STATUS_ACCESS_VIOLATION);
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, NULL, 0, NULL)
          == STATUS_INVALID_PARAMETER);
    CHECK(rd_u32(ro_page) == ro_sentinel);
    CHECK(batch_id == 0x77777777u && in_sync == 0x55u);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    ULONG queried_bid = 0xAAu;
    CHECK(pNtDCompositionGetBatchId(cid, 2u, &queried_bid) == STATUS_SUCCESS && queried_bid == 0u);

    SetLastError(0x67702222u);
    CHECK(pNtDCompositionCommitChannel(ch, odd_bid, odd_sync, 0, NULL) == STATUS_SUCCESS);
    CHECK(rd_u32(bid_buf + 1) == 1u && *odd_sync == 0u);
    CHECK(bid_buf[0] == 0xA5u && bid_buf[5] == 0xA5u);
    CHECK(sync_buf[0] == 0x5Au && sync_buf[2] == 0x5Au);
    CHECK(GetLastError() == 0x67702222u);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    // Zero drain never returns application batches.
    const UCE_RDP_HEADER *head = (const UCE_RDP_HEADER *)(uintptr_t)0xdeadbeefULL;
    CHECK(pNtDCompositionGetConnectionBatch(conn, &zero, &head) == STATUS_SUCCESS && head == NULL);

    // Retry on invalid output/input for BeginFrame and GetConnectionBatch.
    CHECK(pNtDCompositionBeginFrame(conn, clock, (UINT64 *)ro_page) == STATUS_ACCESS_VIOLATION);
    CHECK(rd_u32(ro_page) == ro_sentinel);
    UINT64 frame1 = 0u;
    CHECK(pNtDCompositionBeginFrame(conn, clock, &frame1) == STATUS_SUCCESS && frame1 != 0u);
    CHECK(pNtDCompositionGetConnectionBatch(conn, &frame1, NULL) == STATUS_INVALID_PARAMETER);
    CHECK(pNtDCompositionGetConnectionBatch(conn, (const UINT64 *)noaccess_page, &head)
          == STATUS_ACCESS_VIOLATION);
    CHECK(pNtDCompositionGetConnectionBatch(conn, &frame1, &head) == STATUS_SUCCESS
          && head != NULL);

    // Verify RO type 5: channel, pid, non-zero process sequence, modify-only event handle.
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));
    CHECK(pNtDCompositionCreateDwmChannel((UINT32 *)(uintptr_t)head) == STATUS_ACCESS_VIOLATION);
    CHECK(!VirtualProtect((void *)(uintptr_t)head, 4096, PAGE_READWRITE, &old_prot));
    CHECK(!VirtualFree((void *)(uintptr_t)head, 0, MEM_RELEASE));
    CHECK(head->kind == 5u && head->size == 40u);
    CHECK(head->channel == cid);
    CHECK(head->aux == my_pid);
    const UINT64 proc_seq = head->value;
    CHECK(proc_seq != 0u);
    HANDLE ch_ev = (HANDLE)(uintptr_t)head->extra;
    CHECK(ch_ev != NULL);
    CHECK(SetEvent(ch_ev));
    CHECK(ResetEvent(ch_ev));
    SetLastError(0u);
    CHECK(WaitForSingleObject(ch_ev, 0) == WAIT_FAILED && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(head->next != NULL);

    // Verify RO type 7: +0x14 payload bytes, +0x18 payload ptr == header + 40.
    const UCE_RDP_HEADER *t7 = head->next;
    CHECK(is_ro_mapping(t7, sizeof(UCE_RDP_HEADER)));
    CHECK(t7->kind == 7u && t7->size == 40u && t7->next == NULL);
    CHECK(t7->channel == cid);
    const uint32_t bytes1 = t7->aux;
    const uint8_t *payload1 = (const uint8_t *)(uintptr_t)t7->value;
    CHECK(payload1 == (const uint8_t *)t7 + sizeof(UCE_RDP_HEADER));
    CHECK(t7->extra == 0u);
    CHECK(bytes1 > 0u);
    CHECK(is_ro_mapping(t7, sizeof(UCE_RDP_HEADER) + bytes1));
    CHECK(pNtDCompositionCreateDwmChannel((UINT32 *)(uintptr_t)t7) == STATUS_ACCESS_VIOLATION);
    CHECK(!VirtualProtect((void *)(uintptr_t)t7, 4096, PAGE_READWRITE, &old_prot));
    CHECK(!VirtualFree((void *)(uintptr_t)t7, 0, MEM_RELEASE));

    // Walk Commit 1 sized packets: 0x2a -> 0x25 -> 0xae -> 0xa9 (LIFO) -> 0xa8 (LIFO).
    PKT_CURSOR cur = { payload1, bytes1, 0u };
    const uint8_t *pkt = NULL;
    uint32_t pkt_sz = 0u, cmd = 0u;

    // 0x2a channel description (win32kbase 63691, dwmcore 1ad998).
    CHECK(next_pkt(&cur, &pkt, &pkt_sz, &cmd));
    CHECK(cmd == MILCMD_CHANNEL_SET_DESC);
    const uint32_t desc_len = rd_u32(pkt + 8u);
    CHECK(desc_len > 0u && desc_len <= 0x80u);
    CHECK(pkt_sz == ((desc_len + 0x10u) & ~3u));
    const char *desc = (const char *)(pkt + 12u);
    CHECK(desc[desc_len] == '\0' && memchr(desc, '\0', desc_len) == NULL);
    CHECK(desc_len <= base_len && ascii_eq_nocase(desc, exe_base, desc_len));

    // 0x25 create resource (win32kbase 63c20, dwmcore 52860).
    CHECK(next_pkt(&cur, &pkt, &pkt_sz, &cmd));
    CHECK(cmd == MILCMD_CHANNEL_CREATE_RES && pkt_sz == 16u);
    const uint32_t wire_id = rd_u32(pkt + 8u);
    CHECK(wire_id == 1u);
    CHECK(rd_u32(pkt + 12u) == MIL_TYPE_INTERACTION);

    // 0xae interaction PID (win32kbase 15fdd0 + 16aa40, dwmcore 1fbb30).
    CHECK(next_pkt(&cur, &pkt, &pkt_sz, &cmd));
    CHECK(cmd == MILCMD_INTERACTION_SET_PID && pkt_sz == 16u);
    CHECK(rd_u32(pkt + 8u) == wire_id && rd_u32(pkt + 12u) == my_pid);

    // 0xa9 LIFO pointer captures (win32kbase 5c684, dwmcore 277f64).
    const UINT32 exp_ptrs1[3] = { ptr3, ptr2, ptr1 };
    for (size_t i = 0; i < 3; ++i) {
        CHECK(next_pkt(&cur, &pkt, &pkt_sz, &cmd));
        CHECK(cmd == MILCMD_INTERACTION_CAP_PTR && pkt_sz == 16u);
        CHECK(rd_u32(pkt + 8u) == wire_id && rd_u32(pkt + 12u) == exp_ptrs1[i]);
    }

    // 0xa8 LIFO manipulation captures with 64-bit timestamp at +0x14 (5c7f0, 21f6e0).
    const UINT32 exp_mptr1[2] = { ptr4, ptr1 };
    const uint64_t exp_mts1[2] = { ts2, ts1 };
    for (size_t i = 0; i < 2; ++i) {
        CHECK(next_pkt(&cur, &pkt, &pkt_sz, &cmd));
        CHECK(cmd == MILCMD_INTERACTION_CAP_MAN && pkt_sz == 28u);
        CHECK(rd_u32(pkt + 8u) == wire_id);
        CHECK(rd_u32(pkt + 12u) == exp_mptr1[i]);
        CHECK(rd_u32(pkt + 16u) == 0u);
        CHECK(rd_u64(pkt + 20u) == exp_mts1[i]);
    }
    CHECK(cur.off == cur.total);

    // Confirming frame1 reclaims both RO mappings.
    UINT64 batch_frame = 123;
    CHECK(pNtDCompositionGetFrameIdFromBatchId(cid, 1u, &batch_frame) == (LONG)0xc0000225 && !batch_frame);
    CHECK(confirm_frame(pNtDCompositionConfirmFrame, conn, frame1, clock) == STATUS_SUCCESS);
    CHECK(pNtDCompositionGetFrameIdFromBatchId(cid, 1u, &batch_frame) == STATUS_SUCCESS && batch_frame == frame1);
    CHECK(!is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));
    CHECK(!is_ro_mapping(t7, sizeof(UCE_RDP_HEADER)));

    // 4. No other resources on the interaction-only channel (visual 0xB5 or second 0x57).
    len = append_create(map, 0u, 20u, MIL_TYPE_VISUAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == STATUS_SUCCESS
          && cnt == 1u);
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, &in_sync, 0, NULL) == STATUS_NOT_SUPPORTED);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    len = append_release(map, 0u, 20u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == STATUS_SUCCESS
          && cnt == 1u);

    len = append_create(map, 0u, 11u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == STATUS_SUCCESS
          && cnt == 1u);
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, &in_sync, 0, NULL) == STATUS_NOT_SUPPORTED);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    len = append_release(map, 0u, 11u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == STATUS_SUCCESS
          && cnt == 1u);
    CHECK(pNtDCompositionGetBatchId(cid, 2u, &queried_bid) == STATUS_SUCCESS && queried_bid == 1u);

    // 5. Commit 2: second commit has ONLY capture packets (no type 5, 0x2a, 0x25, 0xae),
    //    gated by an explicit synchronization object.
    HANDLE ch_comp_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ch_comp_ev != NULL);
    CHECK(pNtDCompositionSetChannelCommitCompletionEvent(cid, ch_comp_ev, 0) == STATUS_SUCCESS);
    HANDLE sync = NULL;
    CHECK(pNtDCompositionCreateSynchronizationObject(&sync) == STATUS_SUCCESS && sync != NULL);
    CHECK(WaitForSingleObject(sync, 0) == WAIT_TIMEOUT);

    len = append_capture(map, 0u, 10u, 0u, ptr1, 0ULL);
    len = append_capture(map, len, 10u, 0u, ptr2, 0ULL);
    len = append_capture(map, len, 10u, 1u, ptr3, ts3);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == STATUS_SUCCESS
          && cnt == 3u);

    // Invalid output retry on deferred commit preserves sync & queued captures.
    CHECK(pNtDCompositionCommitChannel(ch, (ULONG *)ro_page, &in_sync, 1, sync)
          == STATUS_ACCESS_VIOLATION);
    CHECK(rd_u32(ro_page) == ro_sentinel);
    CHECK(WaitForSingleObject(sync, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(ch_comp_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);

    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, &in_sync, 1, sync) == STATUS_SUCCESS);
    CHECK(batch_id == 2u && in_sync == 0u);
    CHECK(WaitForSingleObject(sync, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(ch_comp_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);

    // Uncommitted sync defers delivery: BeginFrame re-signals conn_ev and drain is empty.
    UINT64 frame2_wait = 0u;
    CHECK(pNtDCompositionBeginFrame(conn, clock, &frame2_wait) == STATUS_SUCCESS
          && frame2_wait > frame1);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    head = (const UCE_RDP_HEADER *)(uintptr_t)0xdeadbeefULL;
    CHECK(pNtDCompositionGetConnectionBatch(conn, &frame2_wait, &head) == STATUS_SUCCESS
          && head == NULL);
    CHECK(confirm_frame(pNtDCompositionConfirmFrame, conn, frame2_wait, clock) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(ch_comp_ev, 0) == WAIT_TIMEOUT);

    // Committing sync releases deferred completion without posting new connection work
    // (win32kbase NtDCompositionCommitSynchronizationObject 2393ef).
    CHECK(pNtDCompositionCommitSynchronizationObject(sync) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(sync, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(ch_comp_ev, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(sync));
    sync = NULL;

    UINT64 frame2 = 0u;
    CHECK(pNtDCompositionBeginFrame(conn, clock, &frame2) == STATUS_SUCCESS
          && frame2 > frame2_wait);
    CHECK(pNtDCompositionGetConnectionBatch(conn, &frame2, &head) == STATUS_SUCCESS
          && head != NULL);
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));
    CHECK(head->kind == 7u && head->size == 40u && head->next == NULL);
    CHECK(head->channel == cid);
    const uint32_t bytes2 = head->aux;
    const uint8_t *payload2 = (const uint8_t *)(uintptr_t)head->value;
    CHECK(payload2 == (const uint8_t *)head + sizeof(UCE_RDP_HEADER));
    CHECK(head->extra == 0u);
    CHECK(bytes2 == 16u + 16u + 28u);
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER) + bytes2));

    cur.base = payload2;
    cur.total = bytes2;
    cur.off = 0u;
    CHECK(next_pkt(&cur, &pkt, &pkt_sz, &cmd));
    CHECK(cmd == MILCMD_INTERACTION_CAP_PTR && pkt_sz == 16u);
    CHECK(rd_u32(pkt + 8u) == wire_id && rd_u32(pkt + 12u) == ptr2);
    CHECK(next_pkt(&cur, &pkt, &pkt_sz, &cmd));
    CHECK(cmd == MILCMD_INTERACTION_CAP_PTR && pkt_sz == 16u);
    CHECK(rd_u32(pkt + 8u) == wire_id && rd_u32(pkt + 12u) == ptr1);
    CHECK(next_pkt(&cur, &pkt, &pkt_sz, &cmd));
    CHECK(cmd == MILCMD_INTERACTION_CAP_MAN && pkt_sz == 28u);
    CHECK(rd_u32(pkt + 8u) == wire_id && rd_u32(pkt + 12u) == ptr3);
    CHECK(rd_u32(pkt + 16u) == 0u && rd_u64(pkt + 20u) == ts3);
    CHECK(cur.off == cur.total);

    CHECK(confirm_frame(pNtDCompositionConfirmFrame, conn, frame2, clock) == STATUS_SUCCESS);
    CHECK(pNtDCompositionGetFrameIdFromBatchId(cid, 2u, &batch_frame) == STATUS_SUCCESS && batch_frame == frame2);
    CHECK(!is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));

    // 6. Commit 3: release interaction emits ONLY cmd 0x26 (win32kbase 61c80, dwmcore 1822a0).
    len = append_release(map, 0u, 10u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == STATUS_SUCCESS
          && cnt == 1u);
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, (BYTE *)noaccess_page, 0, NULL)
          == STATUS_ACCESS_VIOLATION);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_TIMEOUT);
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, &in_sync, 0, NULL) == STATUS_SUCCESS);
    CHECK(batch_id == 3u && in_sync == 0u);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);

    UINT64 frame3 = 0u;
    CHECK(pNtDCompositionBeginFrame(conn, clock, &frame3) == STATUS_SUCCESS && frame3 > frame2);
    CHECK(pNtDCompositionGetConnectionBatch(conn, &frame3, &head) == STATUS_SUCCESS
          && head != NULL);
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER) + 12u));
    CHECK(head->kind == 7u && head->size == 40u && head->next == NULL);
    CHECK(head->channel == cid && head->aux == 12u && head->extra == 0u);
    const uint8_t *payload3 = (const uint8_t *)(uintptr_t)head->value;
    CHECK(payload3 == (const uint8_t *)head + sizeof(UCE_RDP_HEADER));

    cur.base = payload3;
    cur.total = 12u;
    cur.off = 0u;
    CHECK(next_pkt(&cur, &pkt, &pkt_sz, &cmd));
    CHECK(cmd == MILCMD_CHANNEL_RELEASE_RES && pkt_sz == 12u && rd_u32(pkt + 8u) == wire_id);
    CHECK(cur.off == cur.total);

    CHECK(confirm_frame(pNtDCompositionConfirmFrame, conn, frame3, clock) == STATUS_SUCCESS);
    CHECK(!is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));

    // The transient visual and second interaction grew the table to two
    // slots. Releasing an uncommitted occupant emits nothing. Replacing a
    // committed occupant of the same slot still needs release then create.
    len = append_create(map, 0u, 70u, MIL_TYPE_INTERACTION);
    len = append_release(map, len, 70u);
    len = append_create(map, len, 80u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == 0 && cnt == 3);
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, &in_sync, 0, NULL) == 0 && batch_id == 4);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    UINT64 before_replace = 0, after_replace = 0;
    CHECK(pNtDCompositionBeginFrame(conn, clock, &before_replace) == 0);
    CHECK(pNtDCompositionGetConnectionBatch(conn, &before_replace, &head) == 0 && head);
    CHECK(head->kind == 7 && !head->next && head->aux == 32);
    const BYTE *prior = (const BYTE *)(uintptr_t)head->value;
    CHECK(rd_u32(prior + 4) == MILCMD_CHANNEL_CREATE_RES && rd_u32(prior + 8) == 2);
    CHECK(rd_u32(prior + 20) == MILCMD_INTERACTION_SET_PID && rd_u32(prior + 28) == my_pid);
    len = append_release(map, 0u, 80u);
    len = append_create(map, len, 90u, MIL_TYPE_INTERACTION);
    len = append_release(map, len, 90u);
    len = append_create(map, len, 80u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, len, &cnt, &del) == 0 && cnt == 4);
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, &in_sync, 0, NULL) == 0 && batch_id == 5);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);
    CHECK(pNtDCompositionBeginFrame(conn, clock, &after_replace) == 0);
    CHECK(pNtDCompositionGetConnectionBatch(conn, &after_replace, &head) == 0 && head);
    CHECK(confirm_frame(pNtDCompositionConfirmFrame, conn, before_replace, clock) == 0);
    CHECK(is_ro_mapping(head, sizeof(*head) + 44));
    CHECK(head->kind == 7 && !head->next && head->aux == 44);
    const BYTE *replacement = (const BYTE *)(uintptr_t)head->value;
    CHECK(rd_u32(replacement + 4) == MILCMD_CHANNEL_RELEASE_RES && rd_u32(replacement + 8) == 2);
    CHECK(rd_u32(replacement + 16) == MILCMD_CHANNEL_CREATE_RES && rd_u32(replacement + 20) == 2);
    CHECK(rd_u32(replacement + 32) == MILCMD_INTERACTION_SET_PID && rd_u32(replacement + 40) == my_pid);
    CHECK(confirm_frame(pNtDCompositionConfirmFrame, conn, after_replace, clock) == 0);
    CHECK(pNtDCompositionGetFrameIdFromBatchId(cid, 4u, &batch_frame) == 0 && batch_frame == before_replace);
    CHECK(pNtDCompositionGetFrameIdFromBatchId(cid, 5u, &batch_frame) == 0 && batch_frame == after_replace);

    // 7. Disconnect type 6 on NtDCompositionDestroyChannel (win32kbase c00e0, dwmcore 181d18).
    CHECK(pNtDCompositionDestroyChannel(ch) == STATUS_SUCCESS);
    ch = NULL;
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);

    head = (const UCE_RDP_HEADER *)(uintptr_t)0xdeadbeefULL;
    CHECK(pNtDCompositionGetConnectionBatch(conn, &zero, &head) == STATUS_SUCCESS && head == NULL);

    UINT64 frame4 = 0u;
    CHECK(pNtDCompositionBeginFrame(conn, clock, &frame4) == STATUS_SUCCESS && frame4 > frame3);
    CHECK(pNtDCompositionGetConnectionBatch(conn, &frame4, &head) == STATUS_SUCCESS
          && head != NULL);
    CHECK(is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));
    CHECK(pNtDCompositionCreateDwmChannel((UINT32 *)(uintptr_t)head) == STATUS_ACCESS_VIOLATION);
    CHECK(!VirtualProtect((void *)(uintptr_t)head, 4096, PAGE_READWRITE, &old_prot));
    CHECK(!VirtualFree((void *)(uintptr_t)head, 0, MEM_RELEASE));
    CHECK(head->kind == 6u && head->size == 40u && head->next == NULL);
    CHECK(head->channel == cid && head->aux == 0u && head->value == 0ULL && head->extra == 0ULL);
    CHECK(confirm_frame(pNtDCompositionConfirmFrame, conn, frame4, clock) == STATUS_SUCCESS);
    CHECK(!is_ro_mapping(head, sizeof(UCE_RDP_HEADER)));

    // Queue is empty after disconnect confirmation.
    UINT64 frame5 = 0u;
    CHECK(pNtDCompositionBeginFrame(conn, clock, &frame5) == STATUS_SUCCESS && frame5 > frame4);
    head = (const UCE_RDP_HEADER *)(uintptr_t)0xdeadbeefULL;
    CHECK(pNtDCompositionGetConnectionBatch(conn, &frame5, &head) == STATUS_SUCCESS
          && head == NULL);
    CHECK(confirm_frame(pNtDCompositionConfirmFrame, conn, frame5, clock) == STATUS_SUCCESS);

    // 8. Destroying the connection reclaims unconfirmed drained RO mappings, and
    //    first arg TRUE rejects explicit interaction-only capture commits.
    HANDLE ch2 = NULL;
    SIZE_T sz2 = PAGE_STRIDE;
    void *map2 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch2, &sz2, &map2) == STATUS_SUCCESS && ch2 != NULL);
    const ULONG cid2 = (ULONG)(uintptr_t)ch2;
    // Destroying ch cleared my_pid pointer ownership (CApplicationChannel::Shutdown).
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_SUCCESS);
    len = append_create(map2, 0u, 10u, MIL_TYPE_INTERACTION);
    len = append_capture(map2, len, 10u, 0u, ptr1, 0ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid2, len, &cnt, &del) == STATUS_SUCCESS
          && cnt == 2u);
    CHECK(pNtDCompositionCommitChannel(ch2, &batch_id, &in_sync, 0, NULL) == STATUS_SUCCESS);
    CHECK(WaitForSingleObject(conn_ev, 0) == WAIT_OBJECT_0);

    UINT64 frame6 = 0u;
    CHECK(pNtDCompositionBeginFrame(conn, clock, &frame6) == STATUS_SUCCESS && frame6 > frame5);
    CHECK(pNtDCompositionGetConnectionBatch(conn, &frame6, &head) == STATUS_SUCCESS
          && head != NULL && head->kind == 5u && head->next != NULL && head->next->kind == 7u);
    const UCE_RDP_HEADER *unconfirmed_t5 = head;
    const UCE_RDP_HEADER *unconfirmed_t7 = head->next;
    CHECK(unconfirmed_t5->channel == cid2 && unconfirmed_t5->aux == my_pid
          && unconfirmed_t5->value == proc_seq);
    CHECK(is_ro_mapping(unconfirmed_t5, sizeof(UCE_RDP_HEADER)));
    CHECK(is_ro_mapping(unconfirmed_t7, sizeof(UCE_RDP_HEADER)));
    CHECK(pNtDCompositionDestroyConnection(conn) == STATUS_SUCCESS);
    conn = NULL;
    CHECK(!is_ro_mapping(system, sizeof(*system)));
    CHECK(!is_ro_mapping(description, sizeof(*description)));
    CHECK(!is_ro_mapping(unconfirmed_t5, sizeof(UCE_RDP_HEADER)));
    CHECK(!is_ro_mapping(unconfirmed_t7, sizeof(UCE_RDP_HEADER)));
    CHECK(pNtDCompositionDestroyChannel(ch2) == STATUS_SUCCESS);
    ch2 = NULL;

    HANDLE conn_ext = NULL;
    CHECK(pNtDCompositionCreateConnection(TRUE, conn_ev, &conn_ext) == STATUS_SUCCESS
          && conn_ext != NULL);
    HANDLE ch_ext = NULL;
    SIZE_T sz_ext = PAGE_STRIDE;
    void *map_ext = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch_ext, &sz_ext, &map_ext) == STATUS_SUCCESS
          && ch_ext != NULL);
    const ULONG cid_ext = (ULONG)(uintptr_t)ch_ext;
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_SUCCESS);
    len = append_create(map_ext, 0u, 10u, MIL_TYPE_INTERACTION);
    len = append_capture(map_ext, len, 10u, 0u, ptr1, 0ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid_ext, len, &cnt, &del) == STATUS_SUCCESS
          && cnt == 2u);
    CHECK(pNtDCompositionCommitChannel(ch_ext, &batch_id, &in_sync, 0, NULL)
          == STATUS_NOT_SUPPORTED);
    CHECK(pNtDCompositionDestroyChannel(ch_ext) == STATUS_SUCCESS);
    CHECK(pNtDCompositionDestroyConnection(conn_ext) == STATUS_SUCCESS);

    CHECK(CloseHandle(ch_comp_ev));
    CHECK(CloseHandle(conn_ev));
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    puts("PASS zero_delivery677");
    return 0;
}
