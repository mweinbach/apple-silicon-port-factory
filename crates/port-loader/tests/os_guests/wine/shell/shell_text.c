// Ordinal-only NT Unicode string helpers. On Win64 both sides are UTF-16.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <shlobj.h>
#define ORD(n) ((void *)GetProcAddress(shell, MAKEINTRESOURCEA(n)))
typedef BOOL(WINAPI *Bounded)(PWSTR, int, PCWSTR, int);
typedef BOOL(WINAPI *Whole)(PWSTR, PCWSTR);
typedef BOOL(WINAPI *StringRet)(PWSTR, DWORD, STRRET *, PCUITEMID_CHILD);
_Static_assert(sizeof(STRRET) == 272, "Win64 STRRET");
int main(void) {
    HMODULE shell = LoadLibraryA("shell32.dll"), ole = LoadLibraryA("ole32.dll");
    CHECK(shell && ole);
    Bounded from_ole = ORD(78), to_ole = ORD(79);
    Whole whole = ORD(163);
    StringRet convert = ORD(96);
    __typeof__(&CoFreeUnusedLibraries) sweep = ORD(123);
    __typeof__(&CoTaskMemAlloc) allocate = (void *)GetProcAddress(ole, "CoTaskMemAlloc");
    CHECK(from_ole && to_ole && whole && convert && allocate && sweep);
    CHECK(!GetProcAddress(shell, "#78") && !GetProcAddress(shell, "#79"));
    CHECK(!GetProcAddress(shell, "OleStrToStrN") && !GetProcAddress(shell, "StrToOleStrN"));
    CHECK(!GetProcAddress(shell, "StrToOleStr") && !GetProcAddress(shell, "StrRetToStrN"));
    CHECK(!GetProcAddress(shell, "SHFreeUnusedLibraries"));
    const WCHAR data[] = {0x263a, 0xd834, 0xdd1e, 0x41, 0};
    BYTE result[12];
    memset(result, 0xaa, sizeof(result));
    PWSTR dst = (PWSTR)(result + 1);
    CHECK(from_ole(dst, 3, data, 1) == 2 && !memcmp(result + 1, data, 4));
    CHECK(!result[5] && !result[6] && result[7] == 0xaa);
    CHECK(to_ole(dst, 5, data, 0) == 4 && !memcmp(result + 1, data, sizeof(data)));
    CHECK(to_ole(dst, 0, data, 0) == 4 && !memcmp(result + 1, data, sizeof(data)));
    CHECK(whole(dst, L"NT") == 2 && !memcmp(result + 1, L"NT", 6));
    BYTE storage[sizeof(STRRET) + 2];
    memset(storage, 0xdd, sizeof(storage));
    STRRET *packed = (STRRET *)(storage + 1);
    STRRET ret = {0};
    ret.uType = STRRET_WSTR;
    ret.pOleStr = allocate(sizeof(data));
    CHECK(ret.pOleStr);
    memcpy(ret.pOleStr, data, sizeof(data));
    memcpy(storage + 1, &ret, sizeof(ret));
    CHECK(!convert(dst, 0, packed, NULL));
    CHECK(convert(dst, 3, packed, NULL));
    memcpy(&ret, storage + 1, sizeof(ret));
    CHECK(!ret.pOleStr && !result[1] && !result[2]);
    ret.uType = STRRET_CSTR;
    memcpy(ret.cStr, "item", 5);
    memcpy(storage + 1, &ret, sizeof(ret));
    CHECK(convert(dst, 5, packed, NULL) && !memcmp(result + 1, L"item", 10));
    ret.uType = STRRET_OFFSET;
    ret.uOffset = 3;
    memcpy(storage + 1, &ret, sizeof(ret));
    const BYTE id[] = {8, 0, 1, 'n', 'a', 'm', 'e', 0, 0, 0};
    CHECK(convert(dst, 5, packed, (PCUITEMID_CHILD)id) && !memcmp(result + 1, L"name", 10));
    ret.uType = 3;
    memcpy(storage + 1, &ret, sizeof(ret));
    CHECK(convert(dst, 0, packed, NULL) && !memcmp(result + 1, L"name", 10));
    CHECK(convert(dst, 5, packed, NULL) && !result[1] && !result[2]);
    CHECK(result[0] == 0xaa && result[11] == 0xaa);
    CHECK(storage[0] == 0xdd && storage[sizeof(storage) - 1] == 0xdd);
    sweep();
    puts("PASS shell_text");
    return 0;
}
