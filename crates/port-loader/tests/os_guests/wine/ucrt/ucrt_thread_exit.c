#undef _WIN32_WINNT
#include "check.h"

typedef uintptr_t(__cdecl *begin_fn)(void(__cdecl *)(void *), unsigned, void *);
typedef uintptr_t(__cdecl *begin_ex_fn)(void *, unsigned, unsigned(__stdcall *)(void *), void *, unsigned,
                                        unsigned *);
typedef void(__cdecl *invalid_fn)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
static volatile LONG count, bad;
static void __cdecl invalid(const wchar_t *e, const wchar_t *f, const wchar_t *s, unsigned l, uintptr_t r) {
    (void)e;
    (void)f;
    (void)s;
    (void)l;
    (void)r;
    ++bad;
}
static void __cdecl start(void *gate) {
    if (WaitForSingleObject(gate, 5000) == WAIT_OBJECT_0)
        InterlockedIncrement(&count);
}
static unsigned __stdcall extended(void *param) {
    InterlockedIncrement(&count);
    return (unsigned)(uintptr_t)param;
}
static volatile unsigned order;
static int __cdecl first(void) {
    order = order * 10 + 1;
    return 0;
}
static int __cdecl second(void) {
    order = order * 10 + 2;
    return 0;
}
static void __cdecl at_exit(void) {
    order += 3;
}

int main(void) {
    HMODULE ucrt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(ucrt);
#define GET(name) (void *)GetProcAddress(ucrt, name)
    begin_fn begin = GET("_beginthread");
    begin_ex_fn begin_ex = GET("_beginthreadex");
    invalid_fn(__cdecl * set_invalid)(invalid_fn) = GET("_set_thread_local_invalid_parameter_handler");
    int(__cdecl * init)(void *) = GET("_initialize_onexit_table");
    int(__cdecl * append)(void *, int(__cdecl *)(void)) = GET("_register_onexit_function");
    int(__cdecl * run)(void *) = GET("_o__execute_onexit_table");
    int(__cdecl * onexit)(void(__cdecl *)(void)) = GET("_crt_atexit");
    void(__cdecl * cleanup)(void) = GET("_cexit");
    CHECK(begin && begin_ex && set_invalid && init && append && run && onexit && cleanup);
    invalid_fn saved = set_invalid(invalid);
    CHECK(begin(NULL, 0, NULL) == UINTPTR_MAX);
    CHECK(begin_ex(NULL, 0, NULL, NULL, 0, NULL) == 0);
    CHECK(set_invalid(saved) == invalid && bad == 2);

    HANDLE gate = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(gate);
    HANDLE original = (HANDLE)begin(start, 0, gate);
    CHECK(original && original != INVALID_HANDLE_VALUE);
    HANDLE copy = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), original, GetCurrentProcess(), &copy, 0, FALSE,
                          DUPLICATE_SAME_ACCESS));
    CHECK(SetEvent(gate) && WaitForSingleObject(copy, 5000) == WAIT_OBJECT_0);
    CHECK(count == 1);
    DWORD result = 0x999;
    CHECK(GetExitCodeThread(copy, &result) && result == 0);
    CHECK(!GetExitCodeThread(original, &result));
    CHECK(CloseHandle(copy) && CloseHandle(gate));

    unsigned char bytes[6] = {0xee, 0, 0, 0, 0, 0xee};
    HANDLE thread = (HANDLE)begin_ex(NULL, 0, extended, (void *)(uintptr_t)0xcafe1234, CREATE_SUSPENDED,
                                     (unsigned *)(bytes + 1));
    CHECK(thread);
    unsigned id;
    memcpy(&id, bytes + 1, 4);
    CHECK(bytes[0] == 0xee && bytes[5] == 0xee && GetThreadId(thread) == id);
    CHECK(WaitForSingleObject(thread, 0) == WAIT_TIMEOUT && count == 1);
    CHECK(ResumeThread(thread) == 1 && WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    CHECK(count == 2 && GetExitCodeThread(thread, &result) && result == 0xcafe1234);
    CHECK(CloseHandle(thread));

    unsigned char raw[26];
    memset(raw, 0x55, sizeof(raw));
    void *table = raw + 1;
    CHECK(init(table) == 0 && append(table, first) == 0);
    for (int i = 0; i < 40; ++i)
        CHECK(append(table, NULL) == 0);
    CHECK(append(table, second) == 0 && init(table) == 0 && run(table) == 0);
    CHECK(order == 21 && raw[0] == 0x55 && raw[25] == 0x55);
    CHECK(!run(table) && order == 21);
    CHECK(!onexit(at_exit));
    cleanup();
    CHECK(order == 24 && !onexit(at_exit));
    cleanup();
    CHECK(order == 27);
    puts("PASS ucrt_thread_exit");
    return 0;
}
