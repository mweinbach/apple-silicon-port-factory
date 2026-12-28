// Exercise mpr.dll offline with typed exports only. No real drive mapping.
#undef _WIN32_WINNT
#include "check.h"
#include <winnetwk.h>

#define BIND(symbol, ...)                                                          \
    DWORD(WINAPI *p_##symbol)(__VA_ARGS__) = (void *)GetProcAddress(mpr, #symbol); \
    CHECK(p_##symbol != NULL)

int main(void) {
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(mpr);
    BIND(NPSGetProviderHandleA, HANDLE *);
    BIND(NPSGetProviderNameA, HANDLE, LPCSTR *);
    BIND(NPSGetSectionNameA, HANDLE, LPCSTR *);
    BIND(NPSCopyStringA, LPCSTR, LPVOID, LPDWORD);
    BIND(NPSSetExtendedErrorA, DWORD, LPSTR);
    BIND(NPSDeviceGetNumberA, LPSTR, LPDWORD, LPDWORD);
    BIND(NPSDeviceGetStringA, DWORD, DWORD, LPSTR, LPDWORD);
    BIND(WNetGetDirectoryTypeA, LPSTR, LPDWORD, BOOL);
    BIND(WNetGetLastErrorW, LPDWORD, LPWSTR, DWORD, LPWSTR, DWORD);
    BIND(WNetUseConnectionA, HWND, LPNETRESOURCEA, LPCSTR, LPCSTR, DWORD, LPSTR, LPDWORD, LPDWORD);

    HANDLE provider = NULL;
    LPCSTR name = NULL, section = NULL;
    CHECK(p_NPSGetProviderHandleA(&provider) == NO_ERROR && provider);
    CHECK(p_NPSGetProviderNameA(provider, &name) == NO_ERROR);
    CHECK(p_NPSGetSectionNameA(provider, &section) == NO_ERROR);
    CHECK(name && !strcmp(name, "Microsoft Windows Network"));
    CHECK(section && !strcmp(section, "LanmanWorkstation"));
    CHECK(p_NPSGetSectionNameA(NULL, &section) == ERROR_INVALID_HANDLE);
    CHECK(!strcmp(section, "LanmanWorkstation"));

    BYTE bytes[6] = {1, 2, 3, 4, 5, 6};
    DWORD size = 3;
    CHECK(p_NPSCopyStringA("\x80\xffZ", bytes + 1, &size) == ERROR_MORE_DATA);
    CHECK(GetLastError() == ERROR_MORE_DATA && size == 4 && bytes[1] == 2);
    CHECK(p_NPSCopyStringA("\x80\xffZ", bytes + 1, &size) == NO_ERROR);
    CHECK(bytes[0] == 1 && bytes[5] == 6 && !memcmp(bytes + 1, "\x80\xffZ", 4));

    DWORD number = 0, kind = 0;
    char device[] = "z:";
    CHECK(p_NPSDeviceGetNumberA(device, &number, &kind) == NO_ERROR);
    CHECK(number == 26 && kind == RESOURCETYPE_DISK);
    size = sizeof(device);
    CHECK(p_NPSDeviceGetStringA(number, kind, device, &size) == NO_ERROR);
    CHECK(!strcmp(device, "Z:"));
    CHECK(p_NPSDeviceGetStringA(0, kind, device, &size) == ERROR_BAD_DEVICE);

    char local[] = "C:\\folder", unc[] = "\\\\files\\volume\\folder";
    CHECK(p_WNetGetDirectoryTypeA(local, &kind, TRUE) == NO_ERROR && kind == 0);
    CHECK(p_WNetGetDirectoryTypeA(unc, &kind, FALSE) == NO_ERROR && kind == 1);
    char problem[] = "local test";
    DWORD code = 0;
    WCHAR description[32], network[32];
    CHECK(p_NPSSetExtendedErrorA(533, problem) == NO_ERROR);
    problem[0] = 'X';
    CHECK(p_WNetGetLastErrorW(&code, description, 32, network, 32) == NO_ERROR);
    CHECK(code == 533 && !wcscmp(description, L"local test"));
    CHECK(!wcscmp(network, L"Microsoft Windows Network"));

    NETRESOURCEA resource = {0};
    resource.dwType = RESOURCETYPE_DISK;
    resource.lpLocalName = device;
    resource.lpRemoteName = NULL;
    size = 0;
    DWORD result = 0x12345678;
    CHECK(p_WNetUseConnectionA(NULL, &resource, NULL, NULL, 0, (LPSTR)bytes, &size, &result) ==
          ERROR_INVALID_PARAMETER);
    CHECK(!size && result == 0x12345678 && bytes[0] == 1);
    CHECK(FreeLibrary(mpr));
    puts("PASS mpr");
    return 0;
}
