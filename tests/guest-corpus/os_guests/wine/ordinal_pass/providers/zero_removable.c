#include "check.h"

typedef HRESULT (WINAPI *Classify)(LPCWSTR, BOOL *);

int main(void) {
    HMODULE storage = LoadLibraryA("windows.storage.dll");
    CHECK(storage && is_port_builtin(storage));
    Classify classify = (Classify)GetProcAddress(storage, "StorageItemHelpers_IsSupportedRemovablePath");
    CHECK(classify);
    unsigned char result[6] = { 0xab, 0, 0, 0, 0, 0xcd };
    CHECK(classify(L"R:\\Music", (BOOL *)(result + 1)) == S_OK);
    BOOL value;
    memcpy(&value, result + 1, sizeof(value));
    CHECK(value == TRUE && result[0] == 0xab && result[5] == 0xcd);
    CHECK((Classify)GetProcAddress(storage, MAKEINTRESOURCEA(609)) == classify);
    CHECK(GetDriveTypeW(L"r:\\") == DRIVE_REMOVABLE);
    CHECK(GetDriveTypeA("R:\\") == DRIVE_REMOVABLE);
    CHECK(CreateDirectoryW(L"R:\\Music", NULL));
    DWORD attrs = GetFileAttributesW(L"R:\\Music");
    CHECK(attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY));
    CHECK(classify(L"R:\\wPsYsTeM", &value) == S_OK && value == FALSE);
    CHECK(classify(L"R:\\WPSystem\\cache", &value) == S_OK && value == FALSE);
    CHECK(classify(L"R:\\WPSystem2", &value) == S_OK && value == TRUE);
    CHECK(classify(L"C:\\Music", &value) == S_OK && value == FALSE);
    CHECK(classify(L"R:\\", NULL) == E_POINTER);
    CHECK(RemoveDirectoryW(L"R:\\Music"));
    puts("PASS zero_removable");
    return 0;
}
