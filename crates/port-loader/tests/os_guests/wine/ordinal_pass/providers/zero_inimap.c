#include "check.h"

typedef BOOL (WINAPI *Query)(DWORD, WCHAR *, DWORD, DWORD *);

int main(void) {
    Query query = (Query)(void *)GetProcAddress(GetModuleHandleW(L"kernel32.dll"),
                                               "QueryWin31IniFilesMappedToRegistry");
    CHECK(query);
    WCHAR path[] = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\IniFileMapping\\Mapping.ini";
    HKEY file, section;
    CHECK(!RegCreateKeyExW(HKEY_LOCAL_MACHINE, path, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &file, NULL));
    CHECK(!RegCreateKeyExW(file, L"Display", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &section, NULL));
    WCHAR target[] = L"@#SYS:App\\Options";
    CHECK(!RegSetValueExW(section, L"Scale", 0, REG_SZ, (BYTE *)target, sizeof(target)));
    WCHAR expected[] = L"Mapping.ini\0Display\0Scale\0";
    BYTE data[128], count[6];
    memset(data, 0x55, sizeof(data));
    memset(count, 0xaa, sizeof(count));
    DWORD used;
    CHECK(query(2, (WCHAR *)(data + 1), 60, &used) && used == 1 && data[1] == 0x55);
    CHECK(query(1, (WCHAR *)(data + 1), 60, (DWORD *)(count + 1)));
    memcpy(&used, count + 1, 4);
    CHECK(count[0] == 0xaa && count[5] == 0xaa && used == sizeof(expected) / 2);
    CHECK(data[0] == 0x55 && !memcmp(data + 1, expected, sizeof(expected)));
    CHECK(data[sizeof(expected) + 1] == 0x55);
    CHECK(!query(1, NULL, 60, &used) && GetLastError() == ERROR_NOACCESS);
    CHECK(!RegCloseKey(section) && !RegCloseKey(file));
    CHECK(!RegDeleteTreeW(HKEY_LOCAL_MACHINE, path));
    CHECK(query(3, NULL, 0, &used) && used == 1);
    puts("PASS zero_inimap");
    return 0;
}
