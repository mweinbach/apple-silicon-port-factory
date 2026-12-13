// Caller-owned user environment, unaligned OPENASINFO and invalid UI requests.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *regenerate_fn)(void **, BOOL);
typedef BOOL (WINAPI *destroy_fn)(void *);
typedef HRESULT (WINAPI *open_fn)(HWND, const void *);
typedef int (WINAPI *restart_fn)(HWND, LPCWSTR, DWORD);
typedef DWORD (WINAPI *cpl_fn)(HMODULE, void *, DWORD,DWORD,DWORD,DWORD);
typedef BOOL (WINAPI *watch_fn)(DWORD,DWORD,DWORD,DWORD);
typedef BOOL (WINAPI *show_fn)(HWND,DWORD,LPCWSTR,LPCWSTR);
typedef HRESULT (WINAPI *legacy_help_fn)(HWND, LPCWSTR, UINT, ULONG_PTR);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), env = LoadLibraryW(L"userenv.dll");
    CHECK(shell && env);
    regenerate_fn regen = (regenerate_fn)GetProcAddress(shell, "RegenerateUserEnvironment");
    destroy_fn release = (destroy_fn)GetProcAddress(env, "DestroyEnvironmentBlock");
    open_fn open_with = (open_fn)GetProcAddress(shell, "SHOpenWithDialog");
    restart_fn restart = (restart_fn)GetProcAddress(shell, MAKEINTRESOURCEA(59));
    cpl_fn applet = (cpl_fn)GetProcAddress(shell, MAKEINTRESOURCEA(166));
    watch_fn watch = (watch_fn)GetProcAddress(shell, MAKEINTRESOURCEA(5));
    show_fn show = (show_fn)GetProcAddress(shell, MAKEINTRESOURCEA(178));
    legacy_help_fn help = (legacy_help_fn)GetProcAddress(shell, MAKEINTRESOURCEA(127));
    CHECK(regen && release && open_with && restart && applet && watch && show && help);
    CHECK(!regen(NULL, TRUE) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(SetEnvironmentVariableW(L"PF_SHELL_ENV_TEST",L"saved"));
    unsigned char raw[26];
    memset(raw,0xa5,sizeof(raw));
    CHECK(regen((void **)(raw+1),FALSE));
    WCHAR *block;
    memcpy(&block,raw+1,sizeof(block));
    CHECK(block && raw[0]==0xa5 && raw[9]==0xa5);
    CHECK(SetEnvironmentVariableW(L"PF_SHELL_ENV_TEST",NULL));
    int found = 0;
    for (WCHAR *p = block; *p; p += wcslen(p)+1) {
        if (!wcscmp(p,L"PF_SHELL_ENV_TEST=saved")) ++found;
    }
    CHECK(found == 1 && release(block));
    struct { const WCHAR *file; const WCHAR *label; DWORD flags; } input = {L"unused",NULL,0x10};
    memcpy(raw+1,&input,sizeof(input));
    CHECK(open_with(NULL,raw+1)==E_INVALIDARG && !memcmp(raw+1,&input,sizeof(input)));
    CHECK(!show(NULL,0,L"unused",NULL) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(!restart((HWND)(UINT_PTR)0x12345,NULL,0) && GetLastError()==ERROR_INVALID_WINDOW_HANDLE);
    CHECK(applet(NULL,NULL,0,0,0,0)==0x0deadbee && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(!watch(0,0,0,0) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(help(NULL,NULL,HELP_QUIT,0)==TRUE);
    puts("PASS shell_environment_block");
    return 0;
}
