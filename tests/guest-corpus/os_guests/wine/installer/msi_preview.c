// Preview handle and database lifetime. No dialog or display is created.
// Successful modeless windows are covered by headless native tests.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msiquery.h>
#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); \
    CHECK(p##name)
#define API(name, slot) \
    BIND(name);         \
    CHECK((void *)p##name == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(slot)))
#define EQ(a, b) CHECK((a) == (b))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    API(MsiEnableUIPreview, 35);
    API(MsiPreviewBillboardA, 97);
    API(MsiPreviewBillboardW, 98);
    API(MsiPreviewDialogA, 99);
    API(MsiPreviewDialogW, 100);
    BIND(MsiOpenDatabaseA);
    BIND(MsiCloseHandle);
    MSIHANDLE db = 0, preview = 0;
    unsigned char storage[6];
    memset(storage, 0x9b, sizeof(storage));
    MSIHANDLE *slot = (MSIHANDLE *)(storage + 1);
    EQ(pMsiOpenDatabaseA("", MSIDBOPEN_CREATE, &db), ERROR_SUCCESS);
    CHECK(db);
    EQ(pMsiEnableUIPreview(0, slot), ERROR_INVALID_HANDLE);
    CHECK(storage[1] == 0x9b && storage[4] == 0x9b);
    EQ(pMsiEnableUIPreview(db, NULL), ERROR_INVALID_PARAMETER);
    EQ(pMsiEnableUIPreview(db, slot), ERROR_SUCCESS);
    memcpy(&preview, slot, sizeof(preview));
    CHECK(preview && db != preview && storage[0] == 0x9b && storage[5] == 0x9b);
    EQ(pMsiCloseHandle(db), ERROR_SUCCESS);
    EQ(pMsiPreviewDialogW(db, NULL), ERROR_INVALID_HANDLE);
    EQ(pMsiPreviewDialogA(preview, "Missing"), ERROR_FUNCTION_FAILED);
    EQ(pMsiPreviewBillboardW(preview, L"Status", L"Missing"), ERROR_FUNCTION_FAILED);
    EQ(pMsiPreviewBillboardA(preview, NULL, NULL), ERROR_INVALID_PARAMETER);
    EQ(pMsiPreviewDialogW(preview, NULL), ERROR_SUCCESS);
    EQ(pMsiCloseHandle(preview), ERROR_SUCCESS);
    EQ(pMsiPreviewDialogW(preview, NULL), ERROR_INVALID_HANDLE);
    EQ(pMsiCloseHandle(preview), ERROR_INVALID_HANDLE);
    CHECK(FreeLibrary(msi));
    puts("PASS msi_preview");
    return 0;
}
