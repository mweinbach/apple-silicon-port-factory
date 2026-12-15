#include "check.h"

typedef void (WINAPI *FreeWizard)(HLOCAL);

int main(void) {
    HMODULE mod = LoadLibraryW(L"cryptui.dll");
    CHECK(mod != NULL);
    FreeWizard release = (FreeWizard)(void *)GetProcAddress(mod, "WizardFree");
    CHECK(release && release == (FreeWizard)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(48)));
    SetLastError(604);
    release(NULL);
    CHECK(GetLastError() == 604);
    HLOCAL block = LocalAlloc(LPTR, 83);
    CHECK(block && LocalSize(block) >= 83);
    release((BYTE *)block + 1);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE && LocalSize(block) >= 83);
    release(block);
    CHECK(LocalSize(block) == 0);
    CHECK(LocalFree(block) == block && GetLastError() == ERROR_INVALID_HANDLE);
    HLOCAL movable = LocalAlloc(LMEM_MOVEABLE, 57);
    CHECK(movable && LocalSize(movable) >= 57);
    release(movable);
    CHECK(LocalSize(movable) == 0);
    CHECK(FreeLibrary(mod));
    puts("PASS zero_wizard604");
    return 0;
}
