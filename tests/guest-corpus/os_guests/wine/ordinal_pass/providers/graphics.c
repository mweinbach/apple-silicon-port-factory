// Win64 guest test for graphics exception replacements:
// - d3d11.dll!D3DKMTSetDisplayPrivateDriverFormat
// - ddraw.dll!VidMemAlloc, HeapVidMemAllocAligned, VidMemFree,
//             DDHAL32_VidMemAlloc, DDHAL32_VidMemFree
#undef _WIN32_WINNT
#include "check.h"
#include <ddraw.h>
#include <ddrawi.h>
#include <dmemmgr.h>

typedef LONG NTSTATUS;
#ifndef STATUS_SUCCESS
#define STATUS_SUCCESS ((NTSTATUS)0x00000000L)
#endif
#define KMT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)
#define STATUS_NOT_SUPPORTED ((NTSTATUS)0xC00000BBL)
#define STATUS_GRAPHICS_NOT_EXCLUSIVE_MODE_OWNER ((NTSTATUS)0xC01E0000L)
#define STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_SOURCE ((NTSTATUS)0xC01E0304L)

typedef struct {
    UINT hDevice;
    UINT VidPnSourceId;
    UINT PrivateDriverFormatAttribute;
} kmt_set_priv_fmt_t;

typedef struct {
    WCHAR DeviceName[32];
    UINT hAdapter;
    LUID AdapterLuid;
    UINT VidPnSourceId;
} kmt_open_gdi_t;

typedef struct {
    UINT hAdapter;
    UINT pad0;
    UINT Flags;
    UINT hDevice;
    void *pCommandBuffer;
    UINT CommandBufferSize;
    UINT pad1;
    void *pAllocationList;
    UINT AllocationListSize;
    UINT pad2;
    void *pPatchLocationList;
    UINT PatchLocationListSize;
    UINT pad3;
} kmt_create_dev_t;

typedef struct {
    UINT hDevice;
    UINT pad;
    const UINT *pType;
    const UINT *pVidPnSourceId;
    UINT VidPnSourceCount;
} kmt_set_owner_t;

typedef NTSTATUS (WINAPI *kmt_fn)(void *);
typedef FLATPTR (WINAPI *vidmem_alloc_fn)(LPVMEMHEAP, DWORD, DWORD);
typedef FLATPTR (WINAPI *heap_alloc_aligned_fn)(LPVIDMEM, DWORD, DWORD, LPSURFACEALIGNMENT, LPLONG);
typedef void (WINAPI *vidmem_free_fn)(LPVMEMHEAP, FLATPTR);
typedef FLATPTR (WINAPI *ddhal_alloc_fn)(LPDDRAWI_DIRECTDRAW_GBL, int, DWORD, DWORD);
typedef void (WINAPI *ddhal_free_fn)(LPDDRAWI_DIRECTDRAW_GBL, int, FLATPTR);

static int test_d3d11_kmt(void) {
    HMODULE d3d11 = LoadLibraryA("d3d11.dll");
    CHECK(d3d11 != NULL);
    kmt_fn set_fmt = (kmt_fn)(void *)GetProcAddress(d3d11, "D3DKMTSetDisplayPrivateDriverFormat");
    kmt_fn open_gdi = (kmt_fn)(void *)GetProcAddress(d3d11, "D3DKMTOpenAdapterFromGdiDisplayName");
    kmt_fn create_dev = (kmt_fn)(void *)GetProcAddress(d3d11, "D3DKMTCreateDevice");
    kmt_fn destroy_dev = (kmt_fn)(void *)GetProcAddress(d3d11, "D3DKMTDestroyDevice");
    kmt_fn close_adapter = (kmt_fn)(void *)GetProcAddress(d3d11, "D3DKMTCloseAdapter");
    kmt_fn set_owner = (kmt_fn)(void *)GetProcAddress(d3d11, "D3DKMTSetVidPnSourceOwner");
    CHECK(set_fmt && open_gdi && create_dev && destroy_dev && close_adapter && set_owner);

    CHECK(set_fmt(NULL) == KMT_STATUS_INVALID_PARAMETER);
    kmt_set_priv_fmt_t bogus = {0x12345678u, 0u, 0u};
    CHECK(set_fmt(&bogus) == KMT_STATUS_INVALID_PARAMETER);

    kmt_open_gdi_t open;
    memset(&open, 0, sizeof(open));
    wcscpy(open.DeviceName, L"\\\\.\\DISPLAY1");
    if (open_gdi(&open) != STATUS_SUCCESS) {
        // Headless environment without adapter LUID.
        return 0;
    }

    kmt_create_dev_t dev;
    memset(&dev, 0, sizeof(dev));
    dev.hAdapter = open.hAdapter;
    CHECK(create_dev(&dev) == STATUS_SUCCESS && dev.hDevice != 0);

    // Unaligned 12-byte packet buffer.
    BYTE raw[16];
    memset(raw, 0xaa, sizeof(raw));
    kmt_set_priv_fmt_t pkt = {dev.hDevice, 0xFFFFFFFFu, 0u};
    memcpy(raw + 1, &pkt, sizeof(pkt));
    CHECK(set_fmt(raw + 1) == STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_SOURCE);

    pkt.VidPnSourceId = 0;
    memcpy(raw + 1, &pkt, sizeof(pkt));
    CHECK(set_fmt(raw + 1) == STATUS_GRAPHICS_NOT_EXCLUSIVE_MODE_OWNER);

    // Acquire exclusive ownership on VidPN source 0.
    UINT mode = 2u; // D3DKMT_VIDPNSOURCEOWNER_EXCLUSIVE
    UINT src = 0u;
    kmt_set_owner_t owner = {dev.hDevice, 0, &mode, &src, 1};
    CHECK(set_owner(&owner) == STATUS_SUCCESS);

    pkt.PrivateDriverFormatAttribute = 0;
    memcpy(raw + 1, &pkt, sizeof(pkt));
    CHECK(set_fmt(raw + 1) == STATUS_SUCCESS);

    pkt.PrivateDriverFormatAttribute = 7;
    memcpy(raw + 1, &pkt, sizeof(pkt));
    CHECK(set_fmt(raw + 1) == STATUS_NOT_SUPPORTED);

    CHECK(destroy_dev(&dev.hDevice) == STATUS_SUCCESS);
    CHECK(close_adapter(&open.hAdapter) == STATUS_SUCCESS);
    return 0;
}

static int test_ddraw_vidmem(void) {
    HMODULE ddraw = LoadLibraryA("ddraw.dll");
    CHECK(ddraw != NULL);
    vidmem_alloc_fn vm_alloc = (vidmem_alloc_fn)(void *)GetProcAddress(ddraw, "VidMemAlloc");
    heap_alloc_aligned_fn vm_alloc_aligned = (heap_alloc_aligned_fn)(void *)GetProcAddress(ddraw, "HeapVidMemAllocAligned");
    vidmem_free_fn vm_free = (vidmem_free_fn)(void *)GetProcAddress(ddraw, "VidMemFree");
    ddhal_alloc_fn hal_alloc = (ddhal_alloc_fn)(void *)GetProcAddress(ddraw, "DDHAL32_VidMemAlloc");
    ddhal_free_fn hal_free = (ddhal_free_fn)(void *)GetProcAddress(ddraw, "DDHAL32_VidMemFree");
    CHECK(vm_alloc && vm_alloc_aligned && vm_free && hal_alloc && hal_free);

    // Error paths.
    CHECK(vm_alloc(NULL, 64, 1) == 0);
    CHECK(vm_alloc_aligned(NULL, 64, 1, NULL, NULL) == 0);
    CHECK(hal_alloc(NULL, 0, 64, 1) == 0);

    // Linear heap at an unaligned address (+1).
    BYTE heap_raw[sizeof(VMEMHEAP) + 8];
    memset(heap_raw, 0, sizeof(heap_raw));
    LPVMEMHEAP heap = (LPVMEMHEAP)(heap_raw + 1);
    VMEML root_free;
    memset(&root_free, 0, sizeof(root_free));
    root_free.ptr = (FLATPTR)0x10000003ull;
    root_free.size = 4096;

    VMEMHEAP init_heap;
    memset(&init_heap, 0, sizeof(init_heap));
    init_heap.dwFlags = VMEMHEAP_LINEAR;
    init_heap.freeList = &root_free;
    init_heap.dwTotalSize = 4096;
    memcpy(heap, &init_heap, sizeof(init_heap));

    VIDMEM vm;
    memset(&vm, 0, sizeof(vm));
    vm.dwFlags = VIDMEM_ISLINEAR;
    vm.fpStart = root_free.ptr;
    vm.fpEnd = root_free.ptr + 4095;
    vm.lpHeap = heap;

    SURFACEALIGNMENT align;
    memset(&align, 0, sizeof(align));
    align.Linear.dwStartAlignment = 64;
    align.Linear.dwPitchAlignment = 32;

    BYTE pitch_raw[8];
    memset(pitch_raw, 0x55, sizeof(pitch_raw));
    LONG *unaligned_pitch = (LONG *)(pitch_raw + 1);
    FLATPTR p1 = vm_alloc_aligned(&vm, 100, 4, &align, unaligned_pitch);
    LONG got_pitch = 0;
    memcpy(&got_pitch, unaligned_pitch, sizeof(got_pitch));
    CHECK(p1 != 0 && (p1 % 64) == 0 && got_pitch == 128);
    CHECK(pitch_raw[0] == 0x55 && pitch_raw[5] == 0x55);

    // DDHAL32_VidMemAlloc / DDHAL32_VidMemFree through DDRAWI_DIRECTDRAW_GBL.
    static DDRAWI_DIRECTDRAW_GBL gbl;
    memset(&gbl, 0, sizeof(gbl));
    gbl.vmiData.dwNumHeaps = 1;
    gbl.vmiData.pvmList = &vm;
    CHECK(hal_alloc(&gbl, -1, 64, 1) == 0);
    CHECK(hal_alloc(&gbl, 1, 64, 1) == 0);
    FLATPTR p2 = hal_alloc(&gbl, 0, 256, 2);
    CHECK(p2 == p1 + 512);

    hal_free(&gbl, 0, p2);
    vm_free(heap, p1);
    VMEMHEAP after;
    memcpy(&after, heap, sizeof(after));
    CHECK(after.allocList == NULL);
    CHECK(after.dwCoalesceCount >= 2);
    CHECK(after.freeList != NULL);
    VMEML merged;
    memcpy(&merged, after.freeList, sizeof(merged));
    CHECK(merged.ptr == (FLATPTR)0x10000003ull && merged.size == 4096 && merged.next == NULL);

    // Rectangular heap test.
    VMEMHEAP rect_heap;
    memset(&rect_heap, 0, sizeof(rect_heap));
    VMEMR rect_root;
    memset(&rect_root, 0, sizeof(rect_root));
    rect_root.ptr = (FLATPTR)0x20000000ull;
    rect_root.pBits = rect_root.ptr;
    rect_root.cx = 512;
    rect_root.cy = 256;
    rect_root.size = 512 * 256;
    rect_heap.dwFlags = VMEMHEAP_RECTANGULAR;
    rect_heap.stride = 512;
    rect_heap.freeList = &rect_root;

    FLATPTR r1 = vm_alloc(&rect_heap, 128, 64);
    FLATPTR r2 = vm_alloc(&rect_heap, 128, 64);
    CHECK(r1 != 0 && r2 != 0 && r1 != r2);
    vm_free(&rect_heap, r2);
    vm_free(&rect_heap, r1);
    CHECK(rect_heap.allocList == NULL && rect_heap.dwCoalesceCount >= 1);
    return 0;
}

int main(void) {
    CHECK(test_d3d11_kmt() == 0);
    CHECK(test_ddraw_vidmem() == 0);
    puts("PASS graphics");
    return 0;
}
