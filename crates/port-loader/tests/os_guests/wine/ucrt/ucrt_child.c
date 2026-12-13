#undef _WIN32_WINNT
#include "check.h"

/* This optional test requires the trusted PE child runner. Invoke with no arguments.
   Only the current test fixture can be launched. Both argv and envp tag the child. */
int main(int argc, char **argv) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    wchar_t marker[32];
    DWORD count = GetEnvironmentVariableW(L"UCRT_SELFTEST_CHILD", marker, 32);
    if (count || argc > 1 || wcsstr(GetCommandLineW(), L"child_marker")) {
        CHECK(count == 3 && wcscmp(marker, L"ok\u20ac") == 0);
        CHECK(argc == 3 && !strcmp(argv[1], "child_marker") && !strcmp(argv[2], "two words"));
        ExitProcess(0x1a2b3c4d);
    }
    CHECK(argc == 1);
    wchar_t image[32768];
    DWORD len = GetModuleFileNameW(NULL, image, 32768);
    CHECK(len && len < 32768);
    HMODULE ucrt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(ucrt);
    intptr_t(__cdecl * spawn)(int, const wchar_t *, const wchar_t *const *, const wchar_t *const *) =
        (void *)GetProcAddress(ucrt, "_wspawnve");
    intptr_t(__cdecl * wait_child)(int *, intptr_t, int) = (void *)GetProcAddress(ucrt, "_cwait");
    CHECK(spawn && wait_child);
    const wchar_t *args[] = {L"self", L"child_marker", L"\"two words\"", NULL};
    const wchar_t *env[] = {L"UCRT_SELFTEST_CHILD=ok\u20ac", NULL};
    intptr_t child = spawn(1, image, args, env);
    CHECK(child != -1 && child != 0);
    int status = 0;
    CHECK(wait_child(&status, child, 0) == child);
    CHECK(status == 0x1a2b3c4d);
    CHECK(!GetExitCodeProcess((HANDLE)child, (DWORD *)&status));
    puts("ucrt child guest checks passed");
    puts("PASS ucrt_child");
    return 0;
}
