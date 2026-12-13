// Do not open or modify the host clipboard. The full copy and ownership
// roundtrips run under the native test harness with desktop sync disabled.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *put_fn)(void *);
typedef HRESULT (WINAPI *get_fn)(void **);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"avifil32.dll");
    CHECK(dll);
    put_fn put = (put_fn)(void *)GetProcAddress(dll, "AVIPutFileOnClipboard");
    get_fn get = (get_fn)(void *)GetProcAddress(dll, "AVIGetFromClipboard");
    CHECK(put && get && GetProcAddress(dll, "AVIClearClipboard"));
    CHECK(put(NULL) == (HRESULT)0x8004406c);
    CHECK(get(NULL) == (HRESULT)0x8004406c);
    puts("PASS media_avi_clipboard");
    return 0;
}
