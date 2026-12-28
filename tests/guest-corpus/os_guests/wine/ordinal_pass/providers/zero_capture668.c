// Win11 26100 win32kbase NtDCompositionUpdatePointerCapture (RVA be550, c03e4),
// OwnsPointerId (18e4f0), CApplicationChannel::CapturePointer (18e400, batch
// cmd 7 at 60bf6), and private CInteractionMarshaler type 0x57 (cmd 2 via
// 904dc, 928c4, 16aa40) on win32u.dll.
#include "check.h"
#include <stddef.h>

#define STATUS_SUCCESS              ((LONG)0x00000000L)
#define STATUS_ACCESS_VIOLATION     ((LONG)0xC0000005L)
#define STATUS_INVALID_PARAMETER    ((LONG)0xC000000DL)
#define STATUS_ACCESS_DENIED        ((LONG)0xC0000022L)

#define PAGE_STRIDE                 0x4000u

#define CMD_CREATE_RESOURCE         2u
#define CMD_RELEASE_RESOURCE        4u
#define CMD_CAPTURE_POINTER         7u
#define MIL_TYPE_INTERACTION        0x57u
#define MIL_TYPE_VISUAL             0xB5u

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

_Static_assert(sizeof(CMD_CREATE_RES) == 16, "cmd 2 size");
_Static_assert(sizeof(CMD_RELEASE_RES) == 8, "cmd 4 size");
_Static_assert(sizeof(CMD_CAPTURE_POINTER_REC) == 24, "cmd 7 size");
_Static_assert(offsetof(CMD_CAPTURE_POINTER_REC, cmd) == 0, "cmd offset");
_Static_assert(offsetof(CMD_CAPTURE_POINTER_REC, resource_id) == 4, "id offset");
_Static_assert(offsetof(CMD_CAPTURE_POINTER_REC, capture_type) == 8, "type offset");
_Static_assert(offsetof(CMD_CAPTURE_POINTER_REC, pointer_id) == 12, "pointer_id offset");
_Static_assert(offsetof(CMD_CAPTURE_POINTER_REC, timestamp) == 16, "timestamp offset");

typedef LONG (WINAPI *PFN_UpdatePointerCapture)(UINT32, UINT32);
typedef LONG (WINAPI *PFN_CreateConnection)(BOOL, HANDLE, HANDLE *);
typedef LONG (WINAPI *PFN_DestroyConnection)(HANDLE);
typedef LONG (WINAPI *PFN_CreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_DestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_ProcessBatch)(ULONG, ULONG, ULONG *, BYTE *);
typedef LONG (WINAPI *PFN_CreateDwmChannel)(UINT32 *);
typedef LONG (WINAPI *PFN_CreateSharedSection)(ULONG, ULONG, SIZE_T, HANDLE *);
typedef LONG (WINAPI *PFN_ReleaseAllResources)(ULONG, BYTE *);

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

static uint32_t rd_u32(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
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

static LONG run_capture1(
    PFN_ProcessBatch proc,
    ULONG cid,
    void *map,
    uint32_t id,
    uint32_t capture_type,
    uint32_t pointer_id,
    uint64_t timestamp,
    ULONG *out_cnt,
    BYTE *out_del
) {
    ULONG len = append_capture(map, 0u, id, capture_type, pointer_id, timestamp);
    *out_cnt = 0x55555555u;
    *out_del = 0xAAu;
    return proc(cid, len, out_cnt, out_del);
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(w32u != NULL);

    BIND(w32u, NtDCompositionUpdatePointerCapture, PFN_UpdatePointerCapture);
    BIND(w32u, NtDCompositionCreateConnection, PFN_CreateConnection);
    BIND(w32u, NtDCompositionDestroyConnection, PFN_DestroyConnection);
    BIND(w32u, NtDCompositionCreateChannel, PFN_CreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_DestroyChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_ProcessBatch);
    BIND(w32u, NtDCompositionCreateDwmChannel, PFN_CreateDwmChannel);
    BIND(w32u, NtDCompositionCreateAndBindSharedSection, PFN_CreateSharedSection);
    BIND(w32u, NtDCompositionReleaseAllResources, PFN_ReleaseAllResources);

    const UINT32 my_pid = (UINT32)GetCurrentProcessId();
    CHECK(my_pid != 0u);
    const UINT32 other_pid = (my_pid == 4u) ? 8u : (my_pid ^ 0x400u);
    CHECK(other_pid != 0u && other_pid != my_pid);

    const UINT32 ptr1 = 0x101u;
    const UINT32 ptr2 = 0x202u;
    const UINT32 ptr_unowned = 0x303u;
    const uint64_t ts1 = 0x1122334455667788ULL;
    const uint64_t ts2 = 0x0102030405060708ULL;

    // Guard-page pair, read-only page, and odd-aligned output buffers.
    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, 2u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    wr_u32(ro_page, 0xCAFEBABEu);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    uint8_t cnt_buf[6];
    uint8_t del_buf[3];
    memset(cnt_buf, 0xA5, sizeof(cnt_buf));
    memset(del_buf, 0x5A, sizeof(del_buf));
    ULONG *odd_cnt = (ULONG *)(cnt_buf + 1);
    BYTE *odd_del = (BYTE *)(del_buf + 1);

    ULONG cnt = 0u;
    BYTE del = 0u;

    // 1. Pre-gate before local DWM connection: UpdatePointerCapture denies
    //    without touching LastError; cmd 7 denies before handle/type checks.
    SetLastError(0x66801111u);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_ACCESS_DENIED);
    CHECK(pNtDCompositionUpdatePointerCapture(0u, ptr1) == STATUS_ACCESS_DENIED);
    CHECK(pNtDCompositionUpdatePointerCapture(other_pid, ptr1) == STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x66801111u);

    HANDLE ch_pre = NULL;
    SIZE_T sz_pre = PAGE_STRIDE;
    void *map_pre = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch_pre, &sz_pre, &map_pre) == STATUS_SUCCESS);
    CHECK(ch_pre != NULL && map_pre != NULL && sz_pre >= PAGE_STRIDE);
    const ULONG cid_pre = (ULONG)(ULONG_PTR)ch_pre;

    ULONG len = append_create(map_pre, 0u, 10u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid_pre, len, &cnt, &del) == STATUS_SUCCESS);
    CHECK(cnt == 1u && del == 0u);

    // Truncated cmd 7 (20 bytes) fails length validation before ownership gate.
    (void)append_capture(map_pre, 0u, 10u, 0u, ptr1, ts1);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid_pre, 20u, &cnt, &del)
          == STATUS_INVALID_PARAMETER && cnt == 1u);

    // Ownership gate runs before handle/type validation when unowned.
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid_pre, map_pre,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid_pre, map_pre,
                       0u, 99u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid_pre, map_pre,
                       999u, 2u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    // 2. Connect local DWM peer (3-arg NtDCompositionCreateConnection) and set up
    //    live app channels + private 0x57 interaction, visual 0xB5, shared section.
    HANDLE conn_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(conn_ev != NULL);
    HANDLE conn1 = NULL;
    CHECK(pNtDCompositionCreateConnection(TRUE, conn_ev, &conn1) == STATUS_SUCCESS);
    CHECK(conn1 != NULL);

    // Non-app channels (zero and DWM channel) are rejected by ProcessChannelBatchBuffer.
    UINT32 dwm_ch = 0u;
    CHECK(pNtDCompositionCreateDwmChannel(&dwm_ch) == STATUS_SUCCESS && dwm_ch != 0u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(0u, 0u, &cnt, &del) == STATUS_ACCESS_DENIED);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(dwm_ch, 0u, &cnt, &del)
          == STATUS_INVALID_PARAMETER);
    CHECK(pNtDCompositionDestroyChannel((HANDLE)(uintptr_t)dwm_ch) == STATUS_SUCCESS);

    HANDLE ch1 = NULL, ch2 = NULL;
    SIZE_T sz1 = PAGE_STRIDE, sz2 = PAGE_STRIDE;
    void *map1 = NULL, *map2 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch1, &sz1, &map1) == STATUS_SUCCESS);
    CHECK(pNtDCompositionCreateChannel(&ch2, &sz2, &map2) == STATUS_SUCCESS);
    CHECK(ch1 != NULL && ch2 != NULL && map1 != NULL && map2 != NULL);
    const ULONG cid1 = (ULONG)(ULONG_PTR)ch1;
    const ULONG cid2 = (ULONG)(ULONG_PTR)ch2;

    // Create private type 0x57 (id 10), visual 0xB5 (id 20), shared section (id 30) on ch1,
    // and private type 0x57 (id 11) on ch2.
    len = append_create(map1, 0u, 10u, MIL_TYPE_INTERACTION);
    len = append_create(map1, len, 20u, MIL_TYPE_VISUAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del) == STATUS_SUCCESS);
    CHECK(cnt == 2u && del == 0u);

    HANDLE sec1 = NULL;
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid1, 30u, 0x1000u, &sec1) == STATUS_SUCCESS);
    CHECK(sec1 != NULL);

    // Verify private 0x57 slot validation & collisions with visuals and shared sections.
    len = append_create(map1, 0u, 0u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_INVALID_PARAMETER && cnt == 1u);
    len = append_create(map1, 0u, 10u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_ACCESS_DENIED && cnt == 1u);
    len = append_create(map1, 0u, 20u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_ACCESS_DENIED && cnt == 1u);
    len = append_create(map1, 0u, 10u, MIL_TYPE_VISUAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_ACCESS_DENIED && cnt == 1u);
    len = append_create(map1, 0u, 30u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_ACCESS_DENIED && cnt == 1u);
    HANDLE dup_sec = NULL;
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid1, 10u, 0x1000u, &dup_sec)
          == STATUS_INVALID_PARAMETER && dup_sec == NULL);

    len = append_create(map2, 0u, 11u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid2, len, &cnt, &del) == STATUS_SUCCESS);
    CHECK(cnt == 1u && del == 0u);

    // Idempotent pid=0 revocation on absent pointer ID succeeds and preserves LastError.
    SetLastError(0x66802222u);
    CHECK(pNtDCompositionUpdatePointerCapture(0u, ptr1) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x66802222u);

    // 3. Ownership gate precedence on live connected channel: unowned or other-PID
    //    pointers fail with STATUS_ACCESS_DENIED before handle or capture_type checks.
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr_unowned, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       0u, 0u, ptr_unowned, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       999u, 0u, ptr_unowned, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       20u, 0u, ptr_unowned, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       30u, 1u, ptr_unowned, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 2u, ptr_unowned, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       0u, 0xFFFFFFFFu, ptr_unowned, ts1, &cnt, &del)
          == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, 0u, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    // Non-local PID ownership does not authorize local GetCurrentProcessId() channel.
    CHECK(pNtDCompositionUpdatePointerCapture(other_pid, ptr1) == STATUS_SUCCESS);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       999u, 2u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    // 4. Grant ownership to live local GetCurrentProcessId(): test missing/non-interaction
    //    handles, bad types, and both capture types (0 and 1).
    SetLastError(0x66803333u);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_SUCCESS);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr2) == STATUS_SUCCESS);
    CHECK(GetLastError() == 0x66803333u);

    // Pre-connection channel ch_pre is not bound to conn1 and remains denied.
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid_pre, map_pre,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    // Missing, zero, and non-interaction handles (visual 0xB5, shared section) -> INVALID_PARAMETER.
    const uint32_t bad_handles[4] = { 0u, 999u, 20u, 30u };
    for (size_t i = 0; i < 4; ++i) {
        CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                           bad_handles[i], 0u, ptr1, ts1, &cnt, &del)
              == STATUS_INVALID_PARAMETER && cnt == 1u);
        CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                           bad_handles[i], 1u, ptr1, ts2, &cnt, &del)
              == STATUS_INVALID_PARAMETER && cnt == 1u);
    }

    // Bad capture_type on valid 0x57 interaction -> STATUS_INVALID_PARAMETER.
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 2u, ptr1, ts1, &cnt, &del) == STATUS_INVALID_PARAMETER && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 3u, ptr1, ts1, &cnt, &del) == STATUS_INVALID_PARAMETER && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0xFFFFFFFFu, ptr1, ts1, &cnt, &del)
          == STATUS_INVALID_PARAMETER && cnt == 1u);

    // Truncated 20-byte cmd 7 with owned pointer still returns STATUS_INVALID_PARAMETER.
    (void)append_capture(map1, 0u, 10u, 0u, ptr1, ts1);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, 20u, &cnt, &del)
          == STATUS_INVALID_PARAMETER && cnt == 1u);

    // Both successes on valid 0x57 interaction with odd-aligned outputs & guard bytes.
    SetLastError(0x66804444u);
    len = append_capture(map1, 0u, 10u, 0u, ptr1, 0ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, odd_cnt, odd_del) == STATUS_SUCCESS);
    CHECK(rd_u32(cnt_buf + 1) == 1u && *odd_del == 0u);
    CHECK(cnt_buf[0] == 0xA5u && cnt_buf[5] == 0xA5u);
    CHECK(del_buf[0] == 0x5Au && del_buf[2] == 0x5Au);

    len = append_capture(map1, 0u, 10u, 1u, ptr1, ts1);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, odd_cnt, odd_del) == STATUS_SUCCESS);
    CHECK(rd_u32(cnt_buf + 1) == 1u && *odd_del == 0u);
    CHECK(cnt_buf[0] == 0xA5u && cnt_buf[5] == 0xA5u);
    CHECK(del_buf[0] == 0x5Au && del_buf[2] == 0x5Au);
    CHECK(GetLastError() == 0x66804444u);

    // Combined batch: create 0x57 (12), capture type 0 & type 1 on ptr1 and ptr2, then release (12).
    len = append_create(map1, 0u, 12u, MIL_TYPE_INTERACTION);
    len = append_capture(map1, len, 12u, 0u, ptr1, 0ULL);
    len = append_capture(map1, len, 12u, 1u, ptr1, ts1);
    len = append_capture(map1, len, 12u, 0u, ptr2, ts2);
    len = append_capture(map1, len, 12u, 1u, ptr2, ts2);
    len = append_release(map1, len, 12u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del) == STATUS_SUCCESS);
    CHECK(cnt == 6u && del == 0u);

    // Released 0x57 handle is missing for cmd 7 and double-release fails with ACCESS_DENIED.
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       12u, 0u, ptr1, ts1, &cnt, &del) == STATUS_INVALID_PARAMETER && cnt == 1u);
    len = append_release(map1, 0u, 12u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_ACCESS_DENIED && cnt == 1u);

    // Second live app channel ch2 on the same connection also succeeds for both capture types.
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid2, map2,
                       11u, 0u, ptr1, 0ULL, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid2, map2,
                       11u, 1u, ptr2, ts2, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);

    // 5. pid=0 revocation and non-local PID replacement.
    CHECK(pNtDCompositionUpdatePointerCapture(0u, ptr1) == STATUS_SUCCESS);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       999u, 2u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    // Revoking ptr1 leaves ptr2 owned.
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr2, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 1u, ptr2, ts2, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    // Repeated pid=0 revocation is idempotent.
    CHECK(pNtDCompositionUpdatePointerCapture(0u, ptr1) == STATUS_SUCCESS);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 1u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    // Reassigning ptr2 to other_pid revokes local ownership; restoring my_pid re-enables it.
    CHECK(pNtDCompositionUpdatePointerCapture(other_pid, ptr2) == STATUS_SUCCESS);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr2, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr2) == STATUS_SUCCESS);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_SUCCESS);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 1u, ptr2, ts2, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);

    // 6. Atomic batch rollback on output copyout AV and mapped-section AV recovery.
    len = append_create(map1, 0u, 40u, MIL_TYPE_INTERACTION);
    len = append_capture(map1, len, 40u, 0u, ptr1, ts1);
    len = append_capture(map1, len, 40u, 1u, ptr1, ts2);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, NULL, odd_del)
          == STATUS_ACCESS_VIOLATION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, odd_cnt, NULL)
          == STATUS_ACCESS_VIOLATION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(
              cid1, len, (ULONG *)(pair + PAGE_STRIDE - 2u), odd_del)
          == STATUS_ACCESS_VIOLATION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(
              cid1, len, odd_cnt, (BYTE *)(pair + PAGE_STRIDE))
          == STATUS_ACCESS_VIOLATION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, (ULONG *)ro_page, odd_del)
          == STATUS_ACCESS_VIOLATION);
    CHECK(rd_u32(ro_page) == 0xCAFEBABEu);

    // Prove handle 40 was rolled back cleanly (absent for cmd 7, free to create at page edge).
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       40u, 0u, ptr1, ts1, &cnt, &del) == STATUS_INVALID_PARAMETER && cnt == 1u);
    ULONG *edge_cnt = (ULONG *)(pair + PAGE_STRIDE - 4u);
    BYTE *edge_del = (BYTE *)(pair + PAGE_STRIDE - 5u);
    len = append_create(map1, 0u, 40u, MIL_TYPE_INTERACTION);
    len = append_capture(map1, len, 40u, 0u, ptr1, ts1);
    len = append_capture(map1, len, 40u, 1u, ptr1, ts2);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, edge_cnt, edge_del)
          == STATUS_SUCCESS);
    CHECK(rd_u32((uint8_t *)edge_cnt) == 3u && *edge_del == 0u);

    // Faulting output on cmd 4 ReleaseResource rolls back release so handle 40 stays live.
    len = append_release(map1, 0u, 40u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, (ULONG *)ro_page, odd_del)
          == STATUS_ACCESS_VIOLATION);
    CHECK(rd_u32(ro_page) == 0xCAFEBABEu);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       40u, 0u, ptr1, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       40u, 1u, ptr1, ts2, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);

    // Mapped batch section PAGE_NOACCESS faults cleanly and recovers.
    len = append_capture(map1, 0u, 40u, 1u, ptr1, ts2);
    CHECK(VirtualProtect(map1, sz1, PAGE_NOACCESS, &old_prot));
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_ACCESS_VIOLATION);
    CHECK(VirtualProtect(map1, sz1, PAGE_READWRITE, &old_prot));
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_SUCCESS && cnt == 1u);

    // Partial batch error with valid outputs commits cmd 1 and stops at failing cmd 2.
    len = append_create(map1, 0u, 41u, MIL_TYPE_INTERACTION);
    len = append_capture(map1, len, 41u, 2u, ptr1, ts1);
    len = append_capture(map1, len, 41u, 0u, ptr1, ts1);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_INVALID_PARAMETER && cnt == 2u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       41u, 0u, ptr1, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);

    // ReleaseAllResources clears 0x57 interactions; recreating id 10 succeeds.
    BYTE pending = 0x5Au;
    CHECK(pNtDCompositionReleaseAllResources(cid1, &pending) == STATUS_SUCCESS && pending == 0u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_INVALID_PARAMETER && cnt == 1u);
    len = append_create(map1, 0u, 10u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, len, &cnt, &del)
          == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);

    // 7. Shutdown & reconnect clearing:
    //    (a) Destroying app channel ch2 clears my_pid pointer entries (CApplicationChannel::Shutdown).
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid2, map2,
                       11u, 0u, ptr1, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    CHECK(pNtDCompositionDestroyChannel(ch2) == STATUS_SUCCESS);
    ch2 = NULL;
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid2, 0u, &cnt, &del) == STATUS_ACCESS_DENIED);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 1u, ptr2, ts2, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    // Re-granting under live conn1 restores capture on ch1.
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_SUCCESS);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);

    //    (b) NtDCompositionDestroyConnection clears ownership and re-enables pre-gate;
    //        reconnecting creates a clean peer where old ownership is absent and stale ch1 stays denied.
    CHECK(pNtDCompositionDestroyConnection(conn1) == STATUS_SUCCESS);
    conn1 = NULL;
    SetLastError(0x66807777u);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_ACCESS_DENIED);
    CHECK(pNtDCompositionUpdatePointerCapture(0u, ptr1) == STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x66807777u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    HANDLE conn2 = NULL;
    CHECK(pNtDCompositionCreateConnection(TRUE, conn_ev, &conn2) == STATUS_SUCCESS && conn2 != NULL);
    HANDLE ch3 = NULL;
    SIZE_T sz3 = PAGE_STRIDE;
    void *map3 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch3, &sz3, &map3) == STATUS_SUCCESS && ch3 != NULL);
    const ULONG cid3 = (ULONG)(ULONG_PTR)ch3;
    len = append_create(map3, 0u, 10u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid3, len, &cnt, &del)
          == STATUS_SUCCESS && cnt == 1u);

    // Reconnected peer starts with cleared ownership.
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid3, map3,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid3, map3,
                       10u, 1u, ptr1, ts2, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    // Granting on conn2 authorizes fresh ch3 (both types) while retired ch1 remains denied.
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_SUCCESS);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid3, map3,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid3, map3,
                       10u, 1u, ptr1, ts2, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid1, map1,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    //    (c) Duplicated connection handle keeps peer live until final CloseHandle clears ownership.
    HANDLE conn2_dup = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), conn2, GetCurrentProcess(), &conn2_dup,
                          0u, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(conn2_dup != NULL);
    CHECK(CloseHandle(conn2));
    conn2 = NULL;
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr2) == STATUS_SUCCESS);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid3, map3,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid3, map3,
                       10u, 1u, ptr2, ts2, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);

    CHECK(CloseHandle(conn2_dup));
    conn2_dup = NULL;
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr1) == STATUS_ACCESS_DENIED);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid3, map3,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);

    // Final reconnect confirms cleared ownership, then fresh grant succeeds for both types.
    HANDLE conn3 = NULL;
    CHECK(pNtDCompositionCreateConnection(TRUE, conn_ev, &conn3) == STATUS_SUCCESS && conn3 != NULL);
    HANDLE ch4 = NULL;
    SIZE_T sz4 = PAGE_STRIDE;
    void *map4 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch4, &sz4, &map4) == STATUS_SUCCESS && ch4 != NULL);
    const ULONG cid4 = (ULONG)(ULONG_PTR)ch4;
    len = append_create(map4, 0u, 10u, MIL_TYPE_INTERACTION);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid4, len, &cnt, &del)
          == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid4, map4,
                       10u, 0u, ptr1, ts1, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid4, map4,
                       10u, 1u, ptr2, ts2, &cnt, &del) == STATUS_ACCESS_DENIED && cnt == 1u);
    CHECK(pNtDCompositionUpdatePointerCapture(my_pid, ptr2) == STATUS_SUCCESS);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid4, map4,
                       10u, 0u, ptr2, ts1, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);
    CHECK(run_capture1(pNtDCompositionProcessChannelBatchBuffer, cid4, map4,
                       10u, 1u, ptr2, ts2, &cnt, &del) == STATUS_SUCCESS && cnt == 1u);

    // Cleanup.
    CHECK(pNtDCompositionDestroyChannel(ch4) == STATUS_SUCCESS);
    CHECK(pNtDCompositionDestroyChannel(ch3) == STATUS_SUCCESS);
    CHECK(pNtDCompositionDestroyChannel(ch1) == STATUS_SUCCESS);
    CHECK(pNtDCompositionDestroyChannel(ch_pre) == STATUS_SUCCESS);
    CHECK(pNtDCompositionDestroyConnection(conn3) == STATUS_SUCCESS);
    CHECK(CloseHandle(sec1));
    CHECK(CloseHandle(conn_ev));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));

    puts("PASS zero_capture668");
    return 0;
}
