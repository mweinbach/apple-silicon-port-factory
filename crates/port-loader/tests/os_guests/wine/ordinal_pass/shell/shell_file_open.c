// Shell32 #97, #103 and #714. The two spellings represent one logical
// item, although the original PIDL is freed before signaling.
#undef _WIN32_WINNT
#include "check.h"

typedef void *(WINAPI *make_fn)(LPCWSTR);
typedef void (WINAPI *free_fn)(void *);
typedef BOOL (WINAPI *wait_fn)(const void *, DWORD, DWORD);
typedef BOOL (WINAPI *signal_fn)(const void *);
typedef BOOL (WINAPI *temp_fn)(LPCWSTR);
typedef HRESULT (WINAPI *ole_fn)(LPARAM);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE sh = LoadLibraryW(L"shell32.dll");
    CHECK(sh);
    make_fn make = (make_fn)GetProcAddress(sh, "SHSimpleIDListFromPath");
    free_fn release = (free_fn)GetProcAddress(sh, "ILFree");
    wait_fn wait = (wait_fn)GetProcAddress(sh, MAKEINTRESOURCEA(97));
    signal_fn signal_open = (signal_fn)GetProcAddress(sh, "SignalFileOpen");
    signal_fn signal_slot = (signal_fn)GetProcAddress(sh, MAKEINTRESOURCEA(103));
    temp_fn temporary = (temp_fn)GetProcAddress(sh, MAKEINTRESOURCEA(714));
    ole_fn load = (ole_fn)GetProcAddress(sh, MAKEINTRESOURCEA(151));
    CHECK(make && release && wait && signal_open && signal_slot && temporary && load);
    CHECK(!GetProcAddress(sh, "SHWaitForFileToOpen") && !GetProcAddress(sh, "#97"));
    CHECK(!GetProcAddress(sh, "PathIsTemporaryW") && !GetProcAddress(sh, "#714"));
    CHECK(!GetProcAddress(sh, "SHLoadOLE") && load(0) == S_OK);
    WCHAR tmp[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, tmp);
    CHECK(n > 0 && n < MAX_PATH);
    SetLastError(0x2aaa);
    CHECK(temporary(tmp) && GetLastError() == 0x2aaa);
    CHECK(!temporary(NULL) && !signal_open(NULL));
    void *one = make(L"Q:\\shell_probe\\one.bin");
    void *same = make(L"Q:\\shell_probe\\ONE.BIN");
    void *other = make(L"Q:\\shell_probe\\two.bin");
    CHECK(one && same && other);
    CHECK(!wait(one, 0x80, 0) && !signal_slot(one));
    CHECK(wait(one, 1, 0));
    release(one);
    CHECK(!wait(same, 4, 0) && GetLastError() == ERROR_TIMEOUT);
    CHECK(!signal_open(other) && !wait(same, 4, 0));
    CHECK(signal_slot(same) && wait(same, 4 | 2, 100));
    CHECK(!signal_open(same) && !wait(same, 2, 0));
    CHECK(wait(other, 1, 0) && signal_open(other) && wait(other, 6, 0));
    release(other);
    release(same);
    puts("PASS shell_file_open");
    return 0;
}
