// Win64 guest for the COMBASE and OLE32 entry points. No visible windows.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT(WINAPI *wait_api)(DWORD, DWORD, ULONG, HANDLE *, DWORD *);
typedef HRESULT(WINAPI *register_api)(void *, void **);
typedef HRESULT(WINAPI *init_api)(void *, DWORD);
typedef void(WINAPI *uninit_api)(void);
struct filter {
    void **vtbl;
    ULONG refs, calls, kind;
    HRESULT revoked;
};
static register_api reg;
static ULONG WINAPI addref(struct filter *self) {
    return ++self->refs;
}
static ULONG WINAPI release(struct filter *self) {
    return --self->refs;
}
static DWORD WINAPI pending(struct filter *self, void *task, DWORD elapsed, DWORD kind) {
    (void)task;
    (void)elapsed;
    ++self->calls;
    self->kind = kind;
    self->revoked = reg(NULL, NULL);
    return 0; // PENDINGMSG_CANCELCALL
}
static void CALLBACK apc(ULONG_PTR param) {
    *(volatile DWORD *)param = 123;
}

int main(void) {
    HMODULE base = LoadLibraryW(L"combase.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(base && ole);
    init_api init = (void *)GetProcAddress(ole, "CoInitializeEx");
    uninit_api finish = (void *)GetProcAddress(ole, "CoUninitialize");
    wait_api wait = (void *)GetProcAddress(base, "CoWaitForMultipleHandles");
    wait_api wait_ole = (void *)GetProcAddress(ole, "CoWaitForMultipleHandles");
    reg = (void *)GetProcAddress(base, "CoRegisterMessageFilter");
    register_api reg_ole = (void *)GetProcAddress(ole, "CoRegisterMessageFilter");
    CHECK(init && finish && wait && wait_ole && reg && reg_ole);

    HANDLE handles[] = {CreateEventW(NULL, FALSE, FALSE, NULL), CreateEventW(NULL, FALSE, TRUE, NULL)};
    DWORD index = 99;
    CHECK(handles[0] && handles[1]);
    CHECK(wait(0, 0, 0, handles, &index) == (HRESULT)0x80010120 && !index);
    CHECK(wait(0, 0, 2, handles, &index) == S_OK && index == 1);
    CHECK(wait_ole(0, 0, 2, handles, &index) == (HRESULT)0x80010115 && !index);
    CHECK(init(NULL, 0) == S_OK);
    void *previous = handles[1];
    CHECK(reg(NULL, &previous) == (HRESULT)0x80004021 && previous == handles[1]);
    CHECK(SetEvent(handles[0]) && SetEvent(handles[1]));
    CHECK(wait(1, 0, 2, handles, &index) == S_OK && index == 0);
    finish();

    CHECK(init(NULL, 2) == S_OK);
    MSG m;
    PeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    DWORD tid = GetCurrentThreadId();
    CHECK(PostThreadMessageW(tid, 0x3e0, 0, 0));
    volatile DWORD called = 0;
    CHECK(QueueUserAPC(apc, GetCurrentThread(), (ULONG_PTR)&called));
    CHECK(wait(2, 100, 2, handles, &index) == S_OK && index == WAIT_IO_COMPLETION && called == 123);
    CHECK(PeekMessageW(&m, NULL, 0x3e0, 0x3e0, PM_REMOVE));

    // DDE remains eligible after a non-removing peek.
    for (unsigned flags = 0; flags <= 4; flags += 4) {
        CHECK(PostThreadMessageW(tid, 0x3e0, 0, 0));
        CHECK(PeekMessageW(&m, NULL, 0x3e0, 0x3e0, PM_NOREMOVE));
        CHECK(wait(flags, 5, 2, handles, &index) == (HRESULT)0x80010115 && !index);
        CHECK(!PeekMessageW(&m, NULL, 0x3e0, 0x3e0, PM_REMOVE));
    }
    CHECK(PostThreadMessageW(tid, 0x3e0, 0, 0));
    CHECK(SetEvent(handles[0]) && SetEvent(handles[1]));
    CHECK(wait(1, 50, 2, handles, &index) == S_OK && !index);
    CHECK(PeekMessageW(&m, NULL, 0x3e0, 0x3e0, PM_REMOVE));

    void *vtbl[6] = {NULL, (void *)addref, (void *)release, NULL, NULL, (void *)pending};
    struct filter f = {vtbl, 1, 0, 0, E_FAIL};
    CHECK(reg_ole(&f, &previous) == S_OK && f.refs == 2 && !previous);
    CHECK(PostThreadMessageW(tid, 0x3e0, 0, 0));
    CHECK(wait(0, 100, 2, handles, &index) == (HRESULT)0x80010002 && index == 0);
    CHECK(f.calls == 1 && f.kind == 1 && f.revoked == S_OK && f.refs == 1);
    CHECK(PeekMessageW(&m, NULL, 0x3e0, 0x3e0, PM_REMOVE));
    CHECK(PostThreadMessageW(tid, WM_USER, 42, 0));
    CHECK(PostThreadMessageW(tid, 0x3e8, 0, 0));
    PostQuitMessage(47);
    CHECK(wait_ole(0, 5, 1, handles, &index) == (HRESULT)0x80010115 && index == 0);
    CHECK(PeekMessageW(&m, NULL, WM_QUIT, WM_QUIT, PM_REMOVE) && m.message == WM_QUIT && m.wParam == 47);
    CHECK(!PeekMessageW(&m, NULL, 0x3e8, 0x3e8, PM_REMOVE));
    CHECK(PeekMessageW(&m, NULL, WM_USER, WM_USER, PM_REMOVE) && m.wParam == 42);
    CHECK(reg(&f, NULL) == S_OK && f.refs == 2);
    finish();
    CHECK(f.refs == 1);
    CHECK(CloseHandle(handles[0]) && CloseHandle(handles[1]));
    CHECK(FreeLibrary(ole) && FreeLibrary(base));
    puts("PASS ole_comwait");
    return 0;
}
