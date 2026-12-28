// Observe the actual GDI entry before and after transfer preparation.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)

int main(void) {
    HMODULE nt = LoadLibraryW(L"win32u.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(nt && g);
    BIND(nt, BOOL, NtGdiMakeObjectXferable, HDC, DWORD);
    BIND(nt, BOOL, NtGdiMakeObjectUnXferable, HDC);
    BIND(nt, LONG, NtGdiGetEntry, UINT, void *);
    BIND(nt, HDC, NtGdiCreateCompatibleDC, HDC);
    BIND(g, HDC, CreateCompatibleDC, HDC);
    BIND(g, BOOL, DeleteDC, HDC);
    BIND(g, int, SaveDC, HDC);
    BIND(g, BOOL, RestoreDC, HDC, int);
    BIND(g, DWORD, GetObjectType, HGDIOBJ);
    BIND(g, HRGN, CreateRectRgn, int, int, int, int);
    BIND(g, BOOL, DeleteObject, HGDIOBJ);
    DWORD owner = GetCurrentProcessId() & ~3u;
    DWORD other = owner + 4;
    HDC a = NtGdiCreateCompatibleDC(NULL);
    CHECK(a && GetObjectType(a) == OBJ_MEMDC);
    CHECK(NtGdiMakeObjectUnXferable(a));
    SetLastError(0x458);
    CHECK(NtGdiMakeObjectXferable(a, other));
    CHECK(GetLastError() == 0x458);
    UINT slot = (UINT)((ULONG_PTR)a & 0xffff);
    BYTE raw[26], *e = raw + 1;
    memset(raw, 0x55, sizeof(raw));
    CHECK(NtGdiGetEntry(slot, e) == 0);
    CHECK(raw[0] == 0x55 && raw[25] == 0x55);
    CHECK(e[14] == 1 && e[15] == 0x20);
    WORD unique;
    DWORD pid;
    memcpy(&unique, e + 12, sizeof(unique));
    memcpy(&pid, e + 8, sizeof(pid));
    CHECK(unique == (WORD)((ULONG_PTR)a >> 16) && pid == owner);
    CHECK(!NtGdiMakeObjectXferable(a, owner));
    CHECK(NtGdiGetEntry(slot, e) == 0 && e[15] == 0x20);
    HDC b = CreateCompatibleDC(a);
    UINT bslot = (UINT)((ULONG_PTR)b & 0xffff);
    CHECK(b && bslot != slot && NtGdiGetEntry(bslot, e) == 0 && !e[15]);
    CHECK(SaveDC(a) == 1);
    CHECK(NtGdiMakeObjectUnXferable(a));
    CHECK(RestoreDC(a, -1));
    CHECK(NtGdiGetEntry(slot, e) == 0 && !e[15]);
    CHECK(NtGdiMakeObjectUnXferable(a));
    HRGN r = CreateRectRgn(0, 0, 1, 1);
    CHECK(r && !NtGdiMakeObjectXferable((HDC)r, other));
    CHECK(DeleteObject(r));
    CHECK(NtGdiMakeObjectXferable(b, other));
    CHECK(NtGdiGetEntry(bslot, e) == 0 && e[15] == 0x20);
    CHECK(DeleteDC(b));
    CHECK(!NtGdiMakeObjectXferable(b, other));
    CHECK(!NtGdiMakeObjectUnXferable(b));
    CHECK(NtGdiGetEntry(bslot, e) < 0);
    CHECK(DeleteDC(a));
    puts("PASS zero_xfer458");
    return 0;
}
