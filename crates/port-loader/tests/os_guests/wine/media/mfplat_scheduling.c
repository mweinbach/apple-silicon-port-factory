#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfapi.h>
#include <mferror.h>

#define BIND(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

static HANDLE called, released;
static volatile LONG refs = 1, count, ticks;
static DWORD worker, periodic_key;
static IMFAsyncResult *completed;
static HRESULT periodic_status;
static __typeof__(&MFRemovePeriodicCallback) remove_periodic;
static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID callback_iid = {
    0xa27003cf, 0x2354, 0x4f2a, {0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e}};

static ULONG WINAPI retain(IMFAsyncCallback *self) {
    (void)self;
    return InterlockedIncrement(&refs);
}
static ULONG WINAPI release(IMFAsyncCallback *self) {
    (void)self;
    LONG value = InterlockedDecrement(&refs);
    if (value == 1)
        SetEvent(released);
    return (ULONG)value;
}
static HRESULT WINAPI query(IMFAsyncCallback *self, REFIID iid, void **out) {
    if (!iid || !out)
        return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &unknown_iid, 16) && memcmp(iid, &callback_iid, 16))
        return E_NOINTERFACE;
    *out = self;
    retain(self);
    return S_OK;
}
static HRESULT WINAPI parameters(IMFAsyncCallback *self, DWORD *flags, DWORD *queue) {
    (void)self;
    (void)flags;
    (void)queue;
    return E_NOTIMPL;
}
static HRESULT WINAPI invoke(IMFAsyncCallback *self, IMFAsyncResult *result) {
    (void)self;
    IMFAsyncResult_AddRef(result);
    completed = result;
    worker = GetCurrentThreadId();
    InterlockedIncrement(&count);
    SetEvent(called);
    return S_OK;
}

static IMFAsyncCallbackVtbl methods = {query, retain, release, parameters, invoke};
static IMFAsyncCallback callback = {&methods};

static void WINAPI periodic(IUnknown *context) {
    worker = GetCurrentThreadId();
    InterlockedIncrement(&ticks);
    periodic_status =
        context == (IUnknown *)&callback && periodic_key ? remove_periodic(periodic_key) : E_INVALIDARG;
    SetEvent(called);
}

int main(void) {
    HMODULE mf = LoadLibraryW(L"mfplat.dll");
    CHECK(mf);
    BIND(mf, MFStartup);
    BIND(mf, MFShutdown);
    BIND(mf, MFAllocateWorkQueue);
    BIND(mf, MFUnlockWorkQueue);
    BIND(mf, MFBeginRegisterWorkQueueWithMMCSS);
    BIND(mf, MFBeginRegisterWorkQueueWithMMCSSEx);
    BIND(mf, MFEndRegisterWorkQueueWithMMCSS);
    BIND(mf, MFBeginUnregisterWorkQueueWithMMCSS);
    BIND(mf, MFEndUnregisterWorkQueueWithMMCSS);
    BIND(mf, MFGetWorkQueueMMCSSPriority);
    BIND(mf, MFGetWorkQueueMMCSSTaskId);
    BIND(mf, MFGetWorkQueueMMCSSClass);
    BIND(mf, MFAddPeriodicCallback);
    BIND(mf, MFRemovePeriodicCallback);
    remove_periodic = pMFRemovePeriodicCallback;
    DWORD caller = GetCurrentThreadId(), queue = 0;
    CHECK(pMFStartup(MF_VERSION, MFSTARTUP_LITE) == S_OK);
    CHECK(pMFAllocateWorkQueue(&queue) == S_OK && queue);
    called = CreateEventW(NULL, FALSE, FALSE, NULL);
    released = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(called && released);

    /* Only registration and removal run on the queue. No scheduled media
       work is submitted and no audio or hardware device is opened. */
    for (int pass = 0; pass < 2; ++pass) {
        IUnknown *state = (IUnknown *)&callback;
        DWORD task = 0, got = 0, requested = 71 + pass;
        HRESULT hr =
            pass == 0
                ? pMFBeginRegisterWorkQueueWithMMCSS(queue, L"Playback", requested, &callback, state)
                : pMFBeginRegisterWorkQueueWithMMCSSEx(queue, L"Playback", requested, -1, &callback, state);
        CHECK(hr == S_OK);
        CHECK(WaitForSingleObject(called, 5000) == WAIT_OBJECT_0);
        CHECK(worker != caller && completed && IMFAsyncResult_GetStateNoAddRef(completed) == state);
        CHECK(pMFEndUnregisterWorkQueueWithMMCSS(completed) == E_INVALIDARG);
        CHECK(pMFEndRegisterWorkQueueWithMMCSS(completed, &task) == S_OK && task == requested);
        CHECK(pMFEndRegisterWorkQueueWithMMCSS(completed, &got) == MF_E_INVALIDREQUEST);
        IMFAsyncResult_Release(completed);
        CHECK(WaitForSingleObject(released, 5000) == WAIT_OBJECT_0 && refs == 1);
        WCHAR name[9] = {0x1234};
        DWORD len = 8;
        CHECK(pMFGetWorkQueueMMCSSClass(queue, name, &len) == MF_E_BUFFERTOOSMALL);
        CHECK(len == 9 && name[0] == 0x1234);
        CHECK(pMFGetWorkQueueMMCSSClass(queue, name, &len) == S_OK && !wcscmp(name, L"Playback"));
        CHECK(pMFGetWorkQueueMMCSSTaskId(queue, &got) == S_OK && got == requested);
        LONG priority = 99;
        CHECK(pMFGetWorkQueueMMCSSPriority(queue, &priority) == S_OK && priority == -pass);
        CHECK(pMFBeginUnregisterWorkQueueWithMMCSS(queue, &callback, state) == S_OK);
        CHECK(WaitForSingleObject(called, 5000) == WAIT_OBJECT_0);
        CHECK(worker != caller && completed && IMFAsyncResult_GetStateNoAddRef(completed) == state);
        CHECK(pMFEndRegisterWorkQueueWithMMCSS(completed, &got) == E_INVALIDARG);
        CHECK(pMFEndUnregisterWorkQueueWithMMCSS(completed) == S_OK);
        IMFAsyncResult_Release(completed);
        CHECK(WaitForSingleObject(released, 5000) == WAIT_OBJECT_0 && refs == 1);
        CHECK(pMFGetWorkQueueMMCSSTaskId(queue, &got) == S_OK && !got);
    }
    CHECK(count == 4 && pMFUnlockWorkQueue(queue) == S_OK);

    CHECK(pMFAddPeriodicCallback(periodic, (IUnknown *)&callback, &periodic_key) == S_OK);
    CHECK(WaitForSingleObject(called, 5000) == WAIT_OBJECT_0);
    CHECK(periodic_status == S_OK && worker != caller);
    CHECK(WaitForSingleObject(released, 5000) == WAIT_OBJECT_0);
    CHECK(ticks == 1 && refs == 1 && pMFRemovePeriodicCallback(periodic_key) == MF_E_NOT_FOUND);
    CHECK(pMFShutdown() == S_OK);
    CHECK(CloseHandle(called) && CloseHandle(released));
    puts("PASS mfplat_scheduling");
    return 0;
}
