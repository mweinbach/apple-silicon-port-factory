// Dynamic Win64 guest verification for dcomp.dll ordinal-only #1040
// (DCompositionCreateSharedVisualHandle, crates/win32-rt/src/misc/dcomp/effect463.rs):
// - Retail Win10 10.0.18362.1 (RVA 0x93e40), 10.0.19041.1023 (RVA 0xab320),
//   10.0.19041.7811 (RVA 0xaa8a0, matching guest OS_BUILD 19045), and Win11
//   10.0.22000.1042 (RVA 0x820b0): 1-arg NTSTATUS thunk to
//   win32u.dll!NtDCompositionCreateSharedResourceHandle(MIL_RESOURCE_TYPE_VISUAL, out_handle).
// - Verifies negative pointer/guard-page/read-only validation, LastError preservation,
//   odd +1-aligned output copyout with guard sentinels, and live Win32u shared visual
//   channel lease, hierarchy, re-export, deletion-tag, and duplication interoperability.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS           ((NTSTATUS)0x00000000L)
#define NT_STATUS_INVALID_HANDLE    ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED     ((NTSTATUS)0xC0000022L)

#define CMD_CREATE_RESOURCE         2u
#define CMD_OPEN_SHARED_RESOURCE    3u
#define CMD_RELEASE_RESOURCE        4u
#define CMD_OPEN_SHARED_HANDLE      9u
#define CMD_SET_DELETED_TAG         19u
#define CMD_ADD_VISUAL_CHILD        20u
#define CMD_REMOVE_VISUAL_CHILD     23u

#define MIL_TYPE_REGION_GEOMETRY    0x80u
#define MIL_TYPE_VISUAL             0xB5u

typedef NTSTATUS (WINAPI *PFN_DcompOrd1040)(HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(ULONG, ULONG, ULONG *, BYTE *);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionDuplicateHandleToProcess)(HANDLE, LONG, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionGetDeletedResources)(ULONG, ULONG, uint64_t *, ULONG *);

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static HANDLE rd_handle(const uint8_t *p) {
    uintptr_t v = 0;
    memcpy(&v, p, sizeof(v));
    return (HANDLE)v;
}

static NTSTATUS run_batch(
    PFN_NtDCompositionProcessChannelBatchBuffer pBatch,
    ULONG ch_id,
    void *map,
    const uint32_t *words,
    size_t count,
    ULONG *out_proc,
    BYTE *out_del
) {
    uint8_t *dst = (uint8_t *)map;
    for (size_t i = 0; i < count; ++i) {
        wr_u32(dst + i * 4u, words[i]);
    }
    ULONG proc = 0u;
    BYTE del = 0u;
    NTSTATUS st = pBatch(ch_id, (ULONG)(count * 4u), &proc, &del);
    if (out_proc) *out_proc = proc;
    if (out_del) *out_del = del;
    return st;
}

int main(void) {
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    HMODULE w32u  = LoadLibraryW(L"win32u.dll");
    CHECK(dcomp != NULL && w32u != NULL);

    PFN_DcompOrd1040 p1040 =
        (PFN_DcompOrd1040)(void *)GetProcAddress(dcomp, MAKEINTRESOURCEA(1040));
    CHECK(p1040 != NULL);
    CHECK(GetProcAddress(dcomp, "DCompositionCreateSharedVisualHandle") == NULL);
    CHECK(GetProcAddress(dcomp, "dcomp_ord_1040") == NULL);

    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_NtDCompositionProcessChannelBatchBuffer);
    BIND(w32u, NtDCompositionDuplicateHandleToProcess, PFN_NtDCompositionDuplicateHandleToProcess);
    BIND(w32u, NtDCompositionGetDeletedResources, PFN_NtDCompositionGetDeletedResources);

    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *ro = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old_prot = 0;
    CHECK(pair != NULL && ro != NULL);
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // 1. Negative pointer/copyout validation & LastError preservation.
    const DWORD sentinel_err = 0x46301040u;
    SetLastError(sentinel_err);
    CHECK(p1040(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1040((HANDLE *)(void *)(pair + PAGE_STRIDE)) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1040((HANDLE *)(void *)(pair + PAGE_STRIDE - 4u)) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1040((HANDLE *)(void *)ro) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == sentinel_err);

    // 2. Positive odd-aligned creation with guard sentinels + distinct handles.
    uint8_t unaligned[sizeof(HANDLE) + 2];
    memset(unaligned, 0x5Au, sizeof(unaligned));
    CHECK(p1040((HANDLE *)(void *)(unaligned + 1)) == NT_STATUS_SUCCESS);
    CHECK(unaligned[0] == 0x5Au && unaligned[sizeof(unaligned) - 1] == 0x5Au);
    HANDLE h_vis = rd_handle(unaligned + 1);
    CHECK(h_vis != NULL);

    HANDLE h_vis2 = NULL;
    CHECK(p1040(&h_vis2) == NT_STATUS_SUCCESS && h_vis2 != NULL && h_vis2 != h_vis);
    CHECK(CloseHandle(h_vis2));
    CHECK(GetLastError() == sentinel_err);

    // 3. Win32u composition handle duplication (CompositionObjectType 1).
    LONG pid = (LONG)GetCurrentProcessId();
    HANDLE h_dup = NULL;
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_vis, pid ^ 1, &h_dup) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_vis, pid, &h_dup) == NT_STATUS_SUCCESS);
    CHECK(h_dup != NULL && h_dup != h_vis);

    // 4. Channel batch open, single-writer/single-reader leases, hierarchy, re-export, handoff.
    HANDLE ch1_h = NULL, ch2_h = NULL, ch3_h = NULL;
    SIZE_T sz1 = 0x4000u, sz2 = 0x4000u, sz3 = 0x4000u;
    void *map1 = NULL, *map2 = NULL, *map3 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch1_h, &sz1, &map1) == NT_STATUS_SUCCESS);
    CHECK(pNtDCompositionCreateChannel(&ch2_h, &sz2, &map2) == NT_STATUS_SUCCESS);
    CHECK(pNtDCompositionCreateChannel(&ch3_h, &sz3, &map3) == NT_STATUS_SUCCESS);
    ULONG ch1 = (ULONG)(uintptr_t)ch1_h;
    ULONG ch2 = (ULONG)(uintptr_t)ch2_h;
    ULONG ch3 = (ULONG)(uintptr_t)ch3_h;

    uint32_t vis_lo = (uint32_t)(uintptr_t)h_vis;
    uint32_t vis_hi = (uint32_t)((uintptr_t)h_vis >> 32);
    uint32_t dup_lo = (uint32_t)(uintptr_t)h_dup;
    uint32_t dup_hi = (uint32_t)((uintptr_t)h_dup >> 32);

    // Wrong resource type rejected.
    {
        const uint32_t w[] = {
            CMD_OPEN_SHARED_RESOURCE, 1u, vis_lo, vis_hi, MIL_TYPE_REGION_GEOMETRY, 1u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w, 6u, NULL, NULL)
              == NT_STATUS_INVALID_PARAMETER);
    }
    // Exclusive writer lease on ch1; concurrent writer on ch2 denied.
    {
        const uint32_t w[] = {
            CMD_OPEN_SHARED_RESOURCE, 1u, vis_lo, vis_hi, MIL_TYPE_VISUAL, 1u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w, 6u, NULL, NULL)
              == NT_STATUS_SUCCESS);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w, 6u, NULL, NULL)
              == NT_STATUS_ACCESS_DENIED);
    }
    // Host visual participates in visual tree hierarchy commands.
    {
        const uint32_t w[] = {
            CMD_CREATE_RESOURCE, 2u, MIL_TYPE_VISUAL, 0u,
            CMD_ADD_VISUAL_CHILD, 1u, 2u, 1u, 0u,
            CMD_REMOVE_VISUAL_CHILD, 1u, 2u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w, 12u, NULL, NULL)
              == NT_STATUS_SUCCESS);
    }
    // Exclusive single reader on ch2; concurrent reader on ch3 denied.
    {
        const uint32_t w[] = {
            CMD_OPEN_SHARED_RESOURCE, 2u, dup_lo, dup_hi, MIL_TYPE_VISUAL, 0u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w, 6u, NULL, NULL)
              == NT_STATUS_SUCCESS);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch3, map3, w, 6u, NULL, NULL)
              == NT_STATUS_ACCESS_DENIED);
    }
    // Re-export handle via cmd 9.
    HANDLE h_re = NULL;
    {
        const uint32_t w[] = {CMD_OPEN_SHARED_HANDLE, 1u, 0u, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w, 4u, NULL, NULL)
              == NT_STATUS_SUCCESS);
        h_re = rd_handle((const uint8_t *)map1 + 8u);
        CHECK(h_re != NULL && h_re != h_vis && h_re != h_dup);
    }
    // Release ch1 writer + ch2 reader; verify deletion tag and lease handoff to ch3.
    {
        const uint64_t tag = 0x46301040DEADBEEFULL;
        const uint32_t w_rel1[] = {
            CMD_SET_DELETED_TAG, 1u, (uint32_t)tag, (uint32_t)(tag >> 32),
            CMD_RELEASE_RESOURCE, 1u
        };
        BYTE has_del = 0u;
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_rel1, 6u, NULL, &has_del)
              == NT_STATUS_SUCCESS);
        CHECK(has_del == 1u);

        uint64_t tags[2] = {0, 0};
        ULONG got = 0u;
        CHECK(pNtDCompositionGetDeletedResources(ch1, 2u, tags, &got) == NT_STATUS_SUCCESS);
        CHECK(got == 1u && tags[0] == tag);

        const uint32_t w_rel2[] = {CMD_RELEASE_RESOURCE, 2u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_rel2, 2u, NULL, NULL)
              == NT_STATUS_SUCCESS);

        uint32_t re_lo = (uint32_t)(uintptr_t)h_re;
        uint32_t re_hi = (uint32_t)((uintptr_t)h_re >> 32);
        const uint32_t w_reacq[] = {
            CMD_OPEN_SHARED_RESOURCE, 10u, re_lo, re_hi, MIL_TYPE_VISUAL, 1u,
            CMD_OPEN_SHARED_RESOURCE, 11u, re_lo, re_hi, MIL_TYPE_VISUAL, 0u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch3, map3, w_reacq, 12u, NULL, NULL)
              == NT_STATUS_SUCCESS);
    }

    CHECK(pNtDCompositionDestroyChannel(ch3_h) == NT_STATUS_SUCCESS);
    CHECK(pNtDCompositionDestroyChannel(ch2_h) == NT_STATUS_SUCCESS);
    CHECK(pNtDCompositionDestroyChannel(ch1_h) == NT_STATUS_SUCCESS);
    CHECK(CloseHandle(h_re));
    CHECK(CloseHandle(h_dup));
    CHECK(CloseHandle(h_vis));

    HANDLE h_dead = NULL;
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_vis, pid, &h_dead) == NT_STATUS_INVALID_HANDLE);

    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(w32u));
    CHECK(FreeLibrary(dcomp));

    puts("PASS zero_effect463");
    return 0;
}
