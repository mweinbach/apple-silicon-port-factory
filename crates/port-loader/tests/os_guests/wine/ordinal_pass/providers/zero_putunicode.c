#include "check.h"

typedef void (WINAPI *put_fn)(LPCWSTR, DWORD, BYTE **);

int main(void) {
    HMODULE net = LoadLibraryA("netapi32.dll");
    CHECK(net && is_port_builtin(net));
    put_fn put = (put_fn)(void *)GetProcAddress(net, "NetpLogonPutUnicodeString");
    CHECK(put);
    WCHAR storage[8];
    memset(storage, 0xcd, sizeof(storage));
    BYTE *start = (BYTE *)storage + 1;
    BYTE slot[sizeof(start) + 1];
    memcpy(slot + 1, &start, sizeof(start));
    BYTE **cursor = (BYTE **)(void *)(slot + 1);
    put(L"A\x03b2", 6, cursor);
    BYTE *next;
    memcpy(&next, slot + 1, sizeof(next));
    CHECK(next == start && storage[0] == 0xcdcd && storage[1] == 0xcdcd);
    put(L"A\x03b2", 7, cursor);
    memcpy(&next, slot + 1, sizeof(next));
    CHECK(next == start + 7 && storage[0] == 0xcd);
    CHECK(!memcmp(storage + 1, L"A\x03b2", 6) && storage[4] == 0xcdcd);
    put(NULL, 2, cursor);
    memcpy(&next, slot + 1, sizeof(next));
    CHECK(next == start + 9 && storage[4] == 0 && storage[5] == 0xcdcd);
    puts("PASS zero_putunicode");
    return 0;
}
