#include "check.h"

typedef LONG_PTR (WINAPI *cleanup_fn)(HANDLE, DWORD);
typedef HCURSOR (WINAPI *reserve_fn)(BOOL);

int main(void) {
    HMODULE dll = LoadLibraryW(L"win32u.dll");
    CHECK(dll != NULL);
    cleanup_fn cleanup = (cleanup_fn)(void *)GetProcAddress(dll, "NtUserWOWCleanup");
    CHECK(cleanup != NULL);
    HANDLE self = GetCurrentProcess();
    ACCEL entries[] = {{FVIRTKEY, 'X', 42}, {FVIRTKEY | FSHIFT, 'Y', 43}};
    HACCEL a = CreateAcceleratorTableW(entries, 2);
    HACCEL b = CreateAcceleratorTableA(entries, 1);
    CHECK(a && b && a != b);
    CHECK(cleanup(self, 0) == 1 && cleanup(NULL, 0x10000) == 1);
    CHECK(CopyAcceleratorTableW(a, NULL, 0) == 2);
    CHECK(CopyAcceleratorTableW(b, NULL, 0) == 1);
    HMENU m = CreatePopupMenu();
    CHECK(m != NULL);
    CHECK(cleanup(NULL, 0) == 0 && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(IsMenu(m) && DestroyMenu(m));
    reserve_fn reserve = (reserve_fn)(void *)GetProcAddress(dll, "NtUserCreateEmptyCursorObject");
    CHECK(reserve != NULL);
    HCURSOR pending = reserve(FALSE);
    CHECK(pending && cleanup(NULL, 0) == 0 && DestroyCursor(pending));
    UINT_PTR timer = SetTimer(NULL, 0, 60000, NULL);
    CHECK(timer != 0 && cleanup(NULL, 0) == 0);
    CHECK(KillTimer(NULL, timer));
    CHECK(GetGuiResources(self, GR_USEROBJECTS) == 2);
    CHECK(CopyAcceleratorTableW(a, NULL, 0) == 2);
    CHECK(CopyAcceleratorTableW(b, NULL, 0) == 1);
    SetLastError(0x580);
    CHECK(cleanup(NULL, 0) == 1 && GetLastError() == 0x580);
    CHECK(GetGuiResources(self, GR_USEROBJECTS) == 0);
    CHECK(CopyAcceleratorTableW(a, NULL, 0) == 0);
    CHECK(!DestroyAcceleratorTable(b));
    HACCEL c = CreateAcceleratorTableW(entries, 2);
    CHECK(c && c != a && c != b);
    CHECK(CopyAcceleratorTableA(a, NULL, 0) == 0);
    CHECK(DestroyAcceleratorTable(c));
    puts("PASS zero_cleanup580");
    return 0;
}
