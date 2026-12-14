#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, name, ret, args)                                  \
    ret(WINAPI *p##name) args = (void *)GetProcAddress(mod, #name); \
    CHECK(p##name)

typedef struct result {
    void **vt;
} result;
typedef ULONG(WINAPI *ref_fn)(result *);
typedef void *(WINAPI *state_fn)(result *);
typedef HRESULT(WINAPI *notify_fn)(result *);
static notify_fn notify;
struct callback {
    void **vt;
    volatile LONG refs;
    DWORD queue;
    HANDLE ready;
    LONG order;
    result *token;
    void *state;
    HRESULT inline_status;
    BOOL reply_now;
};
static volatile LONG count;
static ULONG WINAPI addref(struct callback *self) {
    return InterlockedIncrement(&self->refs);
}
static ULONG WINAPI release(struct callback *self) {
    return InterlockedDecrement(&self->refs);
}
static HRESULT WINAPI qi(struct callback *self, const GUID *iid, void **out) {
    static const GUID unk = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    static const GUID async = {0xa27003cf, 0x2354, 0x4f2a, {0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e}};
    if (!iid || !out)
        return E_POINTER;
    *out = NULL;
    if (memcmp(&unk, iid, 16) && memcmp(&async, iid, 16))
        return E_NOINTERFACE;
    *out = self;
    addref(self);
    return S_OK;
}
static HRESULT WINAPI parameters(struct callback *self, DWORD *flags, DWORD *queue) {
    *flags = 8; /* MFASYNC_REPLY_CALLBACK */
    *queue = self->queue;
    return S_OK;
}
static HRESULT WINAPI invoke(struct callback *self, result *token) {
    self->order = InterlockedIncrement(&count);
    self->state = ((state_fn)token->vt[7])(token);
    ((ref_fn)token->vt[1])(token);
    self->token = token;
    if (self->reply_now)
        self->inline_status = notify(token);
    SetEvent(self->ready);
    return S_OK;
}
static void *vt[] = {qi, addref, release, parameters, invoke};
static struct callback calls[3];

int main(void) {
    HMODULE mf = LoadLibraryW(L"mfplat.dll"), rt = LoadLibraryW(L"rtworkq.dll");
    CHECK(mf && rt);
    BIND(mf, MFStartup, HRESULT, (DWORD, DWORD));
    BIND(mf, MFShutdown, HRESULT, (void));
    BIND(mf, MFAllocateSerialWorkQueue, HRESULT, (DWORD, DWORD *));
    BIND(mf, MFUnlockWorkQueue, HRESULT, (DWORD));
    BIND(mf, MFCreateAsyncResult, HRESULT, (void *, void *, void *, result **));
    BIND(mf, MFPutWorkItem2, HRESULT, (DWORD, LONG, void *, void *));
    BIND(mf, MFInvokeCallback, HRESULT, (result *));
    BIND(rt, RtwqInvokeCallback, HRESULT, (result *));
    notify = pMFInvokeCallback;
    CHECK(pMFStartup(0x20070, 1) == S_OK);
    result *event_result = NULL;
    CHECK(pMFCreateAsyncResult(NULL, NULL, NULL, &event_result) == S_OK && event_result);
    HANDLE wait_only = CreateEventExW(NULL, NULL, 0, SYNCHRONIZE);
    CHECK(wait_only);
    memcpy((BYTE *)event_result + 0x38, &wait_only, sizeof(wait_only));
    CHECK(pMFInvokeCallback(event_result) == E_ACCESSDENIED);
    CHECK(WaitForSingleObject(wait_only, 0) == WAIT_TIMEOUT);
    CHECK(((ref_fn)event_result->vt[2])(event_result) == 0);
    // A readable vtable is not sufficient: a data pointer is not an
    // executable AddRef, and Invoke may change after the first retain.
    void *changed[] = {qi, (void *)&count, release, parameters, invoke};
    struct callback bad = {.vt = changed, .refs = 1};
    result *invalid = NULL;
    CHECK(pMFCreateAsyncResult(NULL, &bad, NULL, &invalid) == E_INVALIDARG);
    CHECK(!invalid && bad.refs == 1);
    changed[1] = addref;
    CHECK(pMFCreateAsyncResult(NULL, &bad, NULL, &invalid) == S_OK && bad.refs == 2);
    changed[4] = (void *)&count;
    CHECK(pMFInvokeCallback(invalid) == E_INVALIDARG && bad.refs == 2);
    CHECK(((ref_fn)invalid->vt[2])(invalid) == 0 && bad.refs == 1);
    DWORD inner = 0, outer = 0;
    CHECK(pMFAllocateSerialWorkQueue(5, &inner) == S_OK && inner);
    CHECK(pMFAllocateSerialWorkQueue(inner, &outer) == S_OK && outer && outer != inner);
    for (int i = 0; i < 3; ++i) {
        calls[i].vt = vt;
        calls[i].refs = 1;
        calls[i].queue = outer;
        calls[i].inline_status = E_FAIL;
        calls[i].ready = CreateEventW(NULL, FALSE, FALSE, NULL);
        CHECK(calls[i].ready);
    }
    calls[1].reply_now = TRUE;
    result *input = NULL;
    CHECK(pMFCreateAsyncResult(NULL, calls, calls, &input) == S_OK && input);
    CHECK(pMFInvokeCallback(input) == S_OK);
    CHECK(WaitForSingleObject(calls[0].ready, 3000) == WAIT_OBJECT_0);
    CHECK(calls[0].order == 1 && calls[0].token && calls[0].token != input && !calls[0].state);
    ((ref_fn)input->vt[2])(input);
    CHECK(pMFPutWorkItem2(outer, -1, calls + 1, calls) == S_OK);
    CHECK(pMFPutWorkItem2(outer, 1, calls + 2, calls) == S_OK);
    CHECK(WaitForSingleObject(calls[1].ready, 40) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(calls[2].ready, 0) == WAIT_TIMEOUT);
    CHECK(pRtwqInvokeCallback(calls[0].token) == S_OK);
    CHECK(pMFInvokeCallback(calls[0].token) == (HRESULT)0xc00d36b2);
    CHECK(WaitForSingleObject(calls[1].ready, 3000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(calls[2].ready, 3000) == WAIT_OBJECT_0);
    CHECK(calls[1].order == 2 && calls[1].inline_status == S_OK && !calls[1].state);
    CHECK(calls[2].order == 3 && !calls[2].state && count == 3);
    CHECK(pMFInvokeCallback(calls[2].token) == S_OK);
    CHECK(pMFUnlockWorkQueue(outer) == S_OK);
    CHECK(pMFUnlockWorkQueue(inner) == S_OK);
    for (int i = 0; i < 3; ++i) {
        ((ref_fn)calls[i].token->vt[2])(calls[i].token);
        CHECK(CloseHandle(calls[i].ready));
    }
    CHECK(pMFShutdown() == S_OK);
    puts("mfplat delayed and inline serial receipts OK");
    puts("PASS mfplat_reply");
    return 0;
}
