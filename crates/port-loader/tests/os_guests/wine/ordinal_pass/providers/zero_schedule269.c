// Win64 guest test for win32u WDDM 2.4+ hardware-queue present scheduling:
//   - NtDxgkSubmitPresentBltToHwQueue (D3DKMT_SUBMITPRESENTBLTTOHWQUEUE)
//   - NtDxgkSubmitPresentToHwQueue    (D3DKMT_SUBMITPRESENTTOHWQUEUE)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);
typedef ATOM (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HDC (WINAPI *GetDCFn)(HWND);
typedef int (WINAPI *ReleaseDCFn)(HWND, HDC);
typedef COLORREF (WINAPI *GetPixelFn)(HDC, int, int);

#define INVALID_PARAM  ((LONG)0xc000000d)
#define NOT_SUPPORTED  ((LONG)0xc00000bb)
#define ALLOC_BUSY     ((LONG)0xc01e0102)

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var != NULL)

static DefWinProcWFn g_def_wnd_proc = NULL;

static LRESULT CALLBACK sched_wnd_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wnd_proc ? g_def_wnd_proc(hwnd, msg, wp, lp) : 0;
}

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} AdapterInfo;

typedef struct {
    UINT count;
    AdapterInfo *items;
} EnumAdapters2Desc;

typedef struct {
    union {
        UINT adapter;
        void *pointer;
    };
    UINT flags;
    UINT device;
    void *commands;
    UINT size;
    void *allocations;
    UINT count;
    void *patches;
    UINT entries;
} CreateDeviceDesc;

typedef struct {
    UINT hDevice;
    UINT NodeOrdinal;
    UINT EngineAffinity;
    UINT Flags;
    UINT PrivateDriverDataSize;
    UINT Pad0;
    void *pPrivateDriverData;
    UINT hHwContext;
    UINT Pad1;
} CreateHwContextDesc;

typedef struct {
    UINT hHwContext;
    UINT Flags;
    UINT PrivateDriverDataSize;
    UINT Pad0;
    void *pPrivateDriverData;
    UINT hHwQueue;
    UINT hHwQueueProgressFence;
    void *HwQueueProgressFenceCPUVirtualAddress;
    UINT64 HwQueueProgressFenceGPUVirtualAddress;
} CreateHwQueueDesc;

typedef struct {
    UINT hDevice;
    UINT Pad0;
    UINT Type;
    UINT Flags;
    UINT64 InitialFenceValue;
    void *FenceValueCPUVirtualAddress;
    UINT64 FenceValueGPUVirtualAddress;
    BYTE Reserved[40];
    UINT SharedHandle;
    UINT Pad1;
    UINT hSyncObject;
    UINT Pad2;
} CreateSync2Desc;

typedef struct {
    UINT hHwQueue;
    UINT ObjectCount;
    const UINT *ObjectHandleArray;
    const UINT64 *FenceValueArray;
} SubmitWaitHwQueueDesc;

typedef struct {
    UINT hHwQueue;
    UINT Pad0;
    UINT64 HwQueueProgressFenceId;
    UINT64 CommandBuffer;
    UINT CommandLength;
    UINT PrivateDriverDataSize;
    void *pPrivateDriverData;
    UINT NumPrimaries;
    UINT Pad1;
    const UINT *WrittenPrimaries;
} SubmitCommandToHwQueueDesc;

typedef struct {
    UINT hDevice;
    UINT ObjectCount;
    const UINT *ObjectHandleArray;
    const UINT64 *FenceValueArray;
    UINT Flags;
    UINT Pad0;
} SignalCpuDesc;

typedef struct {
    UINT hDevice;
    UINT ObjectCount;
    const UINT *ObjectHandleArray;
    const UINT64 *FenceValueArray;
    HANDLE hAsyncEvent;
    UINT Flags;
    UINT Pad0;
} WaitCpuDesc;

typedef struct {
    UINT hDeviceOrContext;
    UINT Pad0;
    HWND hWindow;
    UINT VidPnSourceId;
    UINT hSource;
    UINT hDestination;
    UINT Color;
    RECT DstRect;
    RECT SrcRect;
    UINT SubRectCnt;
    UINT Pad1;
    const RECT *pSrcSubRects;
    UINT PresentCount;
    UINT FlipInterval;
    UINT Flags;
    UINT BroadcastContextCount;
    UINT BroadcastContext[64];
    HANDLE PresentLimitSemaphore;
} PresentPrefixDesc;

typedef struct {
    UINT hHwQueue;
    UINT Pad0;
    UINT64 HwQueueProgressFenceId;
    PresentPrefixDesc PrivatePresentData;
} SubmitPresentBltToHwQueueDesc;

typedef struct {
    const UINT *hHwQueues;
    PresentPrefixDesc PrivatePresentData;
} SubmitPresentToHwQueueDesc;

_Static_assert(sizeof(CreateHwContextDesc) == 40, "D3DKMT_CREATEHWCONTEXT size");
_Static_assert(offsetof(CreateHwContextDesc, hHwContext) == 32, "hHwContext offset");
_Static_assert(sizeof(CreateHwQueueDesc) == 48, "D3DKMT_CREATEHWQUEUE size");
_Static_assert(offsetof(CreateHwQueueDesc, hHwQueue) == 24, "hHwQueue offset");
_Static_assert(offsetof(CreateHwQueueDesc, hHwQueueProgressFence) == 28, "hHwQueueProgressFence offset");
_Static_assert(offsetof(CreateHwQueueDesc, HwQueueProgressFenceCPUVirtualAddress) == 32, "pf cpu va offset");
_Static_assert(sizeof(CreateSync2Desc) == 96, "D3DKMT_CREATESYNCHRONIZATIONOBJECT2 size");
_Static_assert(offsetof(CreateSync2Desc, hSyncObject) == 88, "hSyncObject offset");
_Static_assert(sizeof(SubmitWaitHwQueueDesc) == 24, "D3DKMT_SUBMITWAITFORSYNCOBJECTSTOHWQUEUE size");
_Static_assert(sizeof(SubmitCommandToHwQueueDesc) == 56, "D3DKMT_SUBMITCOMMANDTOHWQUEUE size");
_Static_assert(sizeof(SignalCpuDesc) == 32, "D3DKMT_SIGNALSYNCHRONIZATIONOBJECTFROMCPU size");
_Static_assert(sizeof(WaitCpuDesc) == 40, "D3DKMT_WAITFORSYNCHRONIZATIONOBJECTFROMCPU size");
_Static_assert(sizeof(PresentPrefixDesc) == 360, "D3DKMT_PRESENT common prefix size");
_Static_assert(offsetof(PresentPrefixDesc, hWindow) == 8, "hWindow offset");
_Static_assert(offsetof(PresentPrefixDesc, Color) == 28, "Color offset");
_Static_assert(offsetof(PresentPrefixDesc, DstRect) == 32, "DstRect offset");
_Static_assert(offsetof(PresentPrefixDesc, SubRectCnt) == 64, "SubRectCnt offset");
_Static_assert(offsetof(PresentPrefixDesc, pSrcSubRects) == 72, "pSrcSubRects offset");
_Static_assert(offsetof(PresentPrefixDesc, Flags) == 88, "Flags offset");
_Static_assert(offsetof(PresentPrefixDesc, BroadcastContextCount) == 92, "BroadcastContextCount offset");
_Static_assert(offsetof(PresentPrefixDesc, PresentLimitSemaphore) == 352, "PresentLimitSemaphore offset");
_Static_assert(sizeof(SubmitPresentBltToHwQueueDesc) == 376, "D3DKMT_SUBMITPRESENTBLTTOHWQUEUE size");
_Static_assert(offsetof(SubmitPresentBltToHwQueueDesc, HwQueueProgressFenceId) == 8, "HwQueueProgressFenceId offset");
_Static_assert(offsetof(SubmitPresentBltToHwQueueDesc, PrivatePresentData) == 16, "Blt PrivatePresentData offset");
_Static_assert(sizeof(SubmitPresentToHwQueueDesc) == 368, "D3DKMT_SUBMITPRESENTTOHWQUEUE size");
_Static_assert(offsetof(SubmitPresentToHwQueueDesc, PrivatePresentData) == 8, "HQ PrivatePresentData offset");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE gdi32 = LoadLibraryW(L"gdi32.dll");
    CHECK(win32u != NULL && user32 != NULL && gdi32 != NULL);
    CHECK(is_port_builtin(win32u) && is_port_builtin(user32) && is_port_builtin(gdi32));

    GET(win32u, KmtFn, submit_present_blt_hq, NtDxgkSubmitPresentBltToHwQueue);
    GET(win32u, KmtFn, submit_present_hq, NtDxgkSubmitPresentToHwQueue);
    GET(win32u, KmtFn, enum2, NtGdiDdDDIEnumAdapters2);
    GET(win32u, KmtFn, close_adapter, NtGdiDdDDICloseAdapter);
    GET(win32u, KmtFn, create_device, NtGdiDdDDICreateDevice);
    GET(win32u, KmtFn, destroy_device, NtGdiDdDDIDestroyDevice);
    GET(win32u, KmtFn, mark_error, NtGdiDdDDIMarkDeviceAsError);
    GET(win32u, KmtFn, create_hw_ctx, NtGdiDdDDICreateHwContext);
    GET(win32u, KmtFn, destroy_hw_ctx, NtGdiDdDDIDestroyHwContext);
    GET(win32u, KmtFn, create_hw_q, NtGdiDdDDICreateHwQueue);
    GET(win32u, KmtFn, destroy_hw_q, NtGdiDdDDIDestroyHwQueue);
    GET(win32u, KmtFn, create_sync2, NtGdiDdDDICreateSynchronizationObject2);
    GET(win32u, KmtFn, submit_wait_hq, NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue);
    GET(win32u, KmtFn, submit_cmd_hq, NtGdiDdDDISubmitCommandToHwQueue);
    GET(win32u, KmtFn, signal_cpu, NtGdiDdDDISignalSynchronizationObjectFromCpu);
    GET(win32u, KmtFn, wait_cpu, NtGdiDdDDIWaitForSynchronizationObjectFromCpu);

    GET(user32, RegClassExWFn, pRegisterClassExW, RegisterClassExW);
    GET(user32, UnregClassWFn, pUnregisterClassW, UnregisterClassW);
    GET(user32, CreateWinExWFn, pCreateWindowExW, CreateWindowExW);
    GET(user32, DestroyWinFn, pDestroyWindow, DestroyWindow);
    GET(user32, DefWinProcWFn, pDefWindowProcW, DefWindowProcW);
    GET(user32, GetDCFn, pGetDC, GetDC);
    GET(user32, ReleaseDCFn, pReleaseDC, ReleaseDC);
    GET(gdi32, GetPixelFn, pGetPixel, GetPixel);
    g_def_wnd_proc = pDefWindowProcW;

    // 1. Null, unmapped, and guard-page straddling rejections.
    SetLastError(0x5269u);
    CHECK(submit_present_blt_hq(NULL) == INVALID_PARAM);
    CHECK(submit_present_hq(NULL) == INVALID_PARAM);
    CHECK(submit_present_blt_hq((void *)(uintptr_t)0x1000u) == INVALID_PARAM);
    CHECK(submit_present_hq((void *)(uintptr_t)0x1000u) == INVALID_PARAM);
    CHECK(GetLastError() == 0x5269u);

    BYTE *guard = (BYTE *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard + 0x4000, 0x4000, PAGE_NOACCESS, &old_prot) != 0);
    CHECK(submit_present_blt_hq(guard + 0x4000 - 32) == INVALID_PARAM);
    CHECK(submit_present_hq(guard + 0x4000 - 32) == INVALID_PARAM);

    AdapterInfo adapter_info;
    memset(&adapter_info, 0, sizeof(adapter_info));
    EnumAdapters2Desc e2 = { 1, &adapter_info };
    CHECK(enum2(&e2) == 0);
    if (e2.count == 1) {
        CHECK(adapter_info.handle != 0);

        CreateDeviceDesc d1, d2;
        memset(&d1, 0, sizeof(d1));
        memset(&d2, 0, sizeof(d2));
        d1.adapter = adapter_info.handle;
        d2.adapter = adapter_info.handle;
        CHECK(create_device(&d1) == 0 && d1.device != 0);
        CHECK(create_device(&d2) == 0 && d2.device != 0);

        CreateHwContextDesc hc1, hc2;
        memset(&hc1, 0, sizeof(hc1));
        memset(&hc2, 0, sizeof(hc2));
        hc1.hDevice = d1.device;
        hc2.hDevice = d2.device;
        CHECK(create_hw_ctx(&hc1) == 0 && hc1.hHwContext != 0);
        CHECK(create_hw_ctx(&hc2) == 0 && hc2.hHwContext != 0);

        CreateHwQueueDesc hq1, hq1b, hq2, hq_other;
        memset(&hq1, 0, sizeof(hq1));
        memset(&hq1b, 0, sizeof(hq1b));
        memset(&hq2, 0, sizeof(hq2));
        memset(&hq_other, 0, sizeof(hq_other));
        hq1.hHwContext = hc1.hHwContext;
        hq1b.hHwContext = hc1.hHwContext;
        hq2.hHwContext = hc1.hHwContext;
        hq_other.hHwContext = hc2.hHwContext;
        CHECK(create_hw_q(&hq1) == 0 && hq1.hHwQueue != 0 && hq1.hHwQueueProgressFence != 0);
        CHECK(create_hw_q(&hq1b) == 0 && hq1b.hHwQueue != 0);
        CHECK(create_hw_q(&hq2) == 0 && hq2.hHwQueue != 0 && hq2.hHwQueueProgressFence != 0);
        CHECK(create_hw_q(&hq_other) == 0 && hq_other.hHwQueue != 0);

        volatile UINT64 *pf1 = (volatile UINT64 *)hq1.HwQueueProgressFenceCPUVirtualAddress;
        volatile UINT64 *pf2 = (volatile UINT64 *)hq2.HwQueueProgressFenceCPUVirtualAddress;
        CHECK(pf1 != NULL && pf2 != NULL && *pf1 == 0 && *pf2 == 0);

        // Create a non-native WS_CHILD window (always virtual GDI surface) plus a message-only window.
        HINSTANCE hinst = GetModuleHandleW(NULL);
        WNDCLASSEXW wc;
        memset(&wc, 0, sizeof(wc));
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = sched_wnd_proc;
        wc.hInstance = hinst;
        wc.lpszClassName = L"ZeroSchedule269Wnd";
        CHECK(pRegisterClassExW(&wc) != 0);

        HWND parent = pCreateWindowExW(
            0, wc.lpszClassName, L"SchedParent", WS_POPUP | WS_VISIBLE,
            0, 0, 128, 128, NULL, NULL, hinst, NULL);
        CHECK(parent != NULL);
        HWND hwnd = pCreateWindowExW(
            0, wc.lpszClassName, L"SchedChild", WS_CHILD | WS_VISIBLE,
            0, 0, 64, 64, parent, NULL, hinst, NULL);
        CHECK(hwnd != NULL);
        HWND msg_only = pCreateWindowExW(
            0, wc.lpszClassName, L"SchedMsg", 0,
            0, 0, 16, 16, (HWND)(intptr_t)-3, NULL, hinst, NULL);
        CHECK(msg_only != NULL);

        HDC dc = pGetDC(hwnd);
        CHECK(dc != NULL);
        COLORREF baseline = pGetPixel(dc, 10, 10);
        CHECK(baseline != CLR_INVALID);

        // 2. Negative & atomic validation on unaligned SubmitPresentBltToHwQueue packet.
        RECT rects[2] = { { 0, 0, 14, 14 }, { 40, 30, 34, 36 } }; // second rect inverted
        BYTE blt_raw[sizeof(SubmitPresentBltToHwQueueDesc) + 2];
        memset(blt_raw, 0x5a, sizeof(blt_raw));
        SubmitPresentBltToHwQueueDesc blt;
        memset(&blt, 0, sizeof(blt));
        blt.hHwQueue = hq1.hHwQueue;
        blt.HwQueueProgressFenceId = 5ULL;
        blt.PrivatePresentData.hDeviceOrContext = d2.device; // mismatched device
        blt.PrivatePresentData.hWindow = hwnd;
        blt.PrivatePresentData.Color = 0xff112233u;
        blt.PrivatePresentData.DstRect.left = 8;
        blt.PrivatePresentData.DstRect.top = 8;
        blt.PrivatePresentData.DstRect.right = 48;
        blt.PrivatePresentData.DstRect.bottom = 48;
        blt.PrivatePresentData.SubRectCnt = 2;
        blt.PrivatePresentData.pSrcSubRects = rects;
        blt.PrivatePresentData.Flags = 0x42u; // ColorFill | DstRectValid
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);
        CHECK(*pf1 == 0 && pGetPixel(dc, 10, 10) == baseline);

        // Fix owner to 0; inverted second dirty rect must fail atomically (zero pixels, zero fence).
        blt.PrivatePresentData.hDeviceOrContext = 0;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);
        CHECK(*pf1 == 0 && pGetPixel(dc, 10, 10) == baseline);

        // Fix second dirty rect; verify message-only HWND, invalid flags, straddling rects, and unsupported modes.
        rects[1].left = 30;
        rects[1].top = 30;
        rects[1].right = 38;
        rects[1].bottom = 38;

        blt.PrivatePresentData.hWindow = msg_only;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);

        blt.PrivatePresentData.hWindow = hwnd;
        blt.PrivatePresentData.pSrcSubRects = (const RECT *)(guard + 0x4000 - 8);
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);
        blt.PrivatePresentData.pSrcSubRects = rects;

        blt.PrivatePresentData.Flags = 0u;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);
        blt.PrivatePresentData.Flags = 3u; // Blt | ColorFill
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);
        blt.PrivatePresentData.Flags = 1u; // Blt unsupported
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == NOT_SUPPORTED);
        blt.PrivatePresentData.Flags = 4u; // Flip unsupported
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == NOT_SUPPORTED);
        blt.PrivatePresentData.Flags = 0x42u;
        blt.PrivatePresentData.BroadcastContextCount = 1;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == NOT_SUPPORTED);
        blt.PrivatePresentData.BroadcastContextCount = 65;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);
        blt.PrivatePresentData.BroadcastContextCount = 0;
        blt.PrivatePresentData.PresentLimitSemaphore = (HANDLE)(uintptr_t)0x10u;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == NOT_SUPPORTED);
        blt.PrivatePresentData.PresentLimitSemaphore = NULL;
        CHECK(*pf1 == 0 && pGetPixel(dc, 10, 10) == baseline);

        // 3. Real scheduling consumers: async CPU waiter + cross-queue hq2 waiter + busy gate on hq1.
        HANDLE wake_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(wake_ev != NULL);
        UINT64 target5 = 5ULL;
        WaitCpuDesc wcpu;
        memset(&wcpu, 0, sizeof(wcpu));
        wcpu.hDevice = d1.device;
        wcpu.ObjectCount = 1;
        wcpu.ObjectHandleArray = &hq1.hHwQueueProgressFence;
        wcpu.FenceValueArray = &target5;
        wcpu.hAsyncEvent = wake_ev;
        CHECK(wait_cpu(&wcpu) == 0);
        CHECK(WaitForSingleObject(wake_ev, 0) == WAIT_TIMEOUT);

        SubmitWaitHwQueueDesc sw2 = { hq2.hHwQueue, 1, &hq1.hHwQueueProgressFence, &target5 };
        CHECK(submit_wait_hq(&sw2) == 0);
        SubmitCommandToHwQueueDesc sh2;
        memset(&sh2, 0, sizeof(sh2));
        sh2.hHwQueue = hq2.hHwQueue;
        sh2.HwQueueProgressFenceId = 9ULL;
        CHECK(submit_cmd_hq(&sh2) == 0);
        CHECK(*pf2 == 0);

        // Create gate fence and enqueue a Wait on hq1 -> both present calls must return ALLOC_BUSY.
        CreateSync2Desc gate;
        memset(&gate, 0, sizeof(gate));
        gate.hDevice = d1.device;
        gate.Type = 5; // D3DDDI_MONITORED_FENCE
        gate.InitialFenceValue = 0;
        CHECK(create_sync2(&gate) == 0 && gate.hSyncObject != 0);
        UINT64 gate_val = 1ULL;
        SubmitWaitHwQueueDesc sw1 = { hq1.hHwQueue, 1, &gate.hSyncObject, &gate_val };
        CHECK(submit_wait_hq(&sw1) == 0);

        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == ALLOC_BUSY);

        SubmitPresentToHwQueueDesc hqp_busy;
        memset(&hqp_busy, 0, sizeof(hqp_busy));
        hqp_busy.hHwQueues = &hq1.hHwQueue;
        hqp_busy.PrivatePresentData = blt.PrivatePresentData;
        CHECK(submit_present_hq(&hqp_busy) == ALLOC_BUSY);
        CHECK(*pf1 == 0 && *pf2 == 0);
        CHECK(pGetPixel(dc, 10, 10) == baseline);
        CHECK(WaitForSingleObject(wake_ev, 0) == WAIT_TIMEOUT);

        // Signal gate -> hq1 unblocks -> SubmitPresentBltToHwQueue paints, advances pf1=5, wakes CPU & hq2!
        SignalCpuDesc sig = { d1.device, 1, &gate.hSyncObject, &gate_val, 0, 0 };
        CHECK(signal_cpu(&sig) == 0);

        SetLastError(0x7269u);
        CHECK(submit_present_blt_hq(blt_raw + 1) == 0);
        CHECK(GetLastError() == 0x7269u);
        CHECK(blt_raw[0] == 0x5a && blt_raw[sizeof(blt_raw) - 1] == 0x5a);
        CHECK(*pf1 == 5ULL);
        CHECK(WaitForSingleObject(wake_ev, 0) == WAIT_OBJECT_0);
        CHECK(*pf2 == 9ULL);
        CHECK(pGetPixel(dc, 10, 10) == 0x00332211u);
        CHECK(pGetPixel(dc, 32, 32) == 0x00332211u);
        CHECK(pGetPixel(dc, 7, 7) == baseline);
        CHECK(CloseHandle(wake_ev));

        // Monotonic fence regression rejected by both SubmitPresentBltToHwQueue and SubmitCommandToHwQueue.
        blt.HwQueueProgressFenceId = 4ULL;
        blt.PrivatePresentData.Color = 0xffaabbccu;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);
        CHECK(pGetPixel(dc, 10, 10) == 0x00332211u);
        SubmitCommandToHwQueueDesc sh1;
        memset(&sh1, 0, sizeof(sh1));
        sh1.hHwQueue = hq1.hHwQueue;
        sh1.HwQueueProgressFenceId = 4ULL;
        CHECK(submit_cmd_hq(&sh1) == INVALID_PARAM);

        // Explicit hDevice and hHwContext in PrivatePresentData.hDeviceOrContext both work.
        blt.HwQueueProgressFenceId = 6ULL;
        blt.PrivatePresentData.hDeviceOrContext = d1.device;
        blt.PrivatePresentData.Color = 0xff445566u;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == 0);
        CHECK(*pf1 == 6ULL && pGetPixel(dc, 10, 10) == 0x00665544u);

        blt.HwQueueProgressFenceId = 7ULL;
        blt.PrivatePresentData.hDeviceOrContext = hc1.hHwContext;
        blt.PrivatePresentData.Color = 0xff778899u;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == 0);
        CHECK(*pf1 == 7ULL && pGetPixel(dc, 10, 10) == 0x00998877u);

        // 4. NtDxgkSubmitPresentToHwQueue: unaligned packet & hHwQueues, broadcast/dup/cross-device checks, positive fill.
        BYTE q_raw[10];
        memset(q_raw, 0x3c, sizeof(q_raw));
        memcpy(q_raw + 1, &hq1.hHwQueue, 4);
        memcpy(q_raw + 5, &hq1.hHwQueue, 4);

        BYTE hqp_raw[sizeof(SubmitPresentToHwQueueDesc) + 2];
        memset(hqp_raw, 0xa5, sizeof(hqp_raw));
        SubmitPresentToHwQueueDesc hqp;
        memset(&hqp, 0, sizeof(hqp));
        hqp.hHwQueues = (const UINT *)(q_raw + 1);
        hqp.PrivatePresentData = blt.PrivatePresentData;
        hqp.PrivatePresentData.Color = 0xff123456u;
        hqp.PrivatePresentData.SubRectCnt = 1;
        hqp.PrivatePresentData.BroadcastContextCount = 1;
        memcpy(hqp_raw + 1, &hqp, sizeof(hqp));
        // Duplicate queue handle -> INVALID.
        CHECK(submit_present_hq(hqp_raw + 1) == INVALID_PARAM);
        // Cross-device broadcast queue -> INVALID.
        memcpy(q_raw + 5, &hq_other.hHwQueue, 4);
        CHECK(submit_present_hq(hqp_raw + 1) == INVALID_PARAM);
        // Distinct same-device broadcast queues -> NOT_SUPPORTED.
        memcpy(q_raw + 5, &hq1b.hHwQueue, 4);
        CHECK(submit_present_hq(hqp_raw + 1) == NOT_SUPPORTED);
        // Straddling hHwQueues pointer -> INVALID.
        hqp.PrivatePresentData.BroadcastContextCount = 0;
        hqp.hHwQueues = (const UINT *)(guard + 0x4000 - 2);
        memcpy(hqp_raw + 1, &hqp, sizeof(hqp));
        CHECK(submit_present_hq(hqp_raw + 1) == INVALID_PARAM);

        // Valid single-queue ColorFill without DstRectValid (clips to client bounds).
        hqp.hHwQueues = (const UINT *)(q_raw + 1);
        hqp.PrivatePresentData.Flags = 0x02u;
        memcpy(hqp_raw + 1, &hqp, sizeof(hqp));
        SetLastError(0x8269u);
        CHECK(submit_present_hq(hqp_raw + 1) == 0);
        CHECK(GetLastError() == 0x8269u);
        CHECK(hqp_raw[0] == 0xa5 && hqp_raw[sizeof(hqp_raw) - 1] == 0xa5);
        CHECK(pGetPixel(dc, 2, 2) == 0x00563412u);
        CHECK(pGetPixel(dc, 10, 10) == 0x00563412u);

        // 5. Teardown: destroyed window, destroyed queue, and MarkDeviceAsError reject calls cleanly.
        CHECK(pReleaseDC(hwnd, dc) != 0);
        CHECK(pDestroyWindow(msg_only));
        CHECK(pDestroyWindow(hwnd));
        CHECK(pDestroyWindow(parent));
        CHECK(pUnregisterClassW(wc.lpszClassName, hinst));

        blt.HwQueueProgressFenceId = 8ULL;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);
        CHECK(*pf1 == 7ULL);
        CHECK(submit_present_hq(hqp_raw + 1) == INVALID_PARAM);

        CHECK(destroy_hw_q(&hq1.hHwQueue) == 0);
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);
        CHECK(submit_present_hq(hqp_raw + 1) == INVALID_PARAM);

        UINT stop_pkt[2] = { d2.device, 0x80000000u };
        CHECK(mark_error(stop_pkt) == 0);
        blt.hHwQueue = hq_other.hHwQueue;
        blt.HwQueueProgressFenceId = 1ULL;
        blt.PrivatePresentData.hDeviceOrContext = 0;
        memcpy(blt_raw + 1, &blt, sizeof(blt));
        CHECK(submit_present_blt_hq(blt_raw + 1) == INVALID_PARAM);

        CHECK(destroy_hw_ctx(&hc1.hHwContext) == 0);
        CHECK(destroy_device(&d2.device) == 0);
        CHECK(destroy_device(&d1.device) == 0);
        CHECK(close_adapter(&adapter_info.handle) == 0);
    }

    CHECK(VirtualFree(guard, 0, MEM_RELEASE) != 0);
    puts("PASS zero_schedule269");
    return 0;
}
