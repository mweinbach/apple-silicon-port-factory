// Exercise mscoree's named ordinal, the workstation forward and the Ex count.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *message_fn)(UINT, LPWSTR, int, int);
typedef HRESULT (WINAPI *message_ex_fn)(LCID, UINT, LPWSTR, int, int, int *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    HMODULE impl = LoadLibraryW(L"mscorwks.dll");
    CHECK(shim && impl);
    message_fn slot = (message_fn)(void *)GetProcAddress(shim, MAKEINTRESOURCEA(22));
    message_fn name = (message_fn)(void *)GetProcAddress(shim, "LoadStringRC");
    message_fn forward = (message_fn)(void *)GetProcAddress(impl, "LoadStringRC");
    message_ex_fn ex = (message_ex_fn)(void *)GetProcAddress(impl, "LoadStringRCEx");
    CHECK(slot && name && forward && ex);
    CHECK(slot == name);
    CHECK(!GetProcAddress(shim, "#22"));
    WCHAR text[128] = {0x2345, 0xabcd};
    int used = 42;
    CHECK(slot(0, NULL, 1, 1) == E_INVALIDARG);
    CHECK(ex(0, 0, text, -1, 0, &used) == E_INVALIDARG);
    CHECK(used == 42 && text[0] == 0x2345);
    CHECK(slot(0, text, 2, 0) == E_FAIL);
    CHECK(!text[0] && text[1] == 0xabcd);
    const UINT id = 0x80131701u;
    CHECK(ex(0x409, id, text, 1, 0, &used) == HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    CHECK(!text[0] && text[1] == 0xabcd && !used);
    CHECK(ex(0x409, id, text, 128, 1, &used) == S_OK);
    CHECK(used > 0 && used < 127 && (int)wcslen(text) == used);
    text[used + 1] = 0x1234;
    CHECK(ex(0x409, id, text, used + 1, 0, &used) == S_OK);
    CHECK(text[used + 1] == 0x1234);
    WCHAR other[128];
    CHECK(slot(id, text, 128, 0) == S_OK);
    CHECK(forward(id, other, 128, 1) == S_OK && !wcscmp(text, other));
    CHECK(ex(0x409, 0xdeadbeef, text, 128, 0, &used) == E_NOTIMPL);
    CHECK(!used && !text[0]);
    puts("PASS clr_messages");
    return 0;
}
