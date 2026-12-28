// Verified Win64 dynamic guest test for win32u FlipManager backchannel queue
// depth syscall backed by win32u/flip152.rs (1 export):
//   NtFlipObjectSetMaximumBackchannelQueueDepth.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS              ((NTSTATUS)0x00000000L)
#define NT_STATUS_UNSUCCESSFUL         ((NTSTATUS)0xC0000001L)
#define NT_STATUS_INVALID_HANDLE       ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER    ((NTSTATUS)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED        ((NTSTATUS)0xC0000022L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH ((NTSTATUS)0xC0000024L)

#ifndef DUPLICATE_SAME_ACCESS
#define DUPLICATE_SAME_ACCESS 0x00000002u
#endif

typedef struct {
    uint8_t     guid[16];
    uint32_t    size;
    uint32_t    pad;
    const void *data;
} FLIP_PROPERTY_ITEM;

_Static_assert(sizeof(FLIP_PROPERTY_ITEM) == 32, "FlipPropertyItem size");
_Static_assert(offsetof(FLIP_PROPERTY_ITEM, size) == 16, "size offset");
_Static_assert(offsetof(FLIP_PROPERTY_ITEM, data) == 24, "data offset");

typedef NTSTATUS (WINAPI *PFN_NtFlipObjectCreate)(HANDLE, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectOpen)(HANDLE, uint32_t, HANDLE *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectDisconnectEndpoint)(HANDLE, uint32_t);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectEnablePresentStatisticsType)(HANDLE, uint32_t, uint32_t);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectConsumerPostMessage)(HANDLE, uint32_t, const void *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectQueryNextMessageToProducer)(HANDLE, uint32_t *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectReadNextMessageToProducer)(HANDLE, uint32_t, void *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectSetMaximumBackchannelQueueDepth)(HANDLE, uint32_t);

// _GUID_c61fb26f_e968_4c5e_9baa_e64d8c4362a8 (KernelPresentStatisticsType).
static const uint8_t kGuidStatsType[16] = {
    0x6f, 0xb2, 0x1f, 0xc6, 0x68, 0xe9, 0x5e, 0x4c,
    0x9b, 0xaa, 0xe6, 0x4d, 0x8c, 0x43, 0x62, 0xa8
};

static const uint8_t kGuidTag[16] = {
    0x31, 0x41, 0x59, 0x26, 0x53, 0x58, 0x97, 0x93,
    0x23, 0x84, 0x62, 0x64, 0x33, 0x83, 0x27, 0x95
};

static NTSTATUS post_tagged(
    PFN_NtFlipObjectConsumerPostMessage post_fn,
    HANDLE h_cons,
    uint32_t tag
) {
    uint32_t kind = 1u;
    uint8_t tag_bytes[4];
    memcpy(tag_bytes, &tag, 4);

    FLIP_PROPERTY_ITEM items[2];
    memcpy(items[0].guid, kGuidStatsType, 16);
    items[0].size = 4u;
    items[0].pad = 0u;
    items[0].data = &kind;

    memcpy(items[1].guid, kGuidTag, 16);
    items[1].size = 4u;
    items[1].pad = 0u;
    items[1].data = tag_bytes;

    return post_fn(h_cons, 2u, items);
}

static int read_tagged_expect(
    PFN_NtFlipObjectQueryNextMessageToProducer query_fn,
    PFN_NtFlipObjectReadNextMessageToProducer read_fn,
    HANDLE h_prod,
    uint32_t expected_tag
) {
    uint32_t sz = 0u;
    CHECK(query_fn(h_prod, &sz) == NT_STATUS_SUCCESS);
    CHECK(sz == 48u);

    uint8_t buf[48];
    memset(buf, 0, sizeof(buf));
    CHECK(read_fn(h_prod, sz, buf) == NT_STATUS_SUCCESS);
    CHECK(memcmp(buf, kGuidStatsType, 16) == 0);
    uint32_t len0 = 0u, kind = 0u, len1 = 0u, tag = 0u;
    memcpy(&len0, buf + 16, 4);
    memcpy(&kind, buf + 20, 4);
    CHECK(len0 == 4u && kind == 1u);
    CHECK(memcmp(buf + 24, kGuidTag, 16) == 0);
    memcpy(&len1, buf + 40, 4);
    memcpy(&tag, buf + 44, 4);
    CHECK(len1 == 4u && tag == expected_tag);
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);

    BIND(win32u, NtFlipObjectCreate, PFN_NtFlipObjectCreate);
    BIND(win32u, NtFlipObjectOpen, PFN_NtFlipObjectOpen);
    BIND(win32u, NtFlipObjectDisconnectEndpoint, PFN_NtFlipObjectDisconnectEndpoint);
    BIND(win32u, NtFlipObjectEnablePresentStatisticsType, PFN_NtFlipObjectEnablePresentStatisticsType);
    BIND(win32u, NtFlipObjectConsumerPostMessage, PFN_NtFlipObjectConsumerPostMessage);
    BIND(win32u, NtFlipObjectQueryNextMessageToProducer, PFN_NtFlipObjectQueryNextMessageToProducer);
    BIND(win32u, NtFlipObjectReadNextMessageToProducer, PFN_NtFlipObjectReadNextMessageToProducer);
    BIND(win32u, NtFlipObjectSetMaximumBackchannelQueueDepth, PFN_NtFlipObjectSetMaximumBackchannelQueueDepth);

    SetLastError(0x1520cafeu);

    // Negative handle, type, and access checks.
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(NULL, 4u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x1520cafeu);
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(GetCurrentProcess(), 4u) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(GetCurrentThread(), 4u) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth((HANDLE)(uintptr_t)0xDEADBEEFu, 4u) == NT_STATUS_INVALID_HANDLE);

    HANDLE foreign_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(foreign_ev != NULL);
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(foreign_ev, 4u) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(CloseHandle(foreign_ev));

    HANDLE h_base = NULL;
    CHECK(pNtFlipObjectCreate(NULL, &h_base) == NT_STATUS_SUCCESS);
    CHECK(h_base != NULL);
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(h_base, 4u) == NT_STATUS_ACCESS_DENIED);

    HANDLE h_cons = NULL, h_cons_ev = NULL;
    HANDLE h_prod = NULL, h_prod_ev = NULL;
    CHECK(pNtFlipObjectOpen(h_base, 0u, &h_cons, &h_cons_ev) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectOpen(h_base, 1u, &h_prod, &h_prod_ev) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(h_cons, 4u) == NT_STATUS_ACCESS_DENIED);

    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_prod, 1u, 1u) == NT_STATUS_SUCCESS);

    // Depth 0 drops posted messages without signaling producer_event.
    uint32_t next_sz = 0u;
    SetLastError(0x1520cafeu);
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(h_prod, 0u) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x1520cafeu);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 10u) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_prod, &next_sz) == NT_STATUS_UNSUCCESSFUL);

    // Depth 2 caps FIFO queue at 2, drops 3rd, and allows refill after 1 read.
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(h_prod, 2u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 101u) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_OBJECT_0);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 102u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 103u) == NT_STATUS_SUCCESS);

    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod, 101u) == 0);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_OBJECT_0);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 104u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 105u) == NT_STATUS_SUCCESS);

    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod, 102u) == 0);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_OBJECT_0);
    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod, 104u) == 0);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_prod, &next_sz) == NT_STATUS_UNSUCCESSFUL);

    // Lowering depth below current queue count does not truncate queued messages.
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(h_prod, 3u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 201u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 202u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 203u) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(h_prod, 1u) == NT_STATUS_SUCCESS);

    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 204u) == NT_STATUS_SUCCESS);
    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod, 201u) == 0);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 205u) == NT_STATUS_SUCCESS);
    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod, 202u) == 0);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 206u) == NT_STATUS_SUCCESS);
    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod, 203u) == 0);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);

    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 207u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 208u) == NT_STATUS_SUCCESS);
    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod, 207u) == 0);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_prod, &next_sz) == NT_STATUS_UNSUCCESSFUL);

    // Producer disconnect clears queued entries while preserving depth = 1.
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 301u) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_OBJECT_0);
    CHECK(pNtFlipObjectDisconnectEndpoint(h_prod, 1u) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);

    HANDLE h_prod2 = NULL, h_prod2_ev = NULL;
    CHECK(pNtFlipObjectOpen(h_base, 1u, &h_prod2, &h_prod2_ev) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 302u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 303u) == NT_STATUS_SUCCESS);
    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod2, 302u) == 0);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_prod2, &next_sz) == NT_STATUS_UNSUCCESSFUL);

    // Large depth (0xFFFFFFFF) succeeds without pre-allocating.
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(h_prod2, 0xFFFFFFFFu) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 401u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 402u) == NT_STATUS_SUCCESS);
    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod2, 401u) == 0);
    CHECK(read_tagged_expect(pNtFlipObjectQueryNextMessageToProducer, pNtFlipObjectReadNextMessageToProducer, h_prod2, 402u) == 0);

    // DuplicateHandle retains producer access; closed handle returns STATUS_INVALID_HANDLE.
    HANDLE h_dup = NULL;
    HANDLE cur = GetCurrentProcess();
    CHECK(DuplicateHandle(cur, h_prod2, cur, &h_dup, 0u, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(h_dup, 0u) == NT_STATUS_SUCCESS);
    CHECK(post_tagged(pNtFlipObjectConsumerPostMessage, h_cons, 403u) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_dup, &next_sz) == NT_STATUS_UNSUCCESSFUL);

    CHECK(CloseHandle(h_dup));
    SetLastError(0x1520cafeu);
    CHECK(pNtFlipObjectSetMaximumBackchannelQueueDepth(h_dup, 4u) == NT_STATUS_INVALID_HANDLE);

    CHECK(GetLastError() == 0x1520cafeu);

    CHECK(CloseHandle(h_prod2_ev));
    CHECK(CloseHandle(h_prod2));
    CHECK(CloseHandle(h_prod_ev));
    CHECK(CloseHandle(h_prod));
    CHECK(CloseHandle(h_cons_ev));
    CHECK(CloseHandle(h_cons));
    CHECK(CloseHandle(h_base));

    puts("PASS zero_flip152");
    return 0;
}
