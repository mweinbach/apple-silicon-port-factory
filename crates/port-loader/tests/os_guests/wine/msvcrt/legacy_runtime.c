#undef _WIN32_WINNT
#include "check.h"

typedef void(__cdecl *Init)(void);
typedef int(__cdecl *TryInit)(void);
typedef int(__cdecl *NewHandler)(size_t);
typedef NewHandler(__cdecl *SetNewHandler)(NewHandler);
typedef int(__cdecl *CallNewHandler)(size_t);
typedef int *(__cdecl *GetFPCode)(void);
typedef void **(__cdecl *GetExceptionSlot)(void);
typedef unsigned(__cdecl *GetTid)(void);
typedef uintptr_t(__cdecl *Begin)(void(__cdecl *)(void *), unsigned, void *);
typedef uintptr_t(__cdecl *BeginEx)(void *, unsigned, unsigned(__stdcall *)(void *), void *, unsigned,
                                    unsigned *);

static volatile unsigned sequence;
static volatile size_t request_size;
static void __cdecl first(void) {
    sequence = 10 * sequence + 1;
}
static void __cdecl second(void) {
    sequence = 10 * sequence + 2;
}
static int __cdecl pass(void) {
    first();
    return 0;
}
static int __cdecl fail(void) {
    second();
    return -19;
}
static int __cdecl new_handler(size_t size) {
    request_size = size;
    return -3;
}

static int check_callbacks(HMODULE crt) {
    void(__cdecl * run)(Init *, Init *) = (void *)GetProcAddress(crt, "_initterm");
    int(__cdecl * run_checked)(TryInit *, TryInit *) = (void *)GetProcAddress(crt, "_initterm_e");
    Init init[] = {first, NULL, second};
    TryInit checked[] = {pass, NULL, fail, pass};
    CHECK(run && run_checked);
    run(init, init + 3);
    CHECK(sequence == 12);
    sequence = 0;
    CHECK(run_checked(checked, checked + 4) == -19 && sequence == 12);
    CHECK(run_checked(checked, checked) == 0 && sequence == 12);
    SetNewHandler set = (void *)GetProcAddress(crt, "?_set_new_handler@@YAP6AH_K@ZP6AH0@Z@Z");
    CallNewHandler call = (void *)GetProcAddress(crt, "_callnewh");
    CHECK(set && call);
    NewHandler saved = set(new_handler);
    CHECK(call(UINT64_C(0x100001337)) == 1);
    CHECK(request_size == UINT64_C(0x100001337));
    CHECK(set(NULL) == new_handler && call(1) == 0);
    CHECK(set(saved) == NULL);
    return 0;
}

static int check_control(HMODULE crt) {
    int(__cdecl * control)(unsigned *, unsigned, unsigned) = (void *)GetProcAddress(crt, "_controlfp_s");
    int(__cdecl * cputs_a)(const char *) = (void *)GetProcAddress(crt, "_cputs");
    int(__cdecl * cputs_w)(const wchar_t *) = (void *)GetProcAddress(crt, "_cputws");
    CHECK(control && cputs_a && cputs_w);
    unsigned saved = 0, after = 0;
    CHECK(!control(&saved, 0, 0));
    CHECK(!control(&after, 0x200, 0x300) && (after & 0x300) == 0x200);
    CHECK(control(&after, 0x80000000, 0x80000000) == 22 && (after & 0x300) == 0x200);
    CHECK(!control(NULL, saved, 0x300));
    CHECK(cputs_a(NULL) == -1 && cputs_w(NULL) == -1);
    return 0;
}

struct ThreadState {
    GetFPCode fp;
    GetExceptionSlot slot;
    GetTid tid;
    int *parent_fp;
    void **parent_slot;
    HANDLE release;
    volatile LONG seen;
};

static unsigned __stdcall extended_thread(void *arg) {
    struct ThreadState *state = (struct ThreadState *)arg;
    if (state->fp() == state->parent_fp || state->slot() == state->parent_slot)
        return 1;
    if (state->tid() != GetCurrentThreadId())
        return 2;
    return 0x4217;
}

static void __cdecl automatic_thread(void *arg) {
    struct ThreadState *state = (struct ThreadState *)arg;
    if (WaitForSingleObject(state->release, 10000) == WAIT_OBJECT_0)
        InterlockedExchange(&state->seen, 1);
}

static int check_threads(HMODULE crt) {
    Begin begin = (void *)GetProcAddress(crt, "_beginthread");
    BeginEx begin_ex = (void *)GetProcAddress(crt, "_beginthreadex");
    HANDLE(__cdecl * handle)(void) = (void *)GetProcAddress(crt, "__threadhandle");
    int(__cdecl * pid)(void) = (void *)GetProcAddress(crt, "_getpid");
    static struct ThreadState state;
    state.fp = (void *)GetProcAddress(crt, "__fpecode");
    state.slot = (void *)GetProcAddress(crt, "__pxcptinfoptrs");
    state.tid = (void *)GetProcAddress(crt, "__threadid");
    CHECK(begin && begin_ex && handle && pid && state.fp && state.slot && state.tid);
    CHECK(handle() == GetCurrentThread() && state.tid() == GetCurrentThreadId());
    CHECK((DWORD)pid() == GetCurrentProcessId());
    state.parent_fp = state.fp();
    state.parent_slot = state.slot();
    CHECK(state.parent_fp && state.parent_slot);
    CHECK(begin(NULL, 0, NULL) == UINTPTR_MAX);
    unsigned id = 123;
    CHECK(!begin_ex(NULL, 0, NULL, NULL, 0, &id) && id == 123);
    HANDLE thread = (HANDLE)begin_ex(NULL, 0, extended_thread, &state, CREATE_SUSPENDED, &id);
    CHECK(thread && id && id != state.tid() && ResumeThread(thread) == 1);
    CHECK(WaitForSingleObject(thread, 10000) == WAIT_OBJECT_0);
    DWORD code;
    CHECK(GetExitCodeThread(thread, &code) && code == 0x4217);
    CHECK(CloseHandle(thread));

    state.release = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(state.release);
    HANDLE owned = (HANDLE)begin(automatic_thread, 0, &state);
    CHECK(owned && owned != INVALID_HANDLE_VALUE);
    HANDLE copy = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), owned, GetCurrentProcess(), &copy, 0, FALSE,
                          DUPLICATE_SAME_ACCESS));
    CHECK(SetEvent(state.release));
    CHECK(WaitForSingleObject(copy, 10000) == WAIT_OBJECT_0);
    CHECK(state.seen == 1);
    DWORD flags = 0;
    CHECK(!GetHandleInformation(owned, &flags) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(copy) && CloseHandle(state.release));
    return 0;
}

int main(void) {
    HMODULE crt = LoadLibraryW(L"msvcrt.dll");
    CHECK(crt && !check_callbacks(crt));
    CHECK(!check_control(crt));
    CHECK(!check_threads(crt));
    CHECK(FreeLibrary(crt));
    puts("PASS legacy_runtime");
    return 0;
}
