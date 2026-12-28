// Verified Win64 dynamic guest test for win32u.dll!NtDCompositionGetDeletedResources
// (win32u/deleted278.rs) and its batch132.rs / dcomp52.rs deletion-notification producers:
// - NtDCompositionGetDeletedResources:
//   * win32kbase.sys 10.0.26100.863 RVA 0x5e5b0 (ch+0x210 FIFO ring, max 1..=8, SEH 0x5e72b -> 0xC000000D)
//   * win32kbase.sys 10.0.17763.802 RVA 0x3cd10 (ch+0x1d8 FIFO ring, max 1..=8, SEH 0x3ce1f -> 0xC000000D)
//   * dcomp.dll 10.0.17763.592 call sites 0x50983 / 0x50a2a (8-tag chunked drain loop)
//   * win32u.dll 26100 ord 34 RVA 0x3790 syscall 0x1129; 17763 ord 30 RVA 0x1650 syscall 0x1032
// - Producers:
//   * Win11 26100.863 batch cmd 19 SetResourceDeletedNotificationTag (0x608a4 -> 0x127598)
//   * Win11 26100.863 batch cmd 4 ReleaseResource (0x5fe64 -> 0x64b48 / 0x1276f8)
//   * NtDCompositionReleaseAllResources (0x5dbd0 -> 0xab0a0)
//
// Exercises:
// - scoped first-probe check before other new APIs
// - parameter validation precedence (max 0 / 9 / UINT32_MAX, NULL outputs -> STATUS_INVALID_PARAMETER)
// - invalid / zero / destroyed channel -> STATUS_ACCESS_DENIED before copyout probing
// - cmd 19 negative validation, FIFO drain in 8-tag chunks, zero-padding beyond count,
//   out_has_deleted_resources tracking, handle reuse, and channel isolation
// - 0x4000 guard-page straddles (including beyond actual count), PAGE_NOACCESS, PAGE_READONLY,
//   wraparound, exact end-of-page writable boundary, odd-aligned (+1) copyout, LastError preservation
// - shared-section cmd 19 + cmd 4 release, NtDCompositionReleaseAllResources ascending order
// - transactional batch rollback on copyout AV, bounded 4096-slot queue, and 4-thread concurrent drain.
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
#define STATUS_NO_MEMORY_VAL         ((LONG)0xC0000017L)
#define STATUS_ACCESS_DENIED_VAL     ((LONG)0xC0000022L)

#define CMD_CREATE_RESOURCE          2u
#define CMD_RELEASE_RESOURCE         4u
#define CMD_SET_DELETED_TAG          19u
#define MIL_RESOURCE_TYPE_VISUAL     0xB5u
#define MAX_DELETED_PER_CHANNEL      4096u

typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionReleaseAllResources)(ULONG, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateAndBindSharedSection)(ULONG, ULONG, SIZE_T, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(ULONG, ULONG, ULONG *, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionGetDeletedResources)(ULONG, ULONG, uint64_t *, ULONG *);

static uint32_t g_batch_words[256u * 10u];

static uint32_t rd_u32(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static uint64_t rd_u64(const uint8_t *p) {
    uint64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u64(uint8_t *p, uint64_t v) {
    memcpy(p, &v, sizeof(v));
}

static ULONG write_words(void *map, const uint32_t *words, size_t count) {
    uint8_t *dst = (uint8_t *)map;
    for (size_t i = 0; i < count; ++i) {
        wr_u32(dst + i * 4u, words[i]);
    }
    return (ULONG)(count * 4u);
}

static size_t append_create_visual(uint32_t *buf, size_t pos, uint32_t handle) {
    buf[pos++] = CMD_CREATE_RESOURCE;
    buf[pos++] = handle;
    buf[pos++] = MIL_RESOURCE_TYPE_VISUAL;
    buf[pos++] = 0u;
    return pos;
}

static size_t append_set_tag(uint32_t *buf, size_t pos, uint32_t handle, uint64_t tag) {
    buf[pos++] = CMD_SET_DELETED_TAG;
    buf[pos++] = handle;
    buf[pos++] = (uint32_t)(tag & 0xFFFFFFFFu);
    buf[pos++] = (uint32_t)(tag >> 32);
    return pos;
}

static size_t append_release(uint32_t *buf, size_t pos, uint32_t handle) {
    buf[pos++] = CMD_RELEASE_RESOURCE;
    buf[pos++] = handle;
    return pos;
}

typedef struct {
    PFN_NtDCompositionGetDeletedResources fn;
    HANDLE start_event;
    ULONG channel;
    uint64_t tags[64];
    size_t count;
    LONG fail_status;
} DrainWorkerCtx;

static DWORD WINAPI drain_worker(LPVOID param) {
    DrainWorkerCtx *ctx = (DrainWorkerCtx *)param;
    ctx->count = 0;
    ctx->fail_status = STATUS_SUCCESS_VAL;
    if (WaitForSingleObject(ctx->start_event, 5000u) != WAIT_OBJECT_0) {
        ctx->fail_status = (LONG)0xC0000001L;
        return 1;
    }
    for (;;) {
        uint64_t chunk[8];
        ULONG got = 0u;
        LONG st = ctx->fn(ctx->channel, 8u, chunk, &got);
        if (st != STATUS_SUCCESS_VAL) {
            ctx->fail_status = st;
            return 2;
        }
        if (got == 0u) {
            break;
        }
        if (got > 8u || ctx->count + got > 64u) {
            ctx->fail_status = STATUS_INVALID_PARAMETER_VAL;
            return 3;
        }
        for (ULONG i = 0; i < got; ++i) {
            ctx->tags[ctx->count++] = chunk[i];
        }
    }
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(w32u != NULL);
    CHECK(is_port_builtin(w32u));

    BIND(w32u, NtDCompositionGetDeletedResources, PFN_NtDCompositionGetDeletedResources);

    // 1. Scoped first probe: argument validation before channel lookup, then invalid channel.
    uint64_t tags[8];
    for (int i = 0; i < 8; ++i) {
        tags[i] = 0xDEADBEEFCAFEBABEULL;
    }
    ULONG out = 0x5555AAAAu;
    SetLastError(0x2780BEEFu);

    CHECK(pNtDCompositionGetDeletedResources(0u, 0u, tags, &out) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(0u, 9u, tags, &out) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(0u, 0xFFFFFFFFu, tags, &out) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(0u, 1u, NULL, &out) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(0u, 1u, tags, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(out == 0x5555AAAAu);
    for (int i = 0; i < 8; ++i) {
        CHECK(tags[i] == 0xDEADBEEFCAFEBABEULL);
    }
    CHECK(pNtDCompositionGetDeletedResources(
              0u, 1u, (uint64_t *)(uintptr_t)0x10u, (ULONG *)(uintptr_t)0x20u)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(GetLastError() == 0x2780BEEFu);

    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_NtDCompositionProcessChannelBatchBuffer);
    BIND(w32u, NtDCompositionReleaseAllResources, PFN_NtDCompositionReleaseAllResources);
    BIND(w32u, NtDCompositionCreateAndBindSharedSection, PFN_NtDCompositionCreateAndBindSharedSection);

    // 2. Allocate live channels and 0x4000-stride guard-page fixtures.
    HANDLE ch1 = NULL, ch2 = NULL;
    SIZE_T sz1 = PAGE_STRIDE, sz2 = PAGE_STRIDE;
    void *map1 = NULL, *map2 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch1, &sz1, &map1) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateChannel(&ch2, &sz2, &map2) == STATUS_SUCCESS_VAL);
    CHECK(ch1 != NULL && ch2 != NULL && map1 != NULL && map2 != NULL);
    CHECK(sz1 >= PAGE_STRIDE && sz2 >= PAGE_STRIDE);

    ULONG cid1 = (ULONG)(ULONG_PTR)ch1;
    ULONG cid2 = (ULONG)(ULONG_PTR)ch2;

    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    wr_u64(ro_page, 0x13572468AAAABBBBULL);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    SetLastError(0x2780CAFEu);

    // Unknown channel and live-channel bad arguments.
    CHECK(pNtDCompositionGetDeletedResources(cid1 ^ 0x7FFFu, 8u, tags, &out) == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 0u, tags, &out) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 9u, tags, &out) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 4u, NULL, &out) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 4u, tags, NULL) == STATUS_INVALID_PARAMETER_VAL);

    // Empty live channel zeroes tags[0..max] and leaves tags[max..8] untouched.
    CHECK(pNtDCompositionGetDeletedResources(cid1, 4u, tags, &out) == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == 0x2780CAFEu);
    CHECK(out == 0u);
    CHECK(tags[0] == 0ULL && tags[1] == 0ULL && tags[2] == 0ULL && tags[3] == 0ULL);
    CHECK(tags[4] == 0xDEADBEEFCAFEBABEULL && tags[7] == 0xDEADBEEFCAFEBABEULL);

    // 3. cmd 19 negative checks: truncation, zero/absent handle, tag == 0, duplicate tag.
    ULONG proc = 0u;
    BYTE has_del = 0xAAu;

    uint32_t trunc_tag[3] = { CMD_SET_DELETED_TAG, 1u, 0x1234u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, trunc_tag, 3u), &proc, &has_del)
          == STATUS_INVALID_PARAMETER_VAL);
    uint32_t zero_h_tag[4] = { CMD_SET_DELETED_TAG, 0u, 1u, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, zero_h_tag, 4u), &proc, &has_del)
          == STATUS_ACCESS_DENIED_VAL);
    uint32_t absent_tag[4] = { CMD_SET_DELETED_TAG, 99u, 1u, 0u };
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, absent_tag, 4u), &proc, &has_del)
          == STATUS_ACCESS_DENIED_VAL);

    size_t pos = append_create_visual(g_batch_words, 0u, 1u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc == 1u && has_del == 0u);

    // tag == 0 on live untagged visual -> STATUS_INVALID_PARAMETER.
    pos = append_set_tag(g_batch_words, 0u, 1u, 0ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_INVALID_PARAMETER_VAL);

    // First tag succeeds; duplicate tag (non-zero or zero) -> STATUS_ACCESS_DENIED.
    pos = append_set_tag(g_batch_words, 0u, 1u, 0xAAAA0001ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc == 1u && has_del == 0u);

    pos = append_set_tag(g_batch_words, 0u, 1u, 0xAAAA0002ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_ACCESS_DENIED_VAL);
    pos = append_set_tag(g_batch_words, 0u, 1u, 0ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_ACCESS_DENIED_VAL);

    // Untagged visual release leaves queue empty.
    pos = 0u;
    pos = append_create_visual(g_batch_words, pos, 2u);
    pos = append_release(g_batch_words, pos, 2u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc == 2u && has_del == 0u);

    // 4. Positive FIFO production (11 tags, handle 1 reuse + high-bit 64-bit tags) + chunked drain.
    uint64_t expected[11];
    pos = 0u;
    pos = append_release(g_batch_words, pos, 1u);
    expected[0] = 0xAAAA0001ULL;
    for (uint32_t i = 0u; i < 10u; ++i) {
        uint32_t h = (i == 0u) ? 1u : (10u + i);
        uint64_t tag = 0xFFFF800000000001ULL + (uint64_t)i * 0x101ULL;
        pos = append_create_visual(g_batch_words, pos, h);
        pos = append_set_tag(g_batch_words, pos, h, tag);
        pos = append_release(g_batch_words, pos, h);
        expected[1u + i] = tag;
    }
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc == 31u && has_del == 1u);

    // Channel isolation: ch2 sees zero deleted tags.
    CHECK(pNtDCompositionGetDeletedResources(cid2, 8u, tags, &out) == STATUS_SUCCESS_VAL);
    CHECK(out == 0u);

    // 5. 0x4000 guard-page straddles, PAGE_NOACCESS, PAGE_READONLY, wraparound ->
    //    STATUS_INVALID_PARAMETER without dropping any of the 11 queued tags.
    CHECK(pNtDCompositionGetDeletedResources(cid1, 1u, (uint64_t *)(pair + PAGE_STRIDE - 4u), &out)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 4u, (uint64_t *)(pair + PAGE_STRIDE - 24u), &out)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 1u, (uint64_t *)(pair + PAGE_STRIDE), &out)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 1u, (uint64_t *)ro_page, &out)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 1u, tags, (ULONG *)(pair + PAGE_STRIDE - 2u))
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 1u, tags, (ULONG *)(pair + PAGE_STRIDE))
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 1u, tags, (ULONG *)ro_page)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 1u, (uint64_t *)(uintptr_t)0xFFFFFFFFFFFFFFFCULL, &out)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 1u, tags, (ULONG *)(uintptr_t)0xFFFFFFFFFFFFFFFEULL)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(rd_u64(ro_page) == 0x13572468AAAABBBBULL);

    // First 8-tag chunk (dcomp.dll 0x50983 pattern) at exact end-of-page boundary before PAGE_NOACCESS.
    uint64_t *edge_tags = (uint64_t *)(pair + PAGE_STRIDE - 64u);
    ULONG *edge_out = (ULONG *)(pair + PAGE_STRIDE - 68u);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 8u, edge_tags, edge_out) == STATUS_SUCCESS_VAL);
    CHECK(rd_u32((uint8_t *)edge_out) == 8u);
    for (int i = 0; i < 8; ++i) {
        CHECK(rd_u64((uint8_t *)edge_tags + (size_t)i * 8u) == expected[i]);
    }
    // Empty batch still observes has_deleted == 1 (3 tags remain).
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, 0u, &proc, &has_del) == STATUS_SUCCESS_VAL);
    CHECK(proc == 0u && has_del == 1u);

    // Second chunk into odd-aligned (+1 byte) buffers surrounded by sentinel guard bytes.
    uint8_t odd_tags_buf[2u + 8u * 8u];
    uint8_t odd_out_buf[6u];
    memset(odd_tags_buf, 0xCC, sizeof(odd_tags_buf));
    memset(odd_out_buf, 0xDD, sizeof(odd_out_buf));
    for (int i = 0; i < 8; ++i) {
        wr_u64(odd_tags_buf + 1u + (size_t)i * 8u, 0x9999888877776666ULL);
    }
    CHECK(pNtDCompositionGetDeletedResources(
              cid1, 8u, (uint64_t *)(odd_tags_buf + 1u), (ULONG *)(odd_out_buf + 1u))
          == STATUS_SUCCESS_VAL);
    CHECK(rd_u32(odd_out_buf + 1u) == 3u);
    CHECK(rd_u64(odd_tags_buf + 1u + 0u) == expected[8]);
    CHECK(rd_u64(odd_tags_buf + 1u + 8u) == expected[9]);
    CHECK(rd_u64(odd_tags_buf + 1u + 16u) == expected[10]);
    for (int i = 3; i < 8; ++i) {
        CHECK(rd_u64(odd_tags_buf + 1u + (size_t)i * 8u) == 0ULL);
    }
    CHECK(odd_tags_buf[0] == 0xCCu && odd_tags_buf[65] == 0xCCu);
    CHECK(odd_out_buf[0] == 0xDDu && odd_out_buf[5] == 0xDDu);

    // Empty batch now observes has_deleted == 0.
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, 0u, &proc, &has_del) == STATUS_SUCCESS_VAL);
    CHECK(proc == 0u && has_del == 0u);

    // 6. Shared-section cmd 19 + cmd 4 release.
    HANDLE sec1 = NULL;
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid1, 50u, 0x1000u, &sec1) == STATUS_SUCCESS_VAL);
    CHECK(sec1 != NULL);
    pos = 0u;
    pos = append_set_tag(g_batch_words, pos, 50u, 0x5EC00050CAFE1234ULL);
    pos = append_release(g_batch_words, pos, 50u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc == 2u && has_del == 1u);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 2u, tags, &out) == STATUS_SUCCESS_VAL);
    CHECK(out == 1u && tags[0] == 0x5EC00050CAFE1234ULL && tags[1] == 0ULL);
    CHECK(CloseHandle(sec1));

    // 7. Transactional batch rollback on copyout AV preserves visuals, tags, shared sections & queue.
    HANDLE sec_rb = NULL;
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid1, 60u, 0x1000u, &sec_rb) == STATUS_SUCCESS_VAL);
    pos = append_create_visual(g_batch_words, 0u, 30u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_SUCCESS_VAL);

    pos = 0u;
    pos = append_create_visual(g_batch_words, pos, 31u);
    pos = append_set_tag(g_batch_words, pos, 31u, 0xDEAD0031ULL);
    pos = append_release(g_batch_words, pos, 31u);
    pos = append_set_tag(g_batch_words, pos, 30u, 0xDEAD0030ULL);
    pos = append_release(g_batch_words, pos, 30u);
    pos = append_set_tag(g_batch_words, pos, 60u, 0xDEAD0060ULL);
    pos = append_release(g_batch_words, pos, 60u);
    ULONG rb_len = write_words(map1, g_batch_words, pos);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, rb_len, NULL, &has_del)
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, rb_len, (ULONG *)ro_page, &has_del)
          == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, 0u, &proc, &has_del) == STATUS_SUCCESS_VAL);
    CHECK(has_del == 0u);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 4u, tags, &out) == STATUS_SUCCESS_VAL);
    CHECK(out == 0u);

    // 8. NtDCompositionReleaseAllResources releases tagged visuals & shared sections in ascending order.
    pos = 0u;
    pos = append_create_visual(g_batch_words, pos, 9u);
    pos = append_set_tag(g_batch_words, pos, 9u, 0x00090009ULL);
    pos = append_create_visual(g_batch_words, pos, 3u);
    pos = append_set_tag(g_batch_words, pos, 3u, 0x00030003ULL);
    pos = append_set_tag(g_batch_words, pos, 30u, 0x00300030ULL);
    pos = append_set_tag(g_batch_words, pos, 60u, 0x00600060ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc == 6u && has_del == 0u);

    BYTE pending = 0x5Au;
    CHECK(pNtDCompositionReleaseAllResources(cid1, &pending) == STATUS_SUCCESS_VAL);
    CHECK(pending == 1u);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 8u, tags, &out) == STATUS_SUCCESS_VAL);
    CHECK(out == 4u);
    CHECK(tags[0] == 0x00030003ULL && tags[1] == 0x00090009ULL
          && tags[2] == 0x00300030ULL && tags[3] == 0x00600060ULL);
    CHECK(tags[4] == 0ULL && tags[7] == 0ULL);
    CHECK(CloseHandle(sec_rb));

    // 9. Bounded per-channel deletion queue (4096): 4097th cmd 19 returns STATUS_NO_MEMORY;
    //    draining 8 tags frees slots so cmd 19 succeeds again.
    for (uint32_t b = 0u; b < MAX_DELETED_PER_CHANNEL / 256u; ++b) {
        pos = 0u;
        for (uint32_t i = 0u; i < 256u; ++i) {
            uint64_t tag = (uint64_t)(b * 256u + i) + 1ULL;
            pos = append_create_visual(g_batch_words, pos, 1u);
            pos = append_set_tag(g_batch_words, pos, 1u, tag);
            pos = append_release(g_batch_words, pos, 1u);
        }
        CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
              == STATUS_SUCCESS_VAL);
        CHECK(proc == 768u && has_del == 1u);
    }
    pos = 0u;
    pos = append_create_visual(g_batch_words, pos, 1u);
    pos = append_set_tag(g_batch_words, pos, 1u, 0xBEEF4097ULL);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_NO_MEMORY_VAL);
    CHECK(proc == 2u && has_del == 1u);

    CHECK(pNtDCompositionGetDeletedResources(cid1, 8u, tags, &out) == STATUS_SUCCESS_VAL);
    CHECK(out == 8u);
    for (uint32_t i = 0u; i < 8u; ++i) {
        CHECK(tags[i] == (uint64_t)(i + 1u));
    }
    pos = 0u;
    pos = append_set_tag(g_batch_words, pos, 1u, 0xBEEF4097ULL);
    pos = append_release(g_batch_words, pos, 1u);
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid1, write_words(map1, g_batch_words, pos), &proc, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc == 2u && has_del == 1u);

    // 10. Concurrent 4-thread drain on ch2 over 64 distinct tags delivers every tag exactly once.
    pos = 0u;
    for (uint32_t i = 1u; i <= 64u; ++i) {
        pos = append_create_visual(g_batch_words, pos, 1u);
        pos = append_set_tag(g_batch_words, pos, 1u, 0x8800000000000000ULL | (uint64_t)i);
        pos = append_release(g_batch_words, pos, 1u);
    }
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid2, write_words(map2, g_batch_words, pos), &proc, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc == 192u && has_del == 1u);

    HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(start_ev != NULL);
    DrainWorkerCtx wctx[4];
    HANDLE threads[4];
    for (int i = 0; i < 4; ++i) {
        memset(&wctx[i], 0, sizeof(wctx[i]));
        wctx[i].fn = pNtDCompositionGetDeletedResources;
        wctx[i].start_event = start_ev;
        wctx[i].channel = cid2;
        threads[i] = CreateThread(NULL, 0u, drain_worker, &wctx[i], 0u, NULL);
        CHECK(threads[i] != NULL);
    }
    CHECK(SetEvent(start_ev));
    CHECK(WaitForMultipleObjects(4u, threads, TRUE, 5000u) == WAIT_OBJECT_0);
    uint8_t seen[65];
    memset(seen, 0, sizeof(seen));
    size_t total_got = 0u;
    for (int i = 0; i < 4; ++i) {
        CHECK(CloseHandle(threads[i]));
        CHECK(wctx[i].fail_status == STATUS_SUCCESS_VAL);
        for (size_t j = 0; j < wctx[i].count; ++j) {
            uint64_t t = wctx[i].tags[j];
            CHECK((t >> 32) == 0x88000000u);
            uint32_t idx = (uint32_t)(t & 0xFFFFFFFFu);
            CHECK(idx >= 1u && idx <= 64u);
            CHECK(seen[idx] == 0u);
            seen[idx] = 1u;
            total_got++;
        }
    }
    CHECK(total_got == 64u);
    for (uint32_t i = 1u; i <= 64u; ++i) {
        CHECK(seen[i] == 1u);
    }
    CHECK(CloseHandle(start_ev));

    // 11. DestroyChannel discards undrained notifications and rejects subsequent queries.
    CHECK(pNtDCompositionDestroyChannel(ch1) == STATUS_SUCCESS_VAL);
    SetLastError(0x2780CAFEu);
    CHECK(pNtDCompositionGetDeletedResources(cid1, 1u, tags, &out) == STATUS_ACCESS_DENIED_VAL);
    CHECK(GetLastError() == 0x2780CAFEu);
    CHECK(pNtDCompositionDestroyChannel(ch2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionGetDeletedResources(cid2, 1u, tags, &out) == STATUS_ACCESS_DENIED_VAL);
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0u, MEM_RELEASE));

    puts("PASS zero_deleted278");
    return 0;
}
