#include "check.h"

typedef HANDLE (WINAPI *Init)(HWND);
typedef HANDLE (WINAPI *GetPort)(void);
typedef ULONG (WINAPI *Action)(void);
typedef ULONG (WINAPI *WindowAction)(HWND);
typedef HRESULT (WINAPI *CreateQueue)(void **);
typedef HRESULT (WINAPI *Enqueue)(void *, void *, BYTE *);
typedef ULONG (WINAPI *Release)(void *);
typedef LONG (WINAPI *QueryPort)(HANDLE, ULONG, ULONG *, ULONG, ULONG *);
typedef HWND (WINAPI *CreateW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int,
                              HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *Destroy)(HWND);
static LONG refs = 1;
static int calls;
static DWORD ran_on;
static ULONG WINAPI retain(void *self) { (void)self; return ++refs; }
static ULONG WINAPI release(void *self) { (void)self; return --refs; }
static HRESULT WINAPI invoke(void *self) {
    (void)self;
    ran_on = GetCurrentThreadId();
    ++calls;
    return S_OK;
}
static void *vtable[] = { NULL, (void *)retain, (void *)release, (void *)invoke };
static void **handler = vtable;

int main(void) {
    HMODULE w = LoadLibraryW(L"win32u.dll"), u = LoadLibraryW(L"user32.dll");
    HMODULE c = LoadLibraryW(L"coremessaging.dll"), n = LoadLibraryW(L"ntdll.dll");
    CHECK(w && u && c && n);
    Init init = (Init)(void *)GetProcAddress(w, "NtUserInitThreadCoreMessagingIocp");
    GetPort get = (GetPort)(void *)GetProcAddress(w, "NtUserGetQueueIocp");
    Action cancel = (Action)(void *)GetProcAddress(w, "NtUserCancelQueueEventCompletionPacket");
    Action arm = (Action)(void *)GetProcAddress(w, "NtUserReassociateQueueEventCompletionPacket");
    Action pop = (Action)(void *)GetProcAddress(w, "NtUserRemoveQueueCompletion");
    Action drain = (Action)(void *)GetProcAddress(w, "NtUserDrainThreadCoreMessagingCompletions");
    WindowAction drain2 = (WindowAction)(void *)GetProcAddress(w, "NtUserDrainThreadCoreMessagingCompletions2");
    Init init_ord = (Init)(void *)GetProcAddress(u, MAKEINTRESOURCEA(2612));
    Action drain_ord = (Action)(void *)GetProcAddress(u, MAKEINTRESOURCEA(2613));
    WindowAction drain2_ord = (WindowAction)(void *)GetProcAddress(u, MAKEINTRESOURCEA(2670));
    QueryPort query = (QueryPort)(void *)GetProcAddress(n, "NtQueryIoCompletion");
    CreateQueue create = (CreateQueue)(void *)GetProcAddress(c, "CreateDispatcherQueueForCurrentThread");
    CreateW create_window = (CreateW)(void *)GetProcAddress(u, "CreateWindowExW");
    Destroy destroy = (Destroy)(void *)GetProcAddress(u, "DestroyWindow");
    CHECK(init && get && cancel && arm && pop && drain && drain2 && query && create);
    CHECK(init_ord && drain_ord && drain2_ord && create_window && destroy);
    CHECK(!get() && !init((HWND)1) && !drain());
    HWND hwnd = create_window(0, L"STATIC", L"port", WS_POPUP, 0, 0, 20, 20, NULL, NULL, NULL, NULL);
    CHECK(hwnd);
    void *queue = NULL;
    CHECK(create(&queue) == S_OK && queue);
    void **vt = *(void ***)queue;
    Enqueue enqueue = (Enqueue)vt[7];
    BYTE ok = 0;
    CHECK(enqueue(queue, &handler, &ok) == S_OK && ok && !calls);
    HANDLE a = init(NULL), b = init_ord(hwnd), p = get();
    CHECK(a && b && p);
    ULONG depth = 0;
    CHECK(!query(p, 0, &depth, 4, NULL) && depth == 1);
    // This user packet is byte-for-byte identical to a dispatcher wake.
    CHECK(PostQueuedCompletionStatus(a, 0, 0, NULL));
    CHECK(cancel() && !pop());
    CHECK(!query(b, 0, &depth, 4, NULL) && depth == 1);
    CHECK(arm() && pop() && !pop() && arm());
    CHECK(!drain2(NULL) && !calls);
    CHECK(drain2_ord(hwnd) && calls == 1 && refs == 1 && ran_on == GetCurrentThreadId());
    DWORD bytes = 1;
    ULONG_PTR key = 1;
    OVERLAPPED *ov = (OVERLAPPED *)1;
    CHECK(GetQueuedCompletionStatus(p, &bytes, &key, &ov, 0) && !bytes && !key && !ov);
    CHECK(!query(b, 0, &depth, 4, NULL) && !depth);
    CHECK(enqueue(queue, &handler, &ok) == S_OK && ok && drain_ord() && calls == 2);
    CHECK(enqueue(queue, &handler, &ok) == S_OK && ok && drain() && calls == 3);
    CHECK(enqueue(queue, &handler, &ok) == S_OK && ok && drain2(hwnd) && calls == 4);
    CHECK(refs == 1 && destroy(hwnd) && !drain2(hwnd));
    ((Release)vt[2])(queue);
    CHECK(CloseHandle(a) && CloseHandle(b) && CloseHandle(p));
    puts("PASS zero_queueport");
    return 0;
}
