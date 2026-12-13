// OLE's explicit guest loader references are independent of server sweeps.
#undef _WIN32_WINNT
#include "check.h"

typedef HINSTANCE(WINAPI *load_api)(LPCWSTR, BOOL);
typedef void(WINAPI *free_api)(HINSTANCE);
typedef void(WINAPI *sweep_api)(void);
typedef void(WINAPI *sweep_ex_api)(DWORD, DWORD);
typedef HRESULT(WINAPI *init_api)(void *, DWORD);
typedef void(WINAPI *uninit_api)(void);
typedef DWORD(WINAPI *language_api)(DWORD, LPWSTR, DWORD);

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE base = LoadLibraryW(L"combase.dll");
    CHECK(ole && base);
    load_api load = (void *)GetProcAddress(ole, "CoLoadLibrary");
    free_api release = (void *)GetProcAddress(ole, "CoFreeLibrary");
    init_api init = (void *)GetProcAddress(ole, "CoInitializeEx");
    uninit_api finish = (void *)GetProcAddress(ole, "CoUninitialize");
    sweep_api sweep = (void *)GetProcAddress(ole, "CoFreeUnusedLibraries");
    sweep_ex_api sweep_ex = (void *)GetProcAddress(ole, "CoFreeUnusedLibrariesEx");
    sweep_ex_api base_sweep = (void *)GetProcAddress(base, "CoFreeUnusedLibrariesEx");
    CHECK(load && release && init && finish && sweep && sweep_ex && base_sweep);
    CHECK(!load(NULL, FALSE) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!load(L"ole32-test-nonexistent-library-57.dll", FALSE) && GetLastError() == ERROR_MOD_NOT_FOUND);

    CHECK(init(NULL, 2) == S_OK);
    HINSTANCE first = load(L"version.dll", FALSE);
    HINSTANCE second = load(L"VERSION.DLL", TRUE);
    CHECK(first && second == first);
    CHECK(GetModuleHandleW(L"version.dll") == second);
    release(first);
    sweep();
    sweep_ex(0, 0);
    base_sweep(100, 0);
    CHECK(GetModuleHandleW(L"version.dll") == second);
    language_api language = (void *)GetProcAddress(second, "VerLanguageNameW");
    WCHAR value[128] = {0};
    CHECK(language && language(0x409, value, 128) && value[0]);
    release(second);
    finish();
    CHECK(FreeLibrary(base) && FreeLibrary(ole));
    puts("PASS ole_libraries");
    return 0;
}
