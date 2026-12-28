// Each optional CLR export is resolved only after the host selects a runtime.
#include "check.h"

typedef HRESULT (WINAPI *setup_fn)(void);
typedef HRESULT (WINAPI *lock_fn)(setup_fn, setup_fn *, setup_fn *);
typedef HRESULT (WINAPI *version_fn)(HANDLE, LPWSTR, DWORD, DWORD *);
typedef LONG *(WINAPI *auto_fn)(void);
typedef void (WINAPI *update_fn)(void);
typedef void *(WINAPI *compile_fn)(void);
static setup_fn begin, end;
static unsigned calls;
static auto_fn auto_enter;
static update_fn update;
static compile_fn compile;

static HRESULT WINAPI setup(void) {
    if (++calls != 1 || begin() != S_OK) return E_FAIL;
    // Reentrant lookups must never issue a second notification.
    update();
    if (auto_enter() || compile()) return E_FAIL;
    return end();
}

int main(void) {
    HMODULE shim = LoadLibraryA("mscoree.dll");
    CHECK(shim && is_port_builtin(shim));
    lock_fn install = (lock_fn)(void *)GetProcAddress(shim, "LockClrVersion");
    version_fn version = (version_fn)(void *)GetProcAddress(shim, "GetVersionFromProcess");
    auto_enter = (auto_fn)(void *)GetProcAddress(shim, "InitSSAutoEnterThread");
    update = (update_fn)(void *)GetProcAddress(shim, "UpdateError");
    compile = (compile_fn)(void *)GetProcAddress(shim, "GetCompileInfo");
    CHECK(auto_enter && auto_enter == (auto_fn)(void *)GetProcAddress(shim, (LPCSTR)19));
    CHECK(update && update == (update_fn)(void *)GetProcAddress(shim, (LPCSTR)20));
    CHECK(compile && install && version);
    WCHAR text[64];
    DWORD n = 0;
    CHECK(version(GetCurrentProcess(), text, 64, &n) == E_INVALIDARG);
    CHECK(install(setup, &begin, &begin) == E_INVALIDARG && !begin);
#if FIRST == 1
    // A new executable allocation at the same address is a different callback.
    void *code = VirtualAlloc(NULL, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ);
    CHECK(code && install((setup_fn)code, &begin, &end) == S_OK);
    CHECK(VirtualFree(code, 0, MEM_RELEASE));
    CHECK(VirtualAlloc(code, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ) == code);
    update();
    CHECK(version(GetCurrentProcess(), text, 64, &n) == E_INVALIDARG);
    CHECK(VirtualFree(code, 0, MEM_RELEASE));
#else
    CHECK(install(setup, &begin, &end) == S_OK && !calls);
    CHECK(begin && end && FAILED(begin()));
    SetLastError(0x1234);
#if FIRST == 19
    CHECK(auto_enter() == NULL);
#elif FIRST == 20
    update();
#else
    CHECK(compile() == NULL);
#endif
    CHECK(GetLastError() == ERROR_PROC_NOT_FOUND);
    CHECK(calls == 1 && FAILED(end()));
    CHECK(version(GetCurrentProcess(), text, 64, &n) == S_OK);
    CHECK(n > 1 && n <= 64 && wcslen(text) + 1 == n);
    update();
    CHECK(!auto_enter() && !compile() && calls == 1);
    CHECK(FAILED(install(setup, &begin, &end)));
#endif
    puts("PASS " TEST_NAME);
    return 0;
}
