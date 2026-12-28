// Verify VC12 app-only names, callback ABI and thread handle lifetime.
#undef _WIN32_WINNT
#include "check.h"

typedef HANDLE (__cdecl *create_fn)(LPTHREAD_START_ROUTINE, void *, DWORD *);
typedef BOOL (__cdecl *close_fn)(HANDLE);
typedef BOOL (__cdecl *result_fn)(HANDLE, DWORD *);
typedef DWORD (__cdecl *wait_fn)(HANDLE, DWORD);
typedef DWORD (__cdecl *id_fn)(void);
typedef HANDLE (__cdecl *current_fn)(void);
typedef unsigned (__cdecl *stack_fn)(void **, unsigned, unsigned);

static id_fn get_id;
static current_fn current;
static result_fn code;
static unsigned char *(__cdecl *get_ptd)(void);
static HANDLE observed;
static DWORD WINAPI worker(void *arg) {
    DWORD live = 0;
    observed = current();
    if (!observed || !code(observed, &live) || live != STILL_ACTIVE) return 0;
    if (*(HANDLE *)(get_ptd() + 0x468) != observed) return 0;
    return get_id() ^ (DWORD)(uintptr_t)arg;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE app = LoadLibraryW(L"msvcr120_app.dll");
    HMODULE vc = LoadLibraryW(L"msvcr120.dll");
    CHECK(app && vc);
    const char *capture = "?CaptureCallstack@platform@details@Concurrency@@YAIPAPAXII@Z";
    stack_fn stack = (stack_fn)(void *)GetProcAddress(app, capture);
    create_fn create = (create_fn)(void *)GetProcAddress(app, "__crtCreateWinRTThread");
    close_fn close_thread = (close_fn)(void *)GetProcAddress(app, "__crtCloseWinRTThreadHandle");
    code = (result_fn)(void *)GetProcAddress(app, "__crtGetExitCodeWinRTThread");
    wait_fn wait = (wait_fn)(void *)GetProcAddress(app, "__crtWaitForWinRTThreadExit");
    current = (current_fn)(void *)GetProcAddress(app, "__crtGetCurrentWinRTThread");
    get_id = (id_fn)(void *)GetProcAddress(app, "__crtGetCurrentWinRTThreadId");
    CHECK(create && close_thread && code && wait && current && get_id && stack);
    CHECK(!GetProcAddress(vc, "__crtCreateWinRTThread") && !GetProcAddress(vc, capture));
    get_ptd = (void *)GetProcAddress(app, "_getptd");
    CHECK(get_ptd && GetProcAddress(app, "_exit_app"));
    CHECK(!current() && !get_id());
    DWORD value = 77;
    CHECK(!code(current(), &value) && value == 77);
    void *saved = (void *)(uintptr_t)0x4567;
    CHECK(stack(&saved, 0, 0) == 0 && (uintptr_t)saved == 0x4567);
    DWORD id = 0x5eed;
    CHECK(!create(NULL, NULL, &id) && id == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE h = create(worker, (void *)(uintptr_t)0x3133, &id);
    CHECK(h && id && id != get_id());
    CHECK(wait(h, 5000) == WAIT_OBJECT_0);
    CHECK(observed == h && !current() && !get_id());
    CHECK(code(h, &value) && value == (id ^ 0x3133));
    CHECK(close_thread(h));
    CHECK(wait(h, 0) == WAIT_FAILED && GetLastError() == ERROR_INVALID_HANDLE);
    value = 0x3456;
    CHECK(!code(h, &value) && value == 0x3456);
    CHECK(!close_thread(h));
    CHECK(GetProcAddress(app, "_abnormal_termination") && GetProcAddress(app, "_getptd"));
    puts("PASS crt_store_thread");
    return 0;
}
