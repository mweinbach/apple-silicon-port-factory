#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <d3d12.h>
#include <mfd3d12.h>
#include <mfapi.h>

/* Guest-only D3D12 device, fences and command queue. No GPU is opened. */
static const GUID sync_iid = {0x802302b0, 0x82de, 0x45e1, {0xb4, 0x21, 0xf1, 0x9e, 0xe5, 0xbd, 0xaf, 0x23}};
static const GUID command_iid = {
    0x09d0f835, 0x92ff, 0x4e53, {0x8e, 0xfa, 0x40, 0xfa, 0xa5, 0x51, 0xf2, 0x33}};
static const GUID fence_iid = {0x0a753dcf, 0xc4d8, 0x4b91, {0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76}};
static volatile LONG device_refs = 1;
static volatile LONG live_fences;
static HANDLE disposed;
static void notify_if_released(void) {
    if (InterlockedCompareExchange(&device_refs, 0, 0) == 1 &&
        InterlockedCompareExchange(&live_fences, 0, 0) == 0)
        SetEvent(disposed);
}
static ULONG WINAPI device_add(ID3D12Device *self) {
    (void)self;
    return InterlockedIncrement(&device_refs);
}
static ULONG WINAPI device_release(ID3D12Device *self) {
    (void)self;
    LONG left = InterlockedDecrement(&device_refs);
    if (left == 1)
        notify_if_released();
    return left;
}

typedef struct {
    ID3D12Fence base;
    volatile LONG refs;
    UINT64 completed;
    UINT64 target;
    HANDLE event;
} GuestFence;

static GuestFence fences[4];
static unsigned issued;
static ULONG WINAPI fence_add(ID3D12Fence *self) {
    return InterlockedIncrement(&((GuestFence *)self)->refs);
}
static ULONG WINAPI fence_release(ID3D12Fence *self) {
    LONG left = InterlockedDecrement(&((GuestFence *)self)->refs);
    if (!left && !InterlockedDecrement(&live_fences))
        notify_if_released();
    return left;
}
static HRESULT WINAPI arm(ID3D12Fence *self, UINT64 target, HANDLE event) {
    GuestFence *f = (GuestFence *)self;
    if (target <= f->completed)
        return (!event || SetEvent(event)) ? S_OK : E_FAIL;
    if (!event || f->event)
        return E_INVALIDARG;
    f->target = target;
    f->event = event;
    return S_OK;
}
static ID3D12FenceVtbl fence_vtbl = {
    .AddRef = fence_add,
    .Release = fence_release,
    .SetEventOnCompletion = arm,
};
static HRESULT WINAPI create_fence(ID3D12Device *self, UINT64 initial, D3D12_FENCE_FLAGS flags, REFIID iid,
                                   void **out) {
    (void)self;
    if (!out || !iid || initial || flags != D3D12_FENCE_FLAG_SHARED ||
        memcmp(iid, &fence_iid, sizeof(GUID)) || issued >= 4)
        return E_INVALIDARG;
    GuestFence *f = &fences[issued++];
    f->base.lpVtbl = &fence_vtbl;
    f->refs = 1;
    InterlockedIncrement(&live_fences);
    *out = f;
    return S_OK;
}
static ID3D12DeviceVtbl device_vtbl = {
    .AddRef = device_add,
    .Release = device_release,
    .CreateFence = create_fence,
};
static ID3D12Device device = {&device_vtbl};

static ID3D12Fence *waiting;
static UINT64 wait_for;
static int reject_queue;
static ID3D12Fence *sent[4];
static UINT64 generations[4];
static unsigned signals;
static HRESULT WINAPI enqueue(ID3D12CommandQueue *self, ID3D12Fence *fence, UINT64 value) {
    (void)self;
    if (reject_queue || !fence || signals >= 4)
        return E_INVALIDARG;
    ID3D12Fence_AddRef(fence);
    sent[signals] = fence;
    generations[signals++] = value;
    return S_OK;
}
static HRESULT WINAPI queue_wait(ID3D12CommandQueue *self, ID3D12Fence *fence, UINT64 value) {
    (void)self;
    waiting = fence;
    wait_for = value;
    return S_OK;
}
static ID3D12CommandQueueVtbl queue_vtbl = {.Signal = enqueue, .Wait = queue_wait};
static ID3D12CommandQueue queue = {&queue_vtbl};
static BOOL complete(unsigned index) {
    GuestFence *f = (GuestFence *)sent[index];
    if (!f)
        return FALSE;
    f->completed = generations[index];
    if (f->event && f->completed >= f->target) {
        if (!SetEvent(f->event))
            return FALSE;
        f->event = NULL;
    }
    ID3D12Fence_Release(sent[index]);
    sent[index] = NULL;
    return TRUE;
}

typedef HRESULT(WINAPI *Create)(ID3D12Device *, REFIID, void **);
typedef HRESULT(WINAPI *Startup)(ULONG, DWORD);
typedef HRESULT(WINAPI *Shutdown)(void);

int main(void) {
    HMODULE mf = LoadLibraryA("mfplat.dll");
    CHECK(mf);
    Create create = (Create)GetProcAddress(mf, "MFCreateD3D12SynchronizationObject");
    Startup startup = (Startup)GetProcAddress(mf, "MFStartup");
    Shutdown shutdown = (Shutdown)GetProcAddress(mf, "MFShutdown");
    CHECK(create && startup && shutdown);
    disposed = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(disposed);
    IMFD3D12SynchronizationObject *sync = NULL;
    IMFD3D12SynchronizationObjectCommands *cmd = NULL;
    CHECK(create(&device, &sync_iid, NULL) == E_INVALIDARG);
    CHECK(create(&device, &command_iid, (void **)&cmd) == S_OK && cmd);
    CHECK(IMFD3D12SynchronizationObjectCommands_QueryInterface(cmd, &sync_iid, (void **)&sync) == S_OK);
    CHECK(issued == 1 && device_refs == 2 && fences[0].refs == 1);
    HANDLE ready = CreateEventW(NULL, FALSE, FALSE, NULL);
    HANDLE done = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ready && done);
    CHECK(IMFD3D12SynchronizationObjectCommands_EnqueueResourceReady(cmd, NULL) == E_INVALIDARG);
    reject_queue = 1;
    CHECK(IMFD3D12SynchronizationObjectCommands_EnqueueResourceReady(cmd, &queue) == E_INVALIDARG);
    reject_queue = 0;
    CHECK(IMFD3D12SynchronizationObjectCommands_EnqueueResourceReadyWait(cmd, &queue) == S_OK);
    CHECK(IMFD3D12SynchronizationObjectCommands_SignalEventOnResourceReady(cmd, ready) == S_OK);
    CHECK(IMFD3D12SynchronizationObjectCommands_EnqueueResourceReady(cmd, &queue) == S_OK);
    CHECK(signals == 1 && sent[0] == waiting && wait_for == 1 && generations[0] == 1);
    CHECK(WaitForSingleObject(ready, 0) == WAIT_TIMEOUT);
    CHECK(complete(0) && WaitForSingleObject(ready, 0) == WAIT_OBJECT_0);
    CHECK(IMFD3D12SynchronizationObjectCommands_SignalEventOnResourceReady(cmd, NULL) == S_OK);
    CHECK(IMFD3D12SynchronizationObject_Reset(sync) == S_OK);

    CHECK(startup(MF_VERSION, 0) == S_OK);
    CHECK(IMFD3D12SynchronizationObjectCommands_EnqueueResourceRelease(cmd, &queue) == S_OK);
    CHECK(IMFD3D12SynchronizationObjectCommands_EnqueueResourceRelease(cmd, &queue) == S_OK);
    CHECK(signals == 3 && issued == 3 && sent[1] != sent[2]);
    CHECK(generations[1] == 2 && generations[2] == 2);
    CHECK(IMFD3D12SynchronizationObject_SignalEventOnFinalResourceRelease(sync, done) == S_OK);
    CHECK(complete(2) && WaitForSingleObject(done, 0) == WAIT_TIMEOUT);
    CHECK(IMFD3D12SynchronizationObject_Reset(sync) == (HRESULT)0xc00d36bb);
    CHECK(complete(1) && WaitForSingleObject(done, 3000) == WAIT_OBJECT_0);
    CHECK(IMFD3D12SynchronizationObject_Reset(sync) == S_OK);
    IMFD3D12SynchronizationObjectCommands_Release(cmd);
    IMFD3D12SynchronizationObject_Release(sync);
    CHECK(WaitForSingleObject(disposed, 3000) == WAIT_OBJECT_0);
    CHECK(shutdown() == S_OK);
    CHECK(device_refs == 1 && !fences[0].refs && !fences[1].refs && !fences[2].refs);
    CHECK(CloseHandle(ready) && CloseHandle(done) && CloseHandle(disposed));
    puts("PASS mf_d3d12_sync");
    return 0;
}
