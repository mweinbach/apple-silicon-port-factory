#undef _WIN32_WINNT
#include "check.h"

/* Direct CRT dispatch only. No native fault is raised. */
typedef void(__cdecl *handler_fn)(int, int);
typedef handler_fn(__cdecl *signal_fn)(int, handler_fn);
static signal_fn install;
static int(__cdecl *send_signal)(int);
static int *(__cdecl *fpecode)(void);
static void **(__cdecl *exception_slot)(void);
static void *expected_record;
static unsigned volatile calls, failures;
static void __cdecl inner(int sig, int sub) {
    ++calls;
    if (sig != 11 || sub || *exception_slot() || *fpecode() != 0x83)
        ++failures;
}
static void __cdecl outer(int sig, int sub) {
    ++calls;
    if (sig != 8 || sub != 0x83 || *exception_slot() != expected_record || *fpecode() != 0x83)
        ++failures;
    if (install(11, inner) || send_signal(11))
        ++failures;
    if (*exception_slot() != expected_record || *fpecode() != 0x83)
        ++failures;
}
int main(void) {
    HMODULE ucrt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(ucrt);
#define GET(name) (void *)GetProcAddress(ucrt, name)
    install = GET("signal");
    send_signal = GET("raise");
    fpecode = GET("__fpecode");
    exception_slot = GET("__pxcptinfoptrs");
    int(__cdecl * filter)(unsigned long, void *) = GET("_seh_filter_exe");
    int(__cdecl * dll)(unsigned long, void *) = GET("_seh_filter_dll");
    CHECK(install && send_signal && fpecode && exception_slot && filter && dll);
    EXCEPTION_RECORD record = {0};
    record.ExceptionCode = EXCEPTION_FLT_DIVIDE_BY_ZERO;
    EXCEPTION_POINTERS pointers = {&record, NULL};
    unsigned char storage[sizeof(pointers) + 2];
    memcpy(storage + 1, &pointers, sizeof(pointers));
    expected_record = storage + 1;
    void *saved_ep = *exception_slot();
    int saved_fpe = *fpecode();
    *exception_slot() = &record;
    *fpecode() = 0x42;
    handler_fn saved_av = install(11, NULL);
    handler_fn saved_fp = install(8, outer);
    CHECK(dll(record.ExceptionCode, expected_record) == 0);
    CHECK(filter(record.ExceptionCode, expected_record) == -1 && calls == 2 && !failures);
    CHECK(*exception_slot() == &record && *fpecode() == 0x42);
    CHECK(filter(record.ExceptionCode, expected_record) == 0);
    install(11, saved_av);
    install(8, saved_fp);
    *exception_slot() = saved_ep;
    *fpecode() = saved_fpe;

    char ***(__cdecl * table)(void) = GET("__p__environ");
    wchar_t ***(__cdecl * wtable)(void) = GET("__p__wenviron");
    char *(__cdecl * value)(const char *) = GET("getenv");
    wchar_t *(__cdecl * wvalue)(const wchar_t *) = GET("_wgetenv");
    int(__cdecl * put)(const char *) = GET("_putenv");
    int(__cdecl * wput)(const wchar_t *) = GET("_wputenv");
    CHECK(table && wtable && value && wvalue && put && wput);
    char ***initial = GET("__dcrt_initial_narrow_environment");
    char **(__cdecl * initial_table)(void) = GET("_get_initial_narrow_environment");
    wchar_t *(__cdecl * raw_environment)(void) = GET("__dcrt_get_wide_environment_from_os");
    void(__cdecl * release)(void *) = GET("free");
    CHECK(initial && initial_table && raw_environment && release);
    CHECK(*initial && *initial == initial_table() && *initial != *table());
    CHECK(!put("CRT_ENTRY_TEST_A=") && !put("CRT_ENTRY_TEST_B="));
    size_t count = 0;
    while ((*table())[count])
        ++count;
    CHECK(!put("CRT_ENTRY_TEST_A=alpha"));
    char *a = (*table())[count];
    wchar_t *wa = (*wtable())[count];
    CHECK(a && wa && !strcmp(a, "CRT_ENTRY_TEST_A=alpha"));
    CHECK(value("crt_entry_test_a") == a + 17 && wvalue(L"crt_entry_test_A") == wa + 17);
    CHECK(SetEnvironmentVariableA("CRT_ENTRY_PRIVATE", "win32"));
    CHECK(!wput(L"CRT_ENTRY_TEST_B=\u03b2"));
    CHECK(!value("CRT_ENTRY_PRIVATE"));
    wchar_t *block = raw_environment();
    CHECK(block);
    int found = 0;
    for (const wchar_t *p = block; *p; p += wcslen(p) + 1)
        if (!wcscmp(p, L"CRT_ENTRY_PRIVATE=win32"))
            found = 1;
    release(block);
    CHECK(found && *initial == initial_table());
    CHECK((*table())[count] == a && (*wtable())[count] == wa);
    wchar_t *wb = (*wtable())[count + 1];
    CHECK(!wcscmp(wb, L"CRT_ENTRY_TEST_B=\u03b2"));
    CHECK(!put("CRT_ENTRY_TEST_A=") && (*wtable())[count] == wb);
    CHECK(!put("CRT_ENTRY_TEST_B="));
    CHECK(SetEnvironmentVariableA("CRT_ENTRY_PRIVATE", NULL));
    puts("ucrt signal and environment checks passed");
    puts("PASS ucrt_signal_env");
    return 0;
}
