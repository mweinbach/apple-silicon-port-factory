/* Guest process-local USER and GDI handle counters and high-water marks. */
#undef _WIN32_WINNT
#include "check.h"
#define USE(module, name)                                                         \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
int main(void) {
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(u && g);
    USE(u, GetGuiResources);
    USE(u, CreateMenu);
    USE(u, CreatePopupMenu);
    USE(u, AppendMenuW);
    USE(u, DestroyMenu);
    USE(u, BeginDeferWindowPos);
    USE(u, EndDeferWindowPos);
    USE(u, CreateAcceleratorTableW);
    USE(u, DestroyAcceleratorTable);
    USE(u, CreateIcon);
    USE(u, CopyIcon);
    USE(u, DestroyIcon);
    USE(g, CreateSolidBrush);
    USE(g, DeleteObject);
    USE(g, GetStockObject);
    HANDLE me = GetCurrentProcess();
    DWORD users = pGetGuiResources(me, 1);
    HMENU parent = pCreateMenu(), child = pCreatePopupMenu();
    CHECK(parent && child && pAppendMenuW(parent, MF_POPUP, (UINT_PTR)child, L"Child"));
    HDWP batch = pBeginDeferWindowPos(2);
    ACCEL row = {FVIRTKEY, 'A', 12};
    HACCEL accel = pCreateAcceleratorTableW(&row, 1);
    CHECK(batch && accel && pGetGuiResources(me, 1) == users + 4);
    BYTE mask[32] = {0}, pixel[1024] = {0};
    HICON original = pCreateIcon(NULL, 16, 16, 1, 32, mask, pixel);
    HICON copy = pCopyIcon(original);
    CHECK(original && copy && copy != original);
    CHECK(pGetGuiResources(me, 1) == users + 6);
    CHECK(pDestroyIcon(original) && pDestroyIcon(copy));
    CHECK(pEndDeferWindowPos(batch) && pDestroyAcceleratorTable(accel));
    CHECK(pDestroyMenu(parent) && pGetGuiResources(me, 1) == users);
    CHECK(pGetGuiResources(me, 4) >= users + 6);
    DWORD gdi = pGetGuiResources(me, 0);
    CHECK(pGetStockObject(BLACK_BRUSH) && pGetGuiResources(me, 0) == gdi);
    HBRUSH brush = pCreateSolidBrush(0x123456);
    CHECK(brush && pGetGuiResources(me, 0) == gdi + 1);
    CHECK(pDeleteObject(brush) && pGetGuiResources(me, 0) == gdi && pGetGuiResources(me, 2) > gdi);
    CHECK(!pGetGuiResources(NULL, 1) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pGetGuiResources(me, 3) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetGuiResources((HANDLE)(INT_PTR)-2, 0) && GetLastError() == ERROR_NOT_SUPPORTED);
    puts("GUI_RESOURCES_OK");
    puts("PASS user32_gui_resources");
    return 0;
}
