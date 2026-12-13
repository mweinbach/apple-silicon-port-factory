#define CHECK_PAGES 1
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>

static int __cdecl compare(void *context, const void *key, const void *value) {
    ++*(int *)context;
    return *(const unsigned char *)key - *(const unsigned char *)value;
}

static volatile unsigned invalid_count;
typedef void(__cdecl *invalid_fn)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
static void __cdecl invalid(const wchar_t *expr, const wchar_t *func, const wchar_t *file, unsigned line,
                            uintptr_t reserved) {
    (void)expr;
    (void)func;
    (void)file;
    (void)line;
    (void)reserved;
    ++invalid_count;
}

int main(void) {
    HMODULE ucrt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(ucrt != NULL);
#define GET(sym) (void *)GetProcAddress(ucrt, sym)
    intptr_t(__cdecl * load)(const char *) = GET("_loaddll");
    int(__cdecl * unload)(intptr_t) = GET("_unloaddll");
    FARPROC(__cdecl * resolve)(intptr_t, const char *, int) = GET("_getdllprocaddr");
    int *(__cdecl * crt_errno)(void) = GET("_errno");
    unsigned long *(__cdecl * dos_errno)(void) = GET("__doserrno");
    intptr_t(__cdecl * wait_child)(int *, intptr_t, int) = GET("_cwait");
    intptr_t(__cdecl * spawn)(int, const char *, const char *const *) = GET("_spawnvp");
    intptr_t(__cdecl * spawnvarg)(int, const char *, const char *, ...) = GET("_spawnlpe");
    invalid_fn(__cdecl * set_invalid)(invalid_fn) = GET("_set_thread_local_invalid_parameter_handler");
    void *(__cdecl * search)(const void *, void *, unsigned *, size_t,
                             int(__cdecl *)(void *, const void *, const void *), void *) = GET("_lsearch_s");
    const unsigned short *wide_data = GET("_wctype");
    const unsigned short *(__cdecl * wide_table)(void) = GET("__pwctype_func");
    size_t(__cdecl * length)(const wchar_t *, size_t) = GET("__wcsncnt");
    CHECK(load && unload && resolve && crt_errno && dos_errno && wait_child && spawn && spawnvarg &&
          set_invalid && search && length);
    CHECK(wide_data && wide_table && wide_data + 1 == wide_table());
    CHECK((wide_data[1 + 'A'] & 1) && length(L"abc", 2) == 2 && length(L"abc", 5) == 3);
    intptr_t kernel = load("kernel32.dll");
    CHECK(kernel);
    CHECK(resolve(kernel, "GetCurrentProcessId", 1) == NULL && resolve(kernel, NULL, 65536) == NULL);
    DWORD(WINAPI * pid)(void) = (void *)resolve(kernel, "GetCurrentProcessId", -1);
    CHECK(pid && pid() == GetCurrentProcessId());
    CHECK(unload(kernel) == 0);

    unsigned char canary[6] = {0x91, 2, 0, 0, 0, 0x92};
    unsigned char array[7] = {1, 2, 3, 4, 0, 0, 0xee}, needle[2] = {5, 6};
    int calls = 0;
    CHECK(search(needle, array, (unsigned *)(canary + 1), 2, compare, &calls) == array + 4);
    CHECK(search(needle, array, (unsigned *)(canary + 1), 2, compare, &calls) == array + 4);
    CHECK(canary[1] == 3 && calls == 5 && array[4] == 5 && array[5] == 6 && array[6] == 0xee);
    CHECK(wait_child((int *)(canary + 1), -1, 0) == -1);
    CHECK(canary[0] == 0x91 && canary[1] == 0xff && canary[4] == 0xff && canary[5] == 0x92);
    CHECK(*crt_errno() == ECHILD && *dos_errno() == ERROR_INVALID_HANDLE);

    invalid_fn saved = set_invalid(invalid);
    const char *bad_argv[] = {"", NULL};
    CHECK(spawn(0, "none", bad_argv) == -1 && *crt_errno() == EINVAL);
    CHECK(invalid_count == 1);
    CHECK(set_invalid(saved) == invalid);
    /* Trigger E2BIG while parsing envp beyond the twelfth variadic slot.
       No program is ever run by this test. */
    static char huge[32769];
    memset(huge, 'a', sizeof(huge) - 1);
    const char *env[] = {huge, NULL};
    CHECK(spawnvarg(0, "crt-unused.nope", "p", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
                    NULL, env) == -1);
    CHECK(*crt_errno() == E2BIG);
#ifdef CHECK_PAGES
    /* No executable lookup is allowed to reach a successful launch. A lone
       colon has no executable leaf. The pointer vector itself straddles
       two readable 4 KiB guest pages next to a protected third one. */
    unsigned char *base = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(base);
    unsigned char *edge = base + 0x2000;
    const char *file = (const char *)edge - 2;
    const char *entries[2] = {(const char *)edge - 6, NULL};
    const char *const *odd = (const char *const *)(void *)(base + 0xffd);
    memcpy(edge - 6, "app\0:\0", 6);
    memcpy(base + 0xffd, entries, sizeof(entries));
    DWORD old;
    CHECK(VirtualProtect(edge, 0x1000, PAGE_READWRITE | PAGE_GUARD, &old));
    CHECK(spawn(0, file, odd) == -1 && *crt_errno() == ENOENT);
    CHECK(spawn(0, file, (const char *const *)(void *)(edge - 3)) == -1 && *crt_errno() == EFAULT);
    CHECK(spawn(0, (const char *)edge, odd) == -1 && *crt_errno() == EFAULT);
    MEMORY_BASIC_INFORMATION view;
    CHECK(VirtualQuery(edge, &view, sizeof(view)) == sizeof(view));
    CHECK(view.Protect == (PAGE_READWRITE | PAGE_GUARD));
    CHECK(VirtualFree(base, 0, MEM_RELEASE));
    intptr_t(__cdecl * wide)(int, const wchar_t *, const wchar_t *const *) = GET("_wspawnvp");
    const wchar_t unpaired[] = {0xd800, 0};
    const wchar_t *bad_text[] = {unpaired, NULL};
    CHECK(wide && wide(0, L":", bad_text) == -1 && *crt_errno() == EILSEQ);
#endif
    puts("ucrt process and callback checks passed");
    puts("PASS ucrt_process");
    return 0;
}
