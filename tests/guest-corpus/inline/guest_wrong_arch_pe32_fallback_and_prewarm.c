
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <dbghelp.h>
#include <stdio.h>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d, err=%lu)\n", (msg), __LINE__, (unsigned long)GetLastError()); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

int main(void) {
    /* 1. Static import from dbghelp.dll succeeded by skipping game-dir PE32 and falling back to builtin. */
    HANDLE proc = GetCurrentProcess();
    CHECK(SymInitialize(proc, NULL, FALSE) != FALSE, "static dbghelp!SymInitialize");
    CHECK(SymCleanup(proc) != FALSE, "static dbghelp!SymCleanup");
    printf("CORPUS_PE32: static_dbghelp_builtin ok\n");

    /* 2. Dynamic bare LoadLibraryW(L"dbghelp.dll") resolves to the builtin module. */
    HMODULE h_loaded = GetModuleHandleW(L"dbghelp.dll");
    CHECK(h_loaded != NULL, "GetModuleHandleW(dbghelp.dll)");
    HMODULE h_bare = LoadLibraryW(L"dbghelp.dll");
    CHECK(h_bare == h_loaded, "LoadLibraryW(dbghelp.dll) matches loaded builtin");
    CHECK(FreeLibrary(h_bare) != FALSE, "FreeLibrary(dbghelp.dll)");
    printf("CORPUS_PE32: dynamic_dbghelp_builtin ok\n");

    /* 3. Unloaded builtin shadowed by game-dir 32-bit PE32: explicit path fails with
          ERROR_BAD_EXE_FORMAT, while bare LoadLibraryW skips PE32 and loads builtin. */
    CHECK(GetModuleHandleW(L"version.dll") == NULL, "version.dll not loaded yet");
    SetLastError(0);
    HMODULE h_exp_ver = LoadLibraryW(L".\\version.dll");
    DWORD err_exp_ver = GetLastError();
    CHECK(h_exp_ver == NULL && err_exp_ver == ERROR_BAD_EXE_FORMAT,
          "explicit LoadLibraryW(.\\version.dll) -> ERROR_BAD_EXE_FORMAT");
    HMODULE h_bare_ver = LoadLibraryW(L"version.dll");
    CHECK(h_bare_ver != NULL, "bare LoadLibraryW(version.dll) falls back to builtin");
    CHECK(GetProcAddress(h_bare_ver, "GetFileVersionInfoSizeW") != NULL,
          "builtin version.dll exports GetFileVersionInfoSizeW");
    CHECK(FreeLibrary(h_bare_ver) != FALSE, "FreeLibrary(version.dll)");
    printf("CORPUS_PE32: dynamic_unloaded_version_builtin ok\n");

    /* 4. Explicit path to 32-bit PE32 dbghelp.dll and only32.dll must fail with ERROR_BAD_EXE_FORMAT (193). */
    SetLastError(0);
    HMODULE h_exp_dbg = LoadLibraryW(L".\\dbghelp.dll");
    DWORD err_exp_dbg = GetLastError();
    CHECK(h_exp_dbg == NULL && err_exp_dbg == ERROR_BAD_EXE_FORMAT,
          "explicit LoadLibraryW(.\\dbghelp.dll) -> ERROR_BAD_EXE_FORMAT");

    SetLastError(0);
    HMODULE h_exp_only = LoadLibraryW(L".\\only32.dll");
    DWORD err_exp_only = GetLastError();
    CHECK(h_exp_only == NULL && err_exp_only == ERROR_BAD_EXE_FORMAT,
          "explicit LoadLibraryW(.\\only32.dll) -> ERROR_BAD_EXE_FORMAT");
    printf("CORPUS_PE32: explicit_bad_exe_format ok\n");

    /* 4. Bare LoadLibraryW(L"only32.dll") skips 32-bit candidate and fails with ERROR_MOD_NOT_FOUND (126). */
    SetLastError(0);
    HMODULE h_bare_only = LoadLibraryW(L"only32.dll");
    DWORD err_bare_only = GetLastError();
    CHECK(h_bare_only == NULL && err_bare_only == ERROR_MOD_NOT_FOUND,
          "bare LoadLibraryW(only32.dll) -> ERROR_MOD_NOT_FOUND");
    printf("CORPUS_PE32: bare_only32_mod_not_found ok\n");

    printf("CORPUS_PE32: PASS ALL\n");
    fflush(stdout);
    return 0;
}
