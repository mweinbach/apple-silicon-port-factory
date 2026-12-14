// Verified Win64 dynamic guest test for win32u.dll DirectComposition batch
// command parsing and cross-channel visual child syscalls (win32u/batch132.rs):
// - NtDCompositionProcessChannelBatchBuffer (Win11 26100.863 ord 44, RVA 0x38b0,
//   syscall 0x1132; win32kbase.sys 0x5f320 -> ProcessCommandBufferIterator 0x5f560)
// - NtDCompositionAddCrossDeviceVisualChild (Win11 26100.863 ord 14, RVA 0x3510,
//   syscall 0x1115; win32kbase.sys 0x93970 -> AddCrossChannelVisualChild 0x933f0)
// - NtDCompositionRemoveCrossDeviceVisualChild (Win11 26100.863 ord 48, RVA 0x3930,
//   syscall 0x1136; win32kbase.sys 0x93a70 -> RemoveCrossChannelVisualChild 0x93a88)
//
// Exercises:
// - scoped first-probe check before any other new API calls
// - mapped live channel batch buffer parsing (Win11 26100.863 cmd 2 CreateResource
//   for TYPE_VISUAL 0xb5, cmd 4 ReleaseResource, cmd 20 AddVisualChild,
//   cmd 23 RemoveVisualChild / RemoveAllChildren)
// - odd-aligned (+1 byte) copyout, 0x4000 guard-page straddle, PAGE_NOACCESS,
//   PAGE_READONLY, wraparound, and atomic batch rollback on output copyout AV
// - mapped channel section PAGE_NOACCESS protection and recovery
// - shared-section resource-table collision & non-visual type rejection
//   (STATUS_INVALID_PARAMETER vs absent STATUS_ACCESS_DENIED)
// - cross-channel and same-channel attach/remove, local and cross-channel
//   reference visuals, duplicate/cycle rejection, wrong-parent preservation,
//   host-visual rollback on parent failure, connection-binding mismatch across
//   NtDCompositionCreateConnection lifecycles, teardown via ReleaseResource /
//   ReleaseAllResources / DestroyChannel, and concurrent 4-thread race safety.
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
#define STATUS_NOT_SUPPORTED_VAL     ((LONG)0xC00000BBL)

// Windows 11 10.0.26100.863 win32kbase.sys batch command IDs & visual type ID.
#define CMD_CREATE_RESOURCE          2u
#define CMD_RELEASE_RESOURCE         4u
#define CMD_ADD_VISUAL_CHILD         20u
#define CMD_REMOVE_VISUAL_CHILD      23u
#define MAX_BATCH_CMD_ID             0x17u
#define MIL_RESOURCE_TYPE_VISUAL     0xB5u
#define MAX_MIL_RESOURCE_TYPE        0xBEu

typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionReleaseAllResources)(ULONG, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateAndBindSharedSection)(ULONG, ULONG, SIZE_T, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateConnection)(BOOL, void *, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyConnection)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(ULONG, ULONG, ULONG *, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionAddCrossDeviceVisualChild)(ULONG, ULONG, ULONG, ULONG, BOOL, ULONG, ULONG);
typedef LONG (WINAPI *PFN_NtDCompositionRemoveCrossDeviceVisualChild)(ULONG, ULONG, ULONG, ULONG);

static uint32_t rd_u32(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static ULONG write_words(void *map, const uint32_t *words, size_t count) {
    uint8_t *dst = (uint8_t *)map;
    for (size_t i = 0; i < count; ++i) {
        wr_u32(dst + i * 4u, words[i]);
    }
    return (ULONG)(count * 4u);
}

static void create_visual_checked(
    PFN_NtDCompositionProcessChannelBatchBuffer pProcess,
    ULONG cid,
    void *map,
    uint32_t handle
) {
    uint32_t cmd[4] = { CMD_CREATE_RESOURCE, handle, MIL_RESOURCE_TYPE_VISUAL, 0u };
    ULONG len = write_words(map, cmd, 4u);
    ULONG processed = 0u;
    BYTE deleted = 0xAAu;
    LONG st = pProcess(cid, len, &processed, &deleted);
    if (st != STATUS_SUCCESS_VAL || processed != 1u || deleted != 0u) {
        fprintf(stderr, "FAIL: create_visual_checked(%lu, %u) st=0x%08lx proc=%lu del=%u\n",
                (unsigned long)cid, handle, (unsigned long)st,
                (unsigned long)processed, (unsigned)deleted);
        ExitProcess(1);
    }
}

typedef struct {
    PFN_NtDCompositionAddCrossDeviceVisualChild fn;
    HANDLE start_event;
    ULONG parent_ch;
    ULONG parent_vis;
    ULONG child_ch;
    ULONG child_vis;
    LONG status;
} CrossRaceCtx;

static DWORD WINAPI cross_attach_worker(LPVOID param) {
    CrossRaceCtx *ctx = (CrossRaceCtx *)param;
    if (WaitForSingleObject(ctx->start_event, 5000u) != WAIT_OBJECT_0) {
        ctx->status = (LONG)0xC0000001L;
        return 1;
    }
    ctx->status = ctx->fn(
        ctx->parent_ch,
        ctx->parent_vis,
        ctx->child_ch,
        ctx->child_vis,
        TRUE,
        0u,
        0u
    );
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(w32u != NULL);

    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_NtDCompositionProcessChannelBatchBuffer);
    // First probe exercises a scoped new export immediately before other new APIs.
    CHECK(pNtDCompositionProcessChannelBatchBuffer(0u, 0u, NULL, NULL) == STATUS_ACCESS_DENIED_VAL);

    BIND(w32u, NtDCompositionAddCrossDeviceVisualChild, PFN_NtDCompositionAddCrossDeviceVisualChild);
    BIND(w32u, NtDCompositionRemoveCrossDeviceVisualChild, PFN_NtDCompositionRemoveCrossDeviceVisualChild);
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(0u, 0u, 0u, 0u, FALSE, 0u, 0u) == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(0u, 0u, 0u, 0u) == STATUS_ACCESS_DENIED_VAL);

    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionReleaseAllResources, PFN_NtDCompositionReleaseAllResources);
    BIND(w32u, NtDCompositionCreateAndBindSharedSection, PFN_NtDCompositionCreateAndBindSharedSection);
    BIND(w32u, NtDCompositionCreateConnection, PFN_NtDCompositionCreateConnection);
    BIND(w32u, NtDCompositionDestroyConnection, PFN_NtDCompositionDestroyConnection);

    // 1. Allocate live channels and guard-page memory fixtures.
    HANDLE ch1 = NULL, ch2 = NULL, ch3 = NULL;
    SIZE_T sz1 = PAGE_STRIDE, sz2 = PAGE_STRIDE, sz3 = PAGE_STRIDE;
    void *map1 = NULL, *map2 = NULL, *map3 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch1, &sz1, &map1) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateChannel(&ch2, &sz2, &map2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateChannel(&ch3, &sz3, &map3) == STATUS_SUCCESS_VAL);
    CHECK(ch1 != NULL && ch2 != NULL && ch3 != NULL);
    CHECK(map1 != NULL && map2 != NULL && map3 != NULL);
    CHECK(sz1 >= PAGE_STRIDE && sz2 >= PAGE_STRIDE && sz3 >= PAGE_STRIDE);

    ULONG cid1 = (ULONG)(ULONG_PTR)ch1;
    ULONG cid2 = (ULONG)(ULONG_PTR)ch2;
    ULONG cid3 = (ULONG)(ULONG_PTR)ch3;

    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    wr_u32(ro_page, 0xCAFEBABEu);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Odd-aligned (+1 byte) output buffers with surrounding guard bytes.
    uint8_t cnt_buf[6];
    uint8_t del_buf[3];
    memset(cnt_buf, 0xAA, sizeof(cnt_buf));
    memset(del_buf, 0xBB, sizeof(del_buf));
    ULONG *odd_cnt = (ULONG *)(cnt_buf + 1);
    BYTE *odd_del = (BYTE *)(del_buf + 1);

    // 2. NtDCompositionProcessChannelBatchBuffer negative, guard-page, and rollback checks.
    SetLastError(0x1320BEEFu);

    wr_u32(cnt_buf + 1, 0x11223344u);
    *odd_del = 0x55u;
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1 ^ 0x7FFFu, 0u, odd_cnt, odd_del)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(rd_u32(cnt_buf + 1) == 0u && *odd_del == 0u);
    CHECK(cnt_buf[0] == 0xAAu && cnt_buf[5] == 0xAAu);
    CHECK(del_buf[0] == 0xBBu && del_buf[2] == 0xBBu);

    // Oversized batch_buffer_size > channel.section_size -> STATUS_INVALID_PARAMETER.
    wr_u32(cnt_buf + 1, 0x7777u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, (ULONG)(sz1 + 4u), odd_cnt, odd_del)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(rd_u32(cnt_buf + 1) == 0u);

    // Valid CreateResource command with unwritable outputs -> STATUS_ACCESS_VIOLATION
    // and full rollback (visual 1 must NOT be leaked into ch1).
    uint32_t create_v1[4] = { CMD_CREATE_RESOURCE, 1u, MIL_RESOURCE_TYPE_VISUAL, 0u };
    ULONG create_v1_len = write_words(map1, create_v1, 4u);

    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, create_v1_len, NULL, odd_del)
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, create_v1_len, odd_cnt, NULL)
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(
              cid1, create_v1_len, (ULONG *)(pair + PAGE_STRIDE - 2u), odd_del)
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(
              cid1, create_v1_len, odd_cnt, (BYTE *)(pair + PAGE_STRIDE))
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, create_v1_len, (ULONG *)ro_page, odd_del)
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(rd_u32(ro_page) == 0xCAFEBABEu);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(
              cid1, create_v1_len, (ULONG *)(uintptr_t)0xFFFFFFFFFFFFFFFEULL, odd_del)
          == STATUS_ACCESS_VIOLATION_VAL);

    // Mapped batch section protected PAGE_NOACCESS -> STATUS_ACCESS_VIOLATION cleanly.
    CHECK(VirtualProtect(map1, sz1, PAGE_NOACCESS, &old_prot));
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, create_v1_len, odd_cnt, odd_del)
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(VirtualProtect(map1, sz1, PAGE_READWRITE, &old_prot));
    SetLastError(0x1320BEEFu);

    // Empty batch succeeds on odd-aligned outputs.
    wr_u32(cnt_buf + 1, 0x9999u);
    *odd_del = 0x77u;
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, 0u, odd_cnt, odd_del) == STATUS_SUCCESS_VAL);
    CHECK(rd_u32(cnt_buf + 1) == 0u && *odd_del == 0u);
    CHECK(cnt_buf[0] == 0xAAu && cnt_buf[5] == 0xAAu);
    CHECK(del_buf[0] == 0xBBu && del_buf[2] == 0xBBu);

    // Exact end-of-page writable boundary right before PAGE_NOACCESS succeeds (also proves rollback above!).
    ULONG *edge_cnt = (ULONG *)(pair + PAGE_STRIDE - 4u);
    BYTE *edge_del = (BYTE *)(pair + PAGE_STRIDE - 5u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, create_v1_len, edge_cnt, edge_del)
          == STATUS_SUCCESS_VAL);
    CHECK(rd_u32((uint8_t *)edge_cnt) == 1u && *edge_del == 0u);
    CHECK(GetLastError() == 0x1320BEEFu);

    // 3. Command validation: unsupported valid cmds, invalid cmd, bad types, shared!=0, truncation.
    ULONG cnt = 0u;
    BYTE del = 1u;

    uint32_t unsup_cmd[6] = { 0u, 0u, 0u, 0u, 0u, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, unsup_cmd, 6u), &cnt, &del)
          == STATUS_NOT_SUPPORTED_VAL);
    CHECK(cnt == 1u);

    uint32_t bad_cmd[2] = { MAX_BATCH_CMD_ID + 1u, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, bad_cmd, 2u), &cnt, &del)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(cnt == 1u);

    uint32_t bad_type0[4] = { CMD_CREATE_RESOURCE, 2u, 0u, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, bad_type0, 4u), &cnt, &del)
          == STATUS_INVALID_PARAMETER_VAL);
    uint32_t bad_type_hi[4] = { CMD_CREATE_RESOURCE, 2u, MAX_MIL_RESOURCE_TYPE + 1u, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, bad_type_hi, 4u), &cnt, &del)
          == STATUS_INVALID_PARAMETER_VAL);
    uint32_t unsup_type[4] = { CMD_CREATE_RESOURCE, 2u, 1u, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, unsup_type, 4u), &cnt, &del)
          == STATUS_NOT_SUPPORTED_VAL);
    uint32_t unsup_shared[4] = { CMD_CREATE_RESOURCE, 2u, MIL_RESOURCE_TYPE_VISUAL, 1u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, unsup_shared, 4u), &cnt, &del)
          == STATUS_NOT_SUPPORTED_VAL);
    uint32_t zero_handle[4] = { CMD_CREATE_RESOURCE, 0u, MIL_RESOURCE_TYPE_VISUAL, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, zero_handle, 4u), &cnt, &del)
          == STATUS_INVALID_PARAMETER_VAL);
    uint32_t trunc_cmd[3] = { CMD_CREATE_RESOURCE, 2u, MIL_RESOURCE_TYPE_VISUAL };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, trunc_cmd, 3u), &cnt, &del)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, 2u, &cnt, &del)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(cnt == 0u);

    // Partial batch: create visual 2 succeeds, then duplicate visual 1 fails -> ACCESS_DENIED, count == 2.
    uint32_t partial_batch[8] = {
        CMD_CREATE_RESOURCE, 2u, MIL_RESOURCE_TYPE_VISUAL, 0u,
        CMD_CREATE_RESOURCE, 1u, MIL_RESOURCE_TYPE_VISUAL, 0u
    };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, partial_batch, 8u), &cnt, &del)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(cnt == 2u);

    // Multi-command positive batch: create 3 & 4, add 2 under 1, add 3 below 2,
    // remove 2, release 4, recreate 4, release 4 again, then remove all children of 1.
    uint32_t multi_batch[29] = {
        CMD_CREATE_RESOURCE, 3u, MIL_RESOURCE_TYPE_VISUAL, 0u,
        CMD_CREATE_RESOURCE, 4u, MIL_RESOURCE_TYPE_VISUAL, 0u,
        CMD_ADD_VISUAL_CHILD, 1u, 2u, 1u, 0u,
        CMD_ADD_VISUAL_CHILD, 1u, 3u, 0u, 2u,
        CMD_REMOVE_VISUAL_CHILD, 1u, 2u,
        CMD_RELEASE_RESOURCE, 4u,
        CMD_CREATE_RESOURCE, 4u, MIL_RESOURCE_TYPE_VISUAL, 0u,
        CMD_RELEASE_RESOURCE, 4u
    };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, multi_batch, 29u), &cnt, &del)
          == STATUS_SUCCESS_VAL);
    CHECK(cnt == 8u && del == 0u);

    // Double-release of handle 4 fails with STATUS_ACCESS_DENIED.
    uint32_t rel4[2] = { CMD_RELEASE_RESOURCE, 4u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, rel4, 2u), &cnt, &del)
          == STATUS_ACCESS_DENIED_VAL);

    // RemoveAllChildren via CMD_REMOVE_VISUAL_CHILD(1, 0) clears child 3.
    uint32_t rem_all[3] = { CMD_REMOVE_VISUAL_CHILD, 1u, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, rem_all, 3u), &cnt, &del)
          == STATUS_SUCCESS_VAL);
    CHECK(cnt == 1u);

    // 4. Shared section resource-table collision & non-visual type distinction.
    HANDLE sec1 = NULL, sec2 = NULL;
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid1, 50u, 0x1000u, &sec1) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid2, 51u, 0x1000u, &sec2) == STATUS_SUCCESS_VAL);
    CHECK(sec1 != NULL && sec2 != NULL);

    // Occupied shared-section slot rejects visual creation with STATUS_ACCESS_DENIED.
    uint32_t dup_sec_vis[4] = { CMD_CREATE_RESOURCE, 50u, MIL_RESOURCE_TYPE_VISUAL, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, dup_sec_vis, 4u), &cnt, &del)
          == STATUS_ACCESS_DENIED_VAL);
    // Occupied visual slot rejects CreateAndBindSharedSection with STATUS_INVALID_PARAMETER.
    HANDLE dup_sec = NULL;
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid1, 1u, 0x1000u, &dup_sec)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(dup_sec == NULL);

    // Populate visuals on ch2 (10, 11, 12) and ch3 (20).
    create_visual_checked(pNtDCompositionProcessChannelBatchBuffer, cid2, map2, 10u);
    create_visual_checked(pNtDCompositionProcessChannelBatchBuffer, cid2, map2, 11u);
    create_visual_checked(pNtDCompositionProcessChannelBatchBuffer, cid2, map2, 12u);
    create_visual_checked(pNtDCompositionProcessChannelBatchBuffer, cid3, map3, 20u);

    // 5. Cross-device visual child negative precedence, rollback, and positive lifecycle.
    SetLastError(0x1320CAFEu);

    // Absent visual -> STATUS_ACCESS_DENIED; live non-visual shared section -> STATUS_INVALID_PARAMETER.
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 1u, cid2, 999u, TRUE, 0u, 0u)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 1u, cid2, 51u, TRUE, 0u, 0u)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 50u, cid2, 10u, TRUE, 0u, 0u)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 1u, cid2, 999u)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 1u, cid2, 51u)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 1u, cid2, 10u)
          == STATUS_INVALID_PARAMETER_VAL);

    // ReleaseResource on shared section 50 frees slot 50 so visual 50 can be created.
    uint32_t rel_and_make50[6] = {
        CMD_RELEASE_RESOURCE, 50u,
        CMD_CREATE_RESOURCE, 50u, MIL_RESOURCE_TYPE_VISUAL, 0u
    };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, rel_and_make50, 6u), &cnt, &del)
          == STATUS_SUCCESS_VAL);
    CHECK(cnt == 2u);

    // Rollback check: failing parent_visual (999) leaves ch2!12 free for a valid attach.
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 999u, cid2, 12u, TRUE, 0u, 0u)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 1u, cid2, 12u, TRUE, 0u, 0u)
          == STATUS_SUCCESS_VAL);

    // Same-channel attach (ch1!2 under ch1!1), cross-channel attach above local ref (ch2!10 above ch1!2),
    // and cross-channel attach below cross-channel ref (ch3!20 below ch2!10).
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 1u, cid1, 2u, TRUE, 0u, 0u)
          == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 1u, cid2, 10u, TRUE, 0u, 2u)
          == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 1u, cid3, 20u, FALSE, cid2, 10u)
          == STATUS_SUCCESS_VAL);

    // Duplicate attach, self-parenting, and cross-channel cycle are rejected.
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 3u, cid2, 10u, TRUE, 0u, 0u)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid2, 10u, cid1, 1u, TRUE, 0u, 0u)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 1u, cid1, 1u, TRUE, 0u, 0u)
          == STATUS_INVALID_PARAMETER_VAL);

    // Wrong-parent removal fails and preserves attachment under ch1!1.
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 3u, cid2, 10u)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 1u, cid2, 10u)
          == STATUS_SUCCESS_VAL);
    // Double remove fails; ch2!10 can now be re-attached to ch1!3.
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 1u, cid2, 10u)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid1, 3u, cid2, 10u, FALSE, 0u, 0u)
          == STATUS_SUCCESS_VAL);
    // Same-channel remove of ch1!2 succeeds.
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 1u, cid1, 2u)
          == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == 0x1320CAFEu);

    // 6. Connection-binding mismatch check across NtDCompositionCreateConnection lifecycles.
    HANDLE conn1 = NULL, conn2 = NULL;
    HANDLE ch_c1 = NULL, ch_c2a = NULL, ch_c2b = NULL;
    SIZE_T sz_c1 = 0x1000u, sz_c2a = 0x1000u, sz_c2b = 0x1000u;
    void *map_c1 = NULL, *map_c2a = NULL, *map_c2b = NULL;

    CHECK(pNtDCompositionCreateConnection(FALSE, NULL, &conn1) == STATUS_SUCCESS_VAL && conn1 != NULL);
    CHECK(pNtDCompositionCreateChannel(&ch_c1, &sz_c1, &map_c1) == STATUS_SUCCESS_VAL);
    ULONG cid_c1 = (ULONG)(ULONG_PTR)ch_c1;
    create_visual_checked(pNtDCompositionProcessChannelBatchBuffer, cid_c1, map_c1, 1u);
    CHECK(pNtDCompositionDestroyConnection(conn1) == STATUS_SUCCESS_VAL);

    CHECK(pNtDCompositionCreateConnection(FALSE, NULL, &conn2) == STATUS_SUCCESS_VAL && conn2 != NULL);
    CHECK(pNtDCompositionCreateChannel(&ch_c2a, &sz_c2a, &map_c2a) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateChannel(&ch_c2b, &sz_c2b, &map_c2b) == STATUS_SUCCESS_VAL);
    ULONG cid_c2a = (ULONG)(ULONG_PTR)ch_c2a;
    ULONG cid_c2b = (ULONG)(ULONG_PTR)ch_c2b;
    create_visual_checked(pNtDCompositionProcessChannelBatchBuffer, cid_c2a, map_c2a, 1u);
    create_visual_checked(pNtDCompositionProcessChannelBatchBuffer, cid_c2b, map_c2b, 1u);

    // Mismatched connections fail with STATUS_INVALID_PARAMETER and roll back child cleanly.
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid_c1, 1u, cid_c2a, 1u, TRUE, 0u, 0u)
          == STATUS_INVALID_PARAMETER_VAL);
    // Same-connection channels under conn2 succeed.
    CHECK(pNtDCompositionAddCrossDeviceVisualChild(cid_c2b, 1u, cid_c2a, 1u, TRUE, 0u, 0u)
          == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid_c1, 1u, cid_c2a, 1u)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid_c2b, 1u, cid_c2a, 1u)
          == STATUS_SUCCESS_VAL);

    CHECK(pNtDCompositionDestroyChannel(ch_c2b) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionDestroyChannel(ch_c2a) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionDestroyChannel(ch_c1) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionDestroyConnection(conn2) == STATUS_SUCCESS_VAL);

    // 7. Teardown via ReleaseResource, ReleaseAllResources, and DestroyChannel.
    uint32_t rel12[2] = { CMD_RELEASE_RESOURCE, 12u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid2, write_words(map2, rel12, 2u), &cnt, &del)
          == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 1u, cid2, 12u)
          == STATUS_ACCESS_DENIED_VAL);

    BYTE pending = 0x5Au;
    CHECK(pNtDCompositionReleaseAllResources(cid3, &pending) == STATUS_SUCCESS_VAL);
    CHECK(pending == 0u);
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 1u, cid3, 20u)
          == STATUS_ACCESS_DENIED_VAL);

    // 8. Concurrent 4-thread race on ch2!11: exactly 1 winner, 3 STATUS_INVALID_PARAMETER.
    HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(start_ev != NULL);
    CrossRaceCtx rctx[4];
    HANDLE threads[4];
    for (int i = 0; i < 4; ++i) {
        rctx[i].fn = pNtDCompositionAddCrossDeviceVisualChild;
        rctx[i].start_event = start_ev;
        rctx[i].parent_ch = cid1;
        rctx[i].parent_vis = 1u;
        rctx[i].child_ch = cid2;
        rctx[i].child_vis = 11u;
        rctx[i].status = (LONG)0xC0000001L;
        threads[i] = CreateThread(NULL, 0, cross_attach_worker, &rctx[i], 0, NULL);
        CHECK(threads[i] != NULL);
    }
    CHECK(SetEvent(start_ev));
    CHECK(WaitForMultipleObjects(4u, threads, TRUE, 5000u) == WAIT_OBJECT_0);
    int winners = 0;
    int rejected = 0;
    for (int i = 0; i < 4; ++i) {
        CHECK(CloseHandle(threads[i]));
        if (rctx[i].status == STATUS_SUCCESS_VAL) {
            winners++;
        } else {
            CHECK(rctx[i].status == STATUS_INVALID_PARAMETER_VAL);
            rejected++;
        }
    }
    CHECK(winners == 1 && rejected == 3);
    CHECK(CloseHandle(start_ev));
    CHECK(pNtDCompositionRemoveCrossDeviceVisualChild(cid1, 1u, cid2, 11u) == STATUS_SUCCESS_VAL);

    // 9. Clean up channels, sections, and memory fixtures.
    CHECK(pNtDCompositionDestroyChannel(ch2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid2, 0u, &cnt, &del) == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionDestroyChannel(ch3) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionDestroyChannel(ch1) == STATUS_SUCCESS_VAL);
    CHECK(CloseHandle(sec1));
    CHECK(CloseHandle(sec2));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));

    puts("PASS zero_batch132");
    return 0;
}
