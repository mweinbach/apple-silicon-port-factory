#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, name, ret, args)                                  \
    ret(WINAPI *p##name) args = (void *)GetProcAddress(mod, #name); \
    CHECK(p##name)

/* A guest-side IMFAsyncCallback and public MFASYNCRESULT prefix. */
typedef struct callback callback;
typedef struct result result;
struct result {
    void **vt;
    OVERLAPPED ov;
    callback *completion;
    HRESULT status;
    DWORD transferred;
    HANDLE event;
};
_Static_assert(sizeof(result) == 64, "Win64 result layout");
_Static_assert(offsetof(result, ov) == 8, "Win64 overlapped layout");
typedef HRESULT(WINAPI *status_fn)(result *);
typedef void *(WINAPI *state_fn)(result *);
typedef ULONG(WINAPI *release_fn)(result *);
struct callback {
    void **vt;
    volatile LONG refs;
    volatile LONG calls;
    HANDLE event;
    DWORD worker;
    DWORD bytes;
    HRESULT hr;
    void *state;
};

static ULONG WINAPI addref(callback *cb) {
    return InterlockedIncrement(&cb->refs);
}
static ULONG WINAPI release(callback *cb) {
    return InterlockedDecrement(&cb->refs);
}
static HRESULT WINAPI qi(callback *cb, const GUID *iid, void **out) {
    static const GUID unk = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    static const GUID async_callback = {
        0xa27003cf, 0x2354, 0x4f2a, {0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e}};
    if (!out || !iid)
        return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &unk, 16) && memcmp(iid, &async_callback, 16))
        return E_NOINTERFACE;
    *out = cb;
    addref(cb);
    return S_OK;
}
static HRESULT WINAPI parameters(callback *cb, DWORD *flags, DWORD *queue) {
    (void)cb;
    (void)flags;
    (void)queue;
    return E_NOTIMPL;
}
static HRESULT WINAPI invoke(callback *cb, result *r) {
    cb->hr = ((status_fn)r->vt[4])(r);
    cb->state = ((state_fn)r->vt[7])(r);
    cb->bytes = r->transferred;
    cb->worker = GetCurrentThreadId();
    InterlockedIncrement(&cb->calls);
    SetEvent(cb->event);
    return S_OK;
}
static void *vt[] = {qi, addref, release, parameters, invoke};
static callback cb = {.vt = vt, .refs = 1};

int main(void) {
    HMODULE mf = LoadLibraryW(L"mfplat.dll");
    HMODULE rt = LoadLibraryW(L"rtworkq.dll");
    CHECK(mf && rt);
    BIND(mf, MFStartup, HRESULT, (DWORD, DWORD));
    BIND(rt, RtwqShutdown, HRESULT, (void));
    BIND(mf, MFAllocateWorkQueueEx, HRESULT, (DWORD, DWORD *));
    BIND(mf, MFUnlockWorkQueue, HRESULT, (DWORD));
    BIND(mf, MFCreateAsyncResult, HRESULT, (void *, callback *, void *, result **));
    BIND(mf, MFPutWaitingWorkItem, HRESULT, (HANDLE, LONG, result *, UINT64 *));
    BIND(mf, MFCancelWorkItem, HRESULT, (UINT64));
    BIND(mf, MFJoinWorkQueue, HRESULT, (DWORD, HANDLE, HANDLE *));
    BIND(mf, MFUnjoinWorkQueue, HRESULT, (DWORD, HANDLE));

    DWORD caller = GetCurrentThreadId(), queue = 0;
    CHECK(pMFStartup(0x20070, 1) == S_OK);
    CHECK(pMFAllocateWorkQueueEx(0, &queue) == S_OK && queue);
    cb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(cb.event);
    result *r = NULL;
    CHECK(pMFCreateAsyncResult(NULL, &cb, &cb, &r) == S_OK && r);
    CHECK(r->completion == &cb && !r->status && !r->transferred);
    UINT64 key = 0;
    CHECK(pMFPutWaitingWorkItem(NULL, -1, r, &key) == S_OK && key);
    CHECK(pMFCancelWorkItem(key) == S_OK);
    CHECK(WaitForSingleObject(cb.event, 5000) == WAIT_OBJECT_0);
    CHECK(cb.calls == 1 && cb.state == &cb && cb.worker != caller);
    CHECK(cb.hr == (HRESULT)0xc00d36ed && r->status == cb.hr);
    CHECK(pMFCancelWorkItem(key) == (HRESULT)0xc00d36d5);

    /* An anonymous pipe exercises the existing overlapped file path without
       opening a host file, network connection or media device. */
    HANDLE rd = NULL, wr = NULL, cookie = NULL, duplicate = (HANDLE)(intptr_t)-1;
    CHECK(CreatePipe(&rd, &wr, NULL, 4096));
    CHECK(pMFJoinWorkQueue(queue, rd, &cookie) == S_OK && cookie);
    CHECK(pMFJoinWorkQueue(queue, rd, &duplicate) == E_INVALIDARG && !duplicate);
    const char message[] = "rtwq";
    char buffer[sizeof(message)];
    DWORD done = 0;
    CHECK(WriteFile(wr, message, sizeof(message), &done, NULL) && done == sizeof(message));
    CHECK(ReadFile(rd, buffer, sizeof(buffer), &done, &r->ov) || GetLastError() == ERROR_IO_PENDING);
    CHECK(WaitForSingleObject(cb.event, 5000) == WAIT_OBJECT_0);
    CHECK(cb.calls == 2 && cb.state == &cb && cb.worker != caller);
    CHECK(cb.hr == S_OK && r->status == S_OK && cb.bytes == sizeof(message));
    CHECK(r->ov.InternalHigh == sizeof(message) && !memcmp(buffer, message, sizeof(message)));
    CHECK(pMFUnjoinWorkQueue(queue, cookie) == S_OK);
    CHECK(pMFUnjoinWorkQueue(queue, cookie) == (HRESULT)0xc00d36d5);
    ((release_fn)r->vt[2])(r);
    CHECK(pMFUnlockWorkQueue(queue) == S_OK);
    CHECK(CloseHandle(wr) && CloseHandle(rd) && CloseHandle(cb.event));
    CHECK(pRtwqShutdown() == S_OK);
    puts("mfplat guest callbacks and pipe completion OK");
    puts("PASS mfplat_callbacks");
    return 0;
}
