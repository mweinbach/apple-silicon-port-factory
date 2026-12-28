// Verified Win64 dynamic guest test for win32u.dll DirectComposition batch
// synchronization syscall (`NtDCompositionSynchronize`, win32u/cross124.rs):
// - exact 2-arg Win64 ABI `(ULONG channel, ULONGLONG *out_sync_id) -> NTSTATUS`
// - channel validation precedence (invalid/zero/destroyed -> STATUS_ACCESS_DENIED)
// - NULL output -> STATUS_INVALID_PARAMETER without locking pending batch
// - guard-page (0x4000 stride) straddle, PAGE_NOACCESS, PAGE_READONLY, wraparound
//   -> STATUS_ACCESS_VIOLATION without mutating outputs or locking pending batch
// - odd-aligned (+1 byte) copyout & exact end-of-page boundary copyout
// - duplicate-before-commit rejection (STATUS_ACCESS_DENIED), ReleaseAllResources
//   preservation, per-channel CommitChannel batch advancement, multi-channel
//   monotonic non-zero 64-bit sync IDs, DestroyChannel retirement, and
//   multi-threaded concurrent synchronization mutual exclusion.
//
// NtDCompositionAddCrossDeviceVisualChild and NtDCompositionRemoveCrossDeviceVisualChild
// are intentionally left unresolved because NtDCompositionProcessChannelBatchBuffer
// (the sole retail Win32k producer of channel CVisualMarshaler resource handles)
// is not yet implemented.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define STATUS_SUCCESS_VAL           ((LONG)0x00000000L)
#define STATUS_ACCESS_VIOLATION_VAL  ((LONG)0xC0000005L)
#define STATUS_INVALID_PARAMETER_VAL ((LONG)0xC000000DL)
#define STATUS_ACCESS_DENIED_VAL     ((LONG)0xC0000022L)

typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionCommitChannel)(HANDLE, ULONG *, BYTE *, BYTE, HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionGetBatchId)(ULONG, ULONG, ULONG *);
typedef LONG (WINAPI *PFN_NtDCompositionReleaseAllResources)(ULONG, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateAndBindSharedSection)(ULONG, ULONG, SIZE_T, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionSetChannelConnectionId)(ULONG, BOOL, uint64_t);
typedef LONG (WINAPI *PFN_NtDCompositionCreateConnection)(BOOL, void *, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyConnection)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionSynchronize)(ULONG, uint64_t *);

static uint64_t rd_u64(const uint8_t *p) {
    uint64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u64(uint8_t *p, uint64_t v) {
    memcpy(p, &v, sizeof(v));
}

typedef struct {
    PFN_NtDCompositionSynchronize fn;
    HANDLE start_event;
    ULONG channel_id;
    LONG status;
    uint64_t out_id;
    uint64_t sentinel;
} RaceCtx;

static DWORD WINAPI race_sync_worker(LPVOID param) {
    RaceCtx *ctx = (RaceCtx *)param;
    ctx->out_id = ctx->sentinel;
    if (WaitForSingleObject(ctx->start_event, 5000) != WAIT_OBJECT_0) {
        ctx->status = (LONG)0xC0000001L;
        return 1;
    }
    ctx->status = ctx->fn(ctx->channel_id, &ctx->out_id);
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(w32u != NULL);

    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionCommitChannel, PFN_NtDCompositionCommitChannel);
    BIND(w32u, NtDCompositionGetBatchId, PFN_NtDCompositionGetBatchId);
    BIND(w32u, NtDCompositionReleaseAllResources, PFN_NtDCompositionReleaseAllResources);
    BIND(w32u, NtDCompositionCreateAndBindSharedSection, PFN_NtDCompositionCreateAndBindSharedSection);
    BIND(w32u, NtDCompositionSetChannelConnectionId, PFN_NtDCompositionSetChannelConnectionId);
    BIND(w32u, NtDCompositionCreateConnection, PFN_NtDCompositionCreateConnection);
    BIND(w32u, NtDCompositionDestroyConnection, PFN_NtDCompositionDestroyConnection);
    BIND(w32u, NtDCompositionSynchronize, PFN_NtDCompositionSynchronize);
    CHECK(pNtDCompositionSynchronize(0u, NULL) == STATUS_ACCESS_DENIED_VAL);

    // 1. Allocate two isolated live composition channels and guard-page fixtures.
    HANDLE ch1 = NULL, ch2 = NULL;
    SIZE_T sz1 = 0x1000, sz2 = 0x1000;
    void *map1 = NULL, *map2 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch1, &sz1, &map1) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateChannel(&ch2, &sz2, &map2) == STATUS_SUCCESS_VAL);
    CHECK(ch1 != NULL && ch2 != NULL && ch1 != ch2 && map1 != NULL && map2 != NULL);
    ULONG cid1 = (ULONG)(ULONG_PTR)ch1;
    ULONG cid2 = (ULONG)(ULONG_PTR)ch2;

    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    const uint64_t sentinel = 0xDEADBEEFCAFEBABEULL;
    wr_u64(ro_page, sentinel);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Odd-aligned (+1 byte) buffer with surrounding 0xAA guard bytes.
    uint8_t odd_buf[10];
    memset(odd_buf, 0xAA, sizeof(odd_buf));
    wr_u64(odd_buf + 1, sentinel);

    // 2. Negative checks & error precedence (preserving GetLastError).
    SetLastError(0x1240BEEFu);

    CHECK(pNtDCompositionSynchronize(0u, (uint64_t *)(odd_buf + 1)) == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionSynchronize(0u, NULL) == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionSynchronize(0u, (uint64_t *)(uintptr_t)0x10u) == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionSynchronize(cid1 ^ 0x7FFFu, (uint64_t *)(odd_buf + 1))
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionSynchronize(cid1 ^ 0x7FFFu, NULL) == STATUS_ACCESS_DENIED_VAL);
    CHECK(rd_u64(odd_buf + 1) == sentinel);
    CHECK(odd_buf[0] == 0xAA && odd_buf[9] == 0xAA);

    // Live unsynchronized channel with NULL output -> STATUS_INVALID_PARAMETER.
    CHECK(pNtDCompositionSynchronize(cid1, NULL) == STATUS_INVALID_PARAMETER_VAL);

    // Guard pages (0x4000 stride), straddling RW->NOACCESS, PAGE_READONLY, wraparound.
    memset(pair + PAGE_STRIDE - 4u, 0x5C, 4u);
    CHECK(pNtDCompositionSynchronize(cid1, (uint64_t *)(pair + PAGE_STRIDE))
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionSynchronize(cid1, (uint64_t *)(pair + PAGE_STRIDE - 4u))
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionSynchronize(cid1, (uint64_t *)(pair + PAGE_STRIDE - 1u))
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pair[PAGE_STRIDE - 4u] == 0x5C && pair[PAGE_STRIDE - 3u] == 0x5C
          && pair[PAGE_STRIDE - 2u] == 0x5C && pair[PAGE_STRIDE - 1u] == 0x5C);

    CHECK(pNtDCompositionSynchronize(cid1, (uint64_t *)ro_page) == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(rd_u64(ro_page) == sentinel);

    CHECK(pNtDCompositionSynchronize(cid1, (uint64_t *)(uintptr_t)0xFFFFFFFFFFFFFFFCULL)
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(GetLastError() == 0x1240BEEFu);

    // 3. Genuine positive on odd-aligned (+1) output + duplicate rejection before commit.
    CHECK(pNtDCompositionSynchronize(cid1, (uint64_t *)(odd_buf + 1)) == STATUS_SUCCESS_VAL);
    uint64_t id1 = rd_u64(odd_buf + 1);
    CHECK(id1 != 0u);
    CHECK(odd_buf[0] == 0xAA && odd_buf[9] == 0xAA);
    CHECK(GetLastError() == 0x1240BEEFu);

    // Second call on same channel before CommitChannel returns STATUS_ACCESS_DENIED.
    uint64_t dup_out = 0x1122334455667788ULL;
    CHECK(pNtDCompositionSynchronize(cid1, &dup_out) == STATUS_ACCESS_DENIED_VAL);
    CHECK(dup_out == 0x1122334455667788ULL);
    CHECK(pNtDCompositionSynchronize(cid1, NULL) == STATUS_ACCESS_DENIED_VAL);
    CHECK(GetLastError() == 0x1240BEEFu);

    // 4. ReleaseAllResources, connection lifecycle, and connection IDs preserve pending sync.
    HANDLE sec = NULL;
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid1, 1u, 0x1000u, &sec) == STATUS_SUCCESS_VAL);
    CHECK(sec != NULL);
    BYTE pending = 0x5A;
    CHECK(pNtDCompositionReleaseAllResources(cid1, &pending) == STATUS_SUCCESS_VAL);
    CHECK(pending == 0u);
    CHECK(CloseHandle(sec));
    CHECK(pNtDCompositionSynchronize(cid1, &dup_out) == STATUS_ACCESS_DENIED_VAL);

    CHECK(pNtDCompositionSetChannelConnectionId(cid1, FALSE, 0x12400001ULL) == STATUS_SUCCESS_VAL);
    HANDLE conn = NULL;
    CHECK(pNtDCompositionCreateConnection(FALSE, NULL, &conn) == STATUS_SUCCESS_VAL && conn != NULL);

    // 5. Independent channel 2 gets strictly greater non-zero sync ID.
    SetLastError(0x1240CAFEu);
    uint64_t id2 = 0;
    CHECK(pNtDCompositionSynchronize(cid2, &id2) == STATUS_SUCCESS_VAL);
    CHECK(id2 > id1);
    CHECK(pNtDCompositionSynchronize(cid2, &dup_out) == STATUS_ACCESS_DENIED_VAL);
    CHECK(GetLastError() == 0x1240CAFEu);

    // 6. Commit ch1 advances batch -> ch1 can synchronize again (at exact RW page end).
    ULONG b1 = 0;
    BYTE in_sync = 1;
    CHECK(pNtDCompositionCommitChannel(ch1, &b1, &in_sync, 0, NULL) == STATUS_SUCCESS_VAL);
    CHECK(b1 == 1u && in_sync == 0u);
    ULONG queried_b1 = 0;
    CHECK(pNtDCompositionGetBatchId(cid1, 2u, &queried_b1) == STATUS_SUCCESS_VAL && queried_b1 == 1u);

    uint8_t *edge_ptr = pair + PAGE_STRIDE - 8u;
    wr_u64(edge_ptr, 0u);
    CHECK(pNtDCompositionSynchronize(cid1, (uint64_t *)edge_ptr) == STATUS_SUCCESS_VAL);
    uint64_t id3 = rd_u64(edge_ptr);
    CHECK(id3 > id2);
    // ch2 is still uncommitted and synchronized.
    CHECK(pNtDCompositionSynchronize(cid2, &dup_out) == STATUS_ACCESS_DENIED_VAL);

    CHECK(pNtDCompositionDestroyConnection(conn) == STATUS_SUCCESS_VAL);

    // 7. Destroy ch1 retires ch1 while ch2 continues normally.
    CHECK(pNtDCompositionDestroyChannel(ch1) == STATUS_SUCCESS_VAL);
    ch1 = NULL;
    dup_out = sentinel;
    CHECK(pNtDCompositionSynchronize(cid1, &dup_out) == STATUS_ACCESS_DENIED_VAL);
    CHECK(dup_out == sentinel);

    ULONG b2 = 0;
    in_sync = 1;
    CHECK(pNtDCompositionCommitChannel(ch2, &b2, &in_sync, 0, NULL) == STATUS_SUCCESS_VAL);
    CHECK(b2 == 1u && in_sync == 0u);
    uint64_t id4 = 0;
    CHECK(pNtDCompositionSynchronize(cid2, &id4) == STATUS_SUCCESS_VAL);
    CHECK(id4 > id3);

    // Commit ch2 again so ch2 is unsynchronized for the concurrent race test.
    CHECK(pNtDCompositionCommitChannel(ch2, &b2, &in_sync, 0, NULL) == STATUS_SUCCESS_VAL);
    CHECK(b2 == 2u);

    // 8. Concurrent 4-thread race on ch2: exactly 1 winner, 3 STATUS_ACCESS_DENIED.
    HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(start_ev != NULL);
    RaceCtx ctx[4];
    HANDLE threads[4];
    for (int i = 0; i < 4; ++i) {
        ctx[i].fn = pNtDCompositionSynchronize;
        ctx[i].start_event = start_ev;
        ctx[i].channel_id = cid2;
        ctx[i].status = (LONG)0xC0000001L;
        ctx[i].sentinel = 0xABCD000000000000ULL | (uint64_t)(i + 1);
        ctx[i].out_id = ctx[i].sentinel;
        threads[i] = CreateThread(NULL, 0, race_sync_worker, &ctx[i], 0, NULL);
        CHECK(threads[i] != NULL);
    }
    CHECK(SetEvent(start_ev));
    CHECK(WaitForMultipleObjects(4u, threads, TRUE, 5000u) == WAIT_OBJECT_0);
    int winners = 0;
    int denied = 0;
    uint64_t id5 = 0;
    for (int i = 0; i < 4; ++i) {
        CHECK(CloseHandle(threads[i]));
        if (ctx[i].status == STATUS_SUCCESS_VAL) {
            winners++;
            id5 = ctx[i].out_id;
            CHECK(id5 > id4);
        } else {
            CHECK(ctx[i].status == STATUS_ACCESS_DENIED_VAL);
            CHECK(ctx[i].out_id == ctx[i].sentinel);
            denied++;
        }
    }
    CHECK(winners == 1 && denied == 3);
    CHECK(CloseHandle(start_ev));

    // 9. Clean up ch2 and memory fixtures.
    CHECK(pNtDCompositionDestroyChannel(ch2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionSynchronize(cid2, &dup_out) == STATUS_ACCESS_DENIED_VAL);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    puts("PASS zero_cross124");
    return 0;
}
