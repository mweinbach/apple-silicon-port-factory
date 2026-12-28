// Dynamic Win64 guest test for ddraw.dll video memory heap lifecycle and
// free-space query exports (VidMemInit, VidMemFini, VidMemAmountFree,
// VidMemLargestFree) implemented in crates/win32-rt/src/misc/ddraw/vid175.rs.
// Verifies corroborated Win64 VMEMHEAP/VMEML/VMEMR offsets, real linear and
// rectangular allocation accounting via VidMemAlloc/HeapVidMemAllocAligned/
// VidMemFree, fragmentation, discardable allocList accounting, dxg.sys
// circular 0x7fffffff-sentinel rectangular heaps at unaligned (+1) addresses,
// and negative argument/page/cycle/bounds validation.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define LOCAL_VMEMHEAP_LINEAR       0x1u
#define LOCAL_VMEMHEAP_RECTANGULAR  0x2u
#define LOCAL_VMEMHEAP_ALIGNMENT    0x4u

#define LOCAL_VMEMR_IS_FREE         0x1u
#define LOCAL_RECT_SENTINEL_SIZE    0x7FFFFFFFu

/* Verified Win64 byte offsets in VMEMHEAP (248 bytes = 0xf8, dmemmgr.h / dxg.sys) */
#define VMEMHEAP_SIZE_              0xF8u
#define OFF_HEAP_FLAGS_             0x00u
#define OFF_HEAP_STRIDE_            0x04u
#define OFF_HEAP_FREE_LIST_         0x08u
#define OFF_HEAP_ALLOC_LIST_        0x10u
#define OFF_HEAP_TOTAL_SIZE_        0x18u
#define OFF_HEAP_ALIGN_CAPS_        0x3Cu

/* Verified Win64 VMEML (24 bytes = 0x18) */
typedef struct LocalVmemL {
    struct LocalVmemL *next;
    uintptr_t ptr;
    uint32_t size;
    int32_t bDiscardable;
} LocalVmemL;

/* Verified Win64 VMEMR (96 bytes = 0x60) */
typedef struct LocalVmemR {
    struct LocalVmemR *next;
    struct LocalVmemR *prev;
    struct LocalVmemR *pUp;
    struct LocalVmemR *pDown;
    struct LocalVmemR *pLeft;
    struct LocalVmemR *pRight;
    uintptr_t ptr;
    uint32_t size;
    uint32_t x;
    uint32_t y;
    uint32_t cx;
    uint32_t cy;
    uint32_t flags;
    uintptr_t pBits;
    int32_t bDiscardable;
} LocalVmemR;

/* Verified Win64 SURFACEALIGNMENT (16 bytes) */
typedef struct LocalSurfaceAlignment {
    uint32_t first_align;
    uint32_t second_align;
    uint32_t flags;
    uint32_t reserved2;
} LocalSurfaceAlignment;

/* Verified Win64 VIDMEM (40 bytes) */
typedef struct LocalVidMem {
    uint32_t dwFlags;
    uintptr_t fpStart;
    uintptr_t fpEndOrWidth;
    uint32_t ddsCaps;
    uint32_t ddsCapsAlt;
    void *lpHeap;
} LocalVidMem;

typedef void *(WINAPI *PFN_VidMemInit)(
    DWORD flags,
    uintptr_t start,
    uintptr_t width_or_end,
    DWORD height,
    DWORD pitch);
typedef void (WINAPI *PFN_VidMemFini)(void *pvmh);
typedef DWORD (WINAPI *PFN_VidMemAmountFree)(void *pvmh);
typedef DWORD (WINAPI *PFN_VidMemLargestFree)(void *pvmh);
typedef uintptr_t (WINAPI *PFN_VidMemAlloc)(void *pvmh, DWORD width, DWORD height);
typedef uintptr_t (WINAPI *PFN_HeapVidMemAllocAligned)(
    void *lpVidMem,
    DWORD dwWidth,
    DWORD dwHeight,
    const void *lpAlignment,
    int32_t *lpNewPitch);
typedef void (WINAPI *PFN_VidMemFree)(void *pvmh, uintptr_t ptr);

static uint32_t rd_u32(const uint8_t *p, size_t off) {
    uint32_t v = 0u;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void *rd_ptr(const uint8_t *p, size_t off) {
    void *v = NULL;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(uint8_t *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_ptr(uint8_t *p, size_t off, void *v) {
    memcpy(p + off, &v, sizeof(v));
}

int main(void) {
    /* Static ABI layout checks matching Win64 dmemmgr.h / dxg.sys. */
    CHECK(sizeof(LocalVmemL) == 0x18u);
    CHECK(offsetof(LocalVmemL, next) == 0x00u);
    CHECK(offsetof(LocalVmemL, ptr) == 0x08u);
    CHECK(offsetof(LocalVmemL, size) == 0x10u);
    CHECK(offsetof(LocalVmemL, bDiscardable) == 0x14u);

    CHECK(sizeof(LocalVmemR) == 0x60u);
    CHECK(offsetof(LocalVmemR, next) == 0x00u);
    CHECK(offsetof(LocalVmemR, prev) == 0x08u);
    CHECK(offsetof(LocalVmemR, ptr) == 0x30u);
    CHECK(offsetof(LocalVmemR, size) == 0x38u);
    CHECK(offsetof(LocalVmemR, x) == 0x3Cu);
    CHECK(offsetof(LocalVmemR, y) == 0x40u);
    CHECK(offsetof(LocalVmemR, cx) == 0x44u);
    CHECK(offsetof(LocalVmemR, cy) == 0x48u);
    CHECK(offsetof(LocalVmemR, flags) == 0x4Cu);
    CHECK(offsetof(LocalVmemR, pBits) == 0x50u);
    CHECK(offsetof(LocalVmemR, bDiscardable) == 0x58u);

    CHECK(sizeof(LocalSurfaceAlignment) == 16u);
    CHECK(sizeof(LocalVidMem) == 40u);

    HMODULE dd = LoadLibraryA("ddraw.dll");
    CHECK(dd != NULL);

    GET(dd, PFN_VidMemInit, VidMemInit);
    GET(dd, PFN_VidMemFini, VidMemFini);
    GET(dd, PFN_VidMemAmountFree, VidMemAmountFree);
    GET(dd, PFN_VidMemLargestFree, VidMemLargestFree);
    GET(dd, PFN_VidMemAlloc, VidMemAlloc);
    GET(dd, PFN_HeapVidMemAllocAligned, HeapVidMemAllocAligned);
    GET(dd, PFN_VidMemFree, VidMemFree);

    /* ===================================================================== */
    /* 1. Positive: linear VidMemInit + real allocs + fragmentation +        */
    /*    discardable allocList accounting + coalescing + VidMemFini         */
    /* ===================================================================== */
    const uintptr_t lin_base = (uintptr_t)0x10000000u;
    void *lin_h = pVidMemInit(LOCAL_VMEMHEAP_LINEAR, lin_base, lin_base + 4095u, 0u, 0u);
    CHECK(lin_h != NULL);

    uint8_t *lin_b = (uint8_t *)lin_h;
    CHECK(rd_u32(lin_b, OFF_HEAP_FLAGS_) == LOCAL_VMEMHEAP_LINEAR);
    CHECK(rd_u32(lin_b, OFF_HEAP_STRIDE_) == 0u);
    CHECK(rd_u32(lin_b, OFF_HEAP_TOTAL_SIZE_) == 4096u);
    CHECK(rd_u32(lin_b, OFF_HEAP_ALIGN_CAPS_) == 0u);
    CHECK(rd_ptr(lin_b, OFF_HEAP_ALLOC_LIST_) == NULL);
    LocalVmemL *lin_root = (LocalVmemL *)rd_ptr(lin_b, OFF_HEAP_FREE_LIST_);
    CHECK(lin_root != NULL);
    CHECK(lin_root->next == NULL);
    CHECK(lin_root->ptr == lin_base);
    CHECK(lin_root->size == 4096u);
    CHECK(lin_root->bDiscardable == 0);

    CHECK(pVidMemAmountFree(lin_h) == 4096u);
    CHECK(pVidMemLargestFree(lin_h) == 4096u);

    uintptr_t a = pVidMemAlloc(lin_h, 512u, 1u);
    uintptr_t b = pVidMemAlloc(lin_h, 1536u, 1u);
    uintptr_t c = pVidMemAlloc(lin_h, 1024u, 1u);
    CHECK(a == lin_base);
    CHECK(b == lin_base + 512u);
    CHECK(c == lin_base + 2048u);
    CHECK(pVidMemAmountFree(lin_h) == 1024u);
    CHECK(pVidMemLargestFree(lin_h) == 1024u);

    /* Exhaust the remaining 1024 bytes: free and largest must drop to 0. */
    uintptr_t d = pVidMemAlloc(lin_h, 1024u, 1u);
    CHECK(d == lin_base + 3072u);
    CHECK(pVidMemAmountFree(lin_h) == 0u);
    CHECK(pVidMemLargestFree(lin_h) == 0u);
    CHECK(pVidMemAlloc(lin_h, 16u, 1u) == 0u);

    /* Fragment heap: free a (512), c (1024), d (1024 -> coalesces to 2048); keep b (1536). */
    pVidMemFree(lin_h, a);
    pVidMemFree(lin_h, c);
    pVidMemFree(lin_h, d);
    CHECK(pVidMemAmountFree(lin_h) == 2560u);
    CHECK(pVidMemLargestFree(lin_h) == 2048u);

    /* Mark live allocation b discardable: AmountFree counts it (dxg.sys 0x1d8f3),
       LargestFree remains the largest contiguous freeList block (2048). */
    LocalVmemL *an = (LocalVmemL *)rd_ptr(lin_b, OFF_HEAP_ALLOC_LIST_);
    CHECK(an != NULL && an->ptr == b && an->size == 1536u);
    an->bDiscardable = 1;
    CHECK(pVidMemAmountFree(lin_h) == 4096u);
    CHECK(pVidMemLargestFree(lin_h) == 2048u);
    an->bDiscardable = 0;

    /* Free b -> coalesces all blocks back to 4096. */
    pVidMemFree(lin_h, b);
    CHECK(pVidMemAmountFree(lin_h) == 4096u);
    CHECK(pVidMemLargestFree(lin_h) == 4096u);
    pVidMemFini(lin_h);

    /* VMEMHEAP_LINEAR | VMEMHEAP_ALIGNMENT is valid and preserved. */
    void *lin_align_h = pVidMemInit(
        LOCAL_VMEMHEAP_LINEAR | LOCAL_VMEMHEAP_ALIGNMENT,
        lin_base,
        lin_base + 255u,
        0u,
        0u);
    CHECK(lin_align_h != NULL);
    CHECK(rd_u32((const uint8_t *)lin_align_h, OFF_HEAP_FLAGS_) ==
          (LOCAL_VMEMHEAP_LINEAR | LOCAL_VMEMHEAP_ALIGNMENT));
    CHECK(pVidMemAmountFree(lin_align_h) == 256u);
    CHECK(pVidMemLargestFree(lin_align_h) == 256u);
    pVidMemFini(lin_align_h);

    /* ===================================================================== */
    /* 2. Positive: rectangular VidMemInit + VidMemAlloc +                   */
    /*    HeapVidMemAllocAligned + VidMemFree + width < pitch + VidMemFini   */
    /* ===================================================================== */
    const uintptr_t rect_base = (uintptr_t)0x20000000u;
    void *rect_h = pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, rect_base, 512u, 256u, 512u);
    CHECK(rect_h != NULL);

    uint8_t *rect_b = (uint8_t *)rect_h;
    CHECK(rd_u32(rect_b, OFF_HEAP_FLAGS_) == LOCAL_VMEMHEAP_RECTANGULAR);
    CHECK(rd_u32(rect_b, OFF_HEAP_STRIDE_) == 512u);
    CHECK(rd_u32(rect_b, OFF_HEAP_TOTAL_SIZE_) == 512u * 256u);
    CHECK(pVidMemAmountFree(rect_h) == 131072u);
    CHECK(pVidMemLargestFree(rect_h) == 131072u);

    uintptr_t ra = pVidMemAlloc(rect_h, 128u, 64u);
    CHECK(ra == rect_base);
    CHECK(pVidMemAmountFree(rect_h) == 131072u - 128u * 64u);
    CHECK(pVidMemLargestFree(rect_h) == 512u * 192u);

    LocalVidMem vm;
    memset(&vm, 0, sizeof(vm));
    vm.dwFlags = LOCAL_VMEMHEAP_RECTANGULAR;
    vm.fpStart = rect_base;
    vm.fpEndOrWidth = 512u;
    vm.lpHeap = rect_h;

    LocalSurfaceAlignment align;
    memset(&align, 0, sizeof(align));
    align.first_align = 64u;
    align.second_align = 32u;

    int32_t out_pitch = 0;
    uintptr_t rb = pHeapVidMemAllocAligned(&vm, 64u, 64u, &align, &out_pitch);
    CHECK(rb != 0u && rb != ra);
    CHECK(out_pitch == 512);
    CHECK(pVidMemAmountFree(rect_h) == 131072u - 128u * 64u - 64u * 64u);
    DWORD rect_largest = pVidMemLargestFree(rect_h);
    CHECK(rect_largest > 0u && rect_largest <= pVidMemAmountFree(rect_h));

    pVidMemFree(rect_h, rb);
    pVidMemFree(rect_h, ra);
    CHECK(pVidMemAmountFree(rect_h) == 131072u);
    CHECK(pVidMemLargestFree(rect_h) == 131072u);
    pVidMemFini(rect_h);

    /* Pitch wider than width: dwTotalSize == height * pitch, free area == width * height. */
    void *rect_pad = pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, rect_base, 320u, 200u, 512u);
    CHECK(rect_pad != NULL);
    CHECK(rd_u32((const uint8_t *)rect_pad, OFF_HEAP_TOTAL_SIZE_) == 200u * 512u);
    CHECK(pVidMemAmountFree(rect_pad) == 320u * 200u);
    CHECK(pVidMemLargestFree(rect_pad) == 320u * 200u);
    pVidMemFini(rect_pad);

    /* ===================================================================== */
    /* 3. Positive: guest-owned unaligned (+1) dxg.sys circular sentinel     */
    /*    rectangular VMEMHEAP with packed size = (cx << 16) | cy            */
    /* ===================================================================== */
    uint8_t raw_heap[VMEMHEAP_SIZE_ + 4u];
    memset(raw_heap, 0, sizeof(raw_heap));
    raw_heap[0] = 0xA5u;
    raw_heap[VMEMHEAP_SIZE_ + 1u] = 0x5Au;
    uint8_t *uheap = raw_heap + 1u;

    LocalVmemR free_sent, f1, f2, alloc_sent, a_pin, a_disc;
    memset(&free_sent, 0, sizeof(free_sent));
    memset(&f1, 0, sizeof(f1));
    memset(&f2, 0, sizeof(f2));
    memset(&alloc_sent, 0, sizeof(alloc_sent));
    memset(&a_pin, 0, sizeof(a_pin));
    memset(&a_disc, 0, sizeof(a_disc));

    free_sent.size = LOCAL_RECT_SENTINEL_SIZE;
    free_sent.cx = LOCAL_RECT_SENTINEL_SIZE;
    free_sent.cy = LOCAL_RECT_SENTINEL_SIZE;
    free_sent.next = &f1;
    free_sent.prev = &f2;

    f1.prev = &free_sent;
    f1.next = &f2;
    f1.ptr = rect_base;
    f1.pBits = rect_base;
    f1.cx = 100u;
    f1.cy = 40u;
    f1.size = (100u << 16) | 40u; /* dxg.sys packed sort key */
    f1.flags = LOCAL_VMEMR_IS_FREE;

    f2.prev = &f1;
    f2.next = &free_sent;
    f2.ptr = rect_base + 0x1000u;
    f2.pBits = rect_base + 0x1000u;
    f2.cx = 256u;
    f2.cy = 64u;
    f2.size = (256u << 16) | 64u;
    f2.flags = LOCAL_VMEMR_IS_FREE;

    alloc_sent.size = LOCAL_RECT_SENTINEL_SIZE;
    alloc_sent.cx = LOCAL_RECT_SENTINEL_SIZE;
    alloc_sent.cy = LOCAL_RECT_SENTINEL_SIZE;
    alloc_sent.next = &a_pin;
    alloc_sent.prev = &a_disc;

    a_pin.prev = &alloc_sent;
    a_pin.next = &a_disc;
    a_pin.ptr = rect_base + 0x8000u;
    a_pin.cx = 80u;
    a_pin.cy = 20u;
    a_pin.size = (80u << 16) | 20u;
    a_pin.bDiscardable = 0;

    a_disc.prev = &a_pin;
    a_disc.next = &alloc_sent;
    a_disc.ptr = rect_base + 0x9000u;
    a_disc.cx = 50u;
    a_disc.cy = 30u;
    a_disc.size = (50u << 16) | 30u;
    a_disc.bDiscardable = 1;

    wr_u32(uheap, OFF_HEAP_FLAGS_, LOCAL_VMEMHEAP_RECTANGULAR);
    wr_u32(uheap, OFF_HEAP_STRIDE_, 512u);
    wr_ptr(uheap, OFF_HEAP_FREE_LIST_, &free_sent);
    wr_ptr(uheap, OFF_HEAP_ALLOC_LIST_, &alloc_sent);

    /* Free = 100*40 (4000) + 256*64 (16384) + discardable 50*30 (1500) = 21884 */
    CHECK(pVidMemAmountFree(uheap) == 21884u);
    /* Largest freeList block = max(4000, 16384) = 16384 */
    CHECK(pVidMemLargestFree(uheap) == 16384u);

    /* Empty circular sentinel lists report 0. */
    free_sent.next = &free_sent;
    free_sent.prev = &free_sent;
    alloc_sent.next = &alloc_sent;
    alloc_sent.prev = &alloc_sent;
    CHECK(pVidMemAmountFree(uheap) == 0u);
    CHECK(pVidMemLargestFree(uheap) == 0u);

    /* Caller-owned VidMemFini detaches list heads idempotently without freeing guest memory. */
    pVidMemFini(uheap);
    pVidMemFini(uheap);
    CHECK(rd_ptr(uheap, OFF_HEAP_FREE_LIST_) == NULL);
    CHECK(rd_ptr(uheap, OFF_HEAP_ALLOC_LIST_) == NULL);
    CHECK(raw_heap[0] == 0xA5u && raw_heap[VMEMHEAP_SIZE_ + 1u] == 0x5Au);

    /* ===================================================================== */
    /* 4. Negative: invalid VidMemInit args, bad pointers, undersized heap   */
    /*    alloc, PAGE_READONLY / PAGE_NOACCESS / straddling pages, cycles    */
    /* ===================================================================== */
    CHECK(pVidMemInit(0u, lin_base, lin_base + 4095u, 0u, 0u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_LINEAR | LOCAL_VMEMHEAP_RECTANGULAR,
                      lin_base, lin_base + 4095u, 64u, 64u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_LINEAR | 0x80u, lin_base, lin_base + 4095u, 0u, 0u) == NULL);
    CHECK(pVidMemInit(0xFFFFFFFFu, lin_base, lin_base + 4095u, 0u, 0u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_LINEAR, 0x2000u, 0x1000u, 0u, 0u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_LINEAR, 0x1000u, 0x1000u + (uintptr_t)0xFFFFFFFFu, 0u, 0u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_LINEAR, ~(uintptr_t)0u, ~(uintptr_t)0u, 0u, 0u) == NULL);

    CHECK(pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, rect_base, 0u, 64u, 64u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, rect_base, 64u, 0u, 64u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, rect_base, 64u, 64u, 0u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, rect_base, 128u, 64u, 64u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, rect_base, 0x10000u, 0x10000u, 0x10000u) == NULL);
    CHECK(pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, rect_base, (uintptr_t)0x100000000ULL, 1u, 0xFFFFFFFFu) == NULL);

    /* Null / bogus addresses */
    CHECK(pVidMemAmountFree(NULL) == 0u);
    CHECK(pVidMemLargestFree(NULL) == 0u);
    CHECK(pVidMemAmountFree((void *)(uintptr_t)0x100u) == 0u);
    CHECK(pVidMemLargestFree((void *)(uintptr_t)0x100u) == 0u);
    CHECK(pVidMemAmountFree((void *)(uintptr_t)~(uintptr_t)0u) == 0u);
    CHECK(pVidMemLargestFree((void *)(uintptr_t)~(uintptr_t)0u) == 0u);
    pVidMemFini(NULL);
    pVidMemFini((void *)(uintptr_t)0x100u);
    pVidMemFini((void *)(uintptr_t)~(uintptr_t)0u);

    /* Undersized HeapAlloc block must be rejected without touching payload. */
    uint8_t *tiny = (uint8_t *)HeapAlloc(GetProcessHeap(), 0u, 16u);
    CHECK(tiny != NULL);
    memset(tiny, 0x77, 16u);
    wr_u32(tiny, OFF_HEAP_FLAGS_, LOCAL_VMEMHEAP_LINEAR);
    CHECK(pVidMemAmountFree(tiny) == 0u);
    CHECK(pVidMemLargestFree(tiny) == 0u);
    pVidMemFini(tiny);
    CHECK(tiny[8] == 0x77u && tiny[15] == 0x77u);
    CHECK(HeapFree(GetProcessHeap(), 0u, tiny));

    /* Page protection checks (64 KiB halves for both 4 KiB and 16 KiB host pages). */
    const size_t span = 0x20000u;
    const size_t half = 0x10000u;
    uint8_t *pages = (uint8_t *)VirtualAlloc(NULL, span, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);

    LocalVmemL *ro_node = (LocalVmemL *)(pages + half + 0x200u);
    ro_node->next = NULL;
    ro_node->ptr = lin_base;
    ro_node->size = 4096u;
    ro_node->bDiscardable = 0;

    uint8_t *ro_heap = pages + half;
    memset(ro_heap, 0, VMEMHEAP_SIZE_);
    wr_u32(ro_heap, OFF_HEAP_FLAGS_, LOCAL_VMEMHEAP_LINEAR);
    wr_ptr(ro_heap, OFF_HEAP_FREE_LIST_, ro_node);

    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pages + half, half, PAGE_READONLY, &old_prot));
    /* Read-only queries succeed on PAGE_READONLY VMEMHEAP; VidMemFini must not write or fault. */
    CHECK(pVidMemAmountFree(ro_heap) == 4096u);
    CHECK(pVidMemLargestFree(ro_heap) == 4096u);
    pVidMemFini(ro_heap);
    CHECK(rd_ptr(ro_heap, OFF_HEAP_FREE_LIST_) == ro_node);

    /* Straddling into PAGE_NOACCESS and full PAGE_NOACCESS fail closed. */
    CHECK(VirtualProtect(pages + half, half, PAGE_NOACCESS, &old_prot));
    CHECK(pVidMemAmountFree(pages + half) == 0u);
    CHECK(pVidMemLargestFree(pages + half) == 0u);
    pVidMemFini(pages + half);
    CHECK(pVidMemAmountFree(pages + half - 16u) == 0u);
    CHECK(pVidMemLargestFree(pages + half - 16u) == 0u);
    pVidMemFini(pages + half - 16u);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    /* Corrupt flags, unmapped list node pointers, and cyclic lists fail closed to 0. */
    uint8_t bad_heap[VMEMHEAP_SIZE_];
    memset(bad_heap, 0, sizeof(bad_heap));
    CHECK(pVidMemAmountFree(bad_heap) == 0u);
    CHECK(pVidMemLargestFree(bad_heap) == 0u);

    wr_u32(bad_heap, OFF_HEAP_FLAGS_, LOCAL_VMEMHEAP_LINEAR | LOCAL_VMEMHEAP_RECTANGULAR);
    CHECK(pVidMemAmountFree(bad_heap) == 0u);
    CHECK(pVidMemLargestFree(bad_heap) == 0u);

    wr_u32(bad_heap, OFF_HEAP_FLAGS_, LOCAL_VMEMHEAP_LINEAR);
    wr_ptr(bad_heap, OFF_HEAP_FREE_LIST_, (void *)(uintptr_t)0x123u);
    CHECK(pVidMemAmountFree(bad_heap) == 0u);
    CHECK(pVidMemLargestFree(bad_heap) == 0u);

    LocalVmemL good_node;
    memset(&good_node, 0, sizeof(good_node));
    good_node.ptr = lin_base;
    good_node.size = 1024u;
    wr_ptr(bad_heap, OFF_HEAP_FREE_LIST_, &good_node);
    wr_ptr(bad_heap, OFF_HEAP_ALLOC_LIST_, (void *)(uintptr_t)0x123u);
    CHECK(pVidMemAmountFree(bad_heap) == 0u);

    /* Linear cycle fails closed. */
    LocalVmemL cyc_l;
    memset(&cyc_l, 0, sizeof(cyc_l));
    cyc_l.next = &cyc_l;
    cyc_l.ptr = lin_base;
    cyc_l.size = 512u;
    wr_ptr(bad_heap, OFF_HEAP_FREE_LIST_, &cyc_l);
    wr_ptr(bad_heap, OFF_HEAP_ALLOC_LIST_, NULL);
    CHECK(pVidMemAmountFree(bad_heap) == 0u);
    CHECK(pVidMemLargestFree(bad_heap) == 0u);

    /* Rectangular non-sentinel cycle and broken sentinel ring fail closed. */
    LocalVmemR cyc_r;
    memset(&cyc_r, 0, sizeof(cyc_r));
    cyc_r.next = &cyc_r;
    cyc_r.cx = 64u;
    cyc_r.cy = 64u;
    wr_u32(bad_heap, OFF_HEAP_FLAGS_, LOCAL_VMEMHEAP_RECTANGULAR);
    wr_ptr(bad_heap, OFF_HEAP_FREE_LIST_, &cyc_r);
    CHECK(pVidMemAmountFree(bad_heap) == 0u);
    CHECK(pVidMemLargestFree(bad_heap) == 0u);

    LocalVmemR broken_sent;
    memset(&broken_sent, 0, sizeof(broken_sent));
    broken_sent.size = LOCAL_RECT_SENTINEL_SIZE;
    broken_sent.next = NULL;
    wr_ptr(bad_heap, OFF_HEAP_FREE_LIST_, &broken_sent);
    CHECK(pVidMemAmountFree(bad_heap) == 0u);
    CHECK(pVidMemLargestFree(bad_heap) == 0u);

    /* ===================================================================== */
    /* 5. Security/lifecycle: ProcessView blocks reject guest LocalFree /    */
    /*    GlobalFree / HeapFree; VidMemFini reclaims split nodes even when   */
    /*    lists and flags are corrupted.                                     */
    /* ===================================================================== */
    const uintptr_t pv_base = (uintptr_t)0x38000003u;
    void *pv_h = pVidMemInit(LOCAL_VMEMHEAP_LINEAR, pv_base, pv_base + 4095u, 0u, 0u);
    CHECK(pv_h != NULL);
    uint8_t *pv_b = (uint8_t *)pv_h;
    LocalVmemL *pv_root = (LocalVmemL *)rd_ptr(pv_b, OFF_HEAP_FREE_LIST_);
    CHECK(pv_root != NULL);

    LocalVidMem pv_vm;
    memset(&pv_vm, 0, sizeof(pv_vm));
    pv_vm.dwFlags = LOCAL_VMEMHEAP_LINEAR;
    pv_vm.fpStart = pv_base;
    pv_vm.fpEndOrWidth = pv_base + 4095u;
    pv_vm.lpHeap = pv_h;

    LocalSurfaceAlignment pv_align;
    memset(&pv_align, 0, sizeof(pv_align));
    pv_align.first_align = 64u;
    pv_align.second_align = 1u;

    uintptr_t pv_p = pHeapVidMemAllocAligned(&pv_vm, 256u, 1u, &pv_align, NULL);
    CHECK(pv_p != 0u);
    LocalVmemL *pv_alloc = (LocalVmemL *)rd_ptr(pv_b, OFF_HEAP_ALLOC_LIST_);
    LocalVmemL *pv_split = pv_root->next;
    CHECK(pv_alloc != NULL && pv_split != NULL);

    HANDLE proc_heap = GetProcessHeap();
    void *protected_ptrs[4] = { pv_h, pv_root, pv_alloc, pv_split };
    for (size_t i = 0u; i < 4u; ++i) {
        CHECK(LocalFree((HLOCAL)protected_ptrs[i]) == (HLOCAL)protected_ptrs[i]);
        CHECK(GlobalFree((HGLOBAL)protected_ptrs[i]) == (HGLOBAL)protected_ptrs[i]);
        CHECK(!HeapFree(proc_heap, 0u, protected_ptrs[i]));
    }
    CHECK(pVidMemAmountFree(pv_h) == 4096u - 256u);

    /* Corrupt list heads and flags before VidMemFini: must not fault and must reclaim. */
    wr_u32(pv_b, OFF_HEAP_FLAGS_, 0xDEADBEEFu);
    wr_ptr(pv_b, OFF_HEAP_FREE_LIST_, (void *)(uintptr_t)0x123u);
    wr_ptr(pv_b, OFF_HEAP_ALLOC_LIST_, (void *)(uintptr_t)0x456u);
    pVidMemFini(pv_h);

    /* ===================================================================== */
    /* 6. Cross-owner forged node rejection (linear + rectangular + interior)*/
    /* ===================================================================== */
    const uintptr_t xo_base = (uintptr_t)0x40000000u;
    void *h1 = pVidMemInit(LOCAL_VMEMHEAP_LINEAR, xo_base, xo_base + 4095u, 0u, 0u);
    void *h2 = pVidMemInit(LOCAL_VMEMHEAP_LINEAR, xo_base, xo_base + 4095u, 0u, 0u);
    CHECK(h1 != NULL && h2 != NULL);

    uintptr_t x1 = pVidMemAlloc(h1, 512u, 1u);
    uintptr_t x2 = pVidMemAlloc(h2, 512u, 1u);
    CHECK(x1 == xo_base && x2 == xo_base);
    LocalVmemL *h1_free = (LocalVmemL *)rd_ptr((const uint8_t *)h1, OFF_HEAP_FREE_LIST_);
    CHECK(h1_free != NULL);
    uintptr_t saved_ptr = h1_free->ptr;
    uint32_t saved_size = h1_free->size;

    /* Forge h2.freeList to point at h1's adjacent free node and try queries/alloc/free/fini. */
    wr_ptr((uint8_t *)h2, OFF_HEAP_FREE_LIST_, h1_free);
    CHECK(pVidMemAmountFree(h2) == 0u);
    CHECK(pVidMemLargestFree(h2) == 0u);
    CHECK(pVidMemAlloc(h2, 64u, 1u) == 0u);
    pVidMemFree(h2, x2);
    CHECK(h1_free->ptr == saved_ptr && h1_free->size == saved_size);

    /* Forged interior heap pointer (h1 + 1) must be rejected without touching h1. */
    void *h1_interior = (uint8_t *)h1 + 1u;
    CHECK(pVidMemAmountFree(h1_interior) == 0u);
    CHECK(pVidMemLargestFree(h1_interior) == 0u);
    CHECK(pVidMemAlloc(h1_interior, 64u, 1u) == 0u);
    pVidMemFini(h1_interior);

    pVidMemFini(h2);
    CHECK(pVidMemAmountFree(h1) == 4096u - 512u);
    pVidMemFree(h1, x1);
    CHECK(pVidMemAmountFree(h1) == 4096u);
    pVidMemFini(h1);

    /* Rectangular cross-owner rejection. */
    void *r1 = pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, xo_base, 256u, 256u, 256u);
    void *r2 = pVidMemInit(LOCAL_VMEMHEAP_RECTANGULAR, xo_base, 256u, 256u, 256u);
    CHECK(r1 != NULL && r2 != NULL);
    uintptr_t rx1 = pVidMemAlloc(r1, 128u, 64u);
    uintptr_t rx2 = pVidMemAlloc(r2, 128u, 64u);
    CHECK(rx1 == xo_base && rx2 == xo_base);
    LocalVmemR *r1_free = (LocalVmemR *)rd_ptr((const uint8_t *)r1, OFF_HEAP_FREE_LIST_);
    CHECK(r1_free != NULL);
    uint32_t r1_cx = r1_free->cx;
    uint32_t r1_cy = r1_free->cy;

    wr_ptr((uint8_t *)r2, OFF_HEAP_FREE_LIST_, r1_free);
    CHECK(pVidMemAmountFree(r2) == 0u);
    CHECK(pVidMemLargestFree(r2) == 0u);
    CHECK(pVidMemAlloc(r2, 32u, 32u) == 0u);
    pVidMemFree(r2, rx2);
    CHECK(r1_free->cx == r1_cx && r1_free->cy == r1_cy);
    pVidMemFini(r2);
    pVidMemFree(r1, rx1);
    CHECK(pVidMemAmountFree(r1) == 256u * 256u);
    pVidMemFini(r1);

    /* ===================================================================== */
    /* 7. Per-heap node cap enforcement and clean recovery at cap            */
    /* ===================================================================== */
    const uintptr_t cap_base = (uintptr_t)0x50000000u;
    const uint32_t cap_total = 8192u;
    void *cap_h = pVidMemInit(LOCAL_VMEMHEAP_LINEAR, cap_base, cap_base + cap_total - 1u, 0u, 0u);
    CHECK(cap_h != NULL);
    uint32_t cap_allocs = 0u;
    uintptr_t last_cap_ptr = 0u;
    for (uint32_t i = 0u; i < cap_total; ++i) {
        uintptr_t p = pVidMemAlloc(cap_h, 1u, 1u);
        if (p == 0u) {
            break;
        }
        last_cap_ptr = p;
        cap_allocs++;
    }
    CHECK(cap_allocs > 0u && cap_allocs < cap_total);
    CHECK(pVidMemAmountFree(cap_h) == cap_total - cap_allocs);
    /* Freeing at cap succeeds and allows another allocation. */
    pVidMemFree(cap_h, last_cap_ptr);
    CHECK(pVidMemAmountFree(cap_h) == cap_total - cap_allocs + 1u);
    CHECK(pVidMemAlloc(cap_h, 1u, 1u) != 0u);
    pVidMemFini(cap_h);

    CHECK(FreeLibrary(dd));
    puts("PASS zero_vid175");
    return 0;
}
