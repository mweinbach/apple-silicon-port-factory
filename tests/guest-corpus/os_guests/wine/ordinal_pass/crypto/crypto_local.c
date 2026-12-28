// No virtual TPM or implicit trust. Process-local memory round trip.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *file_fn)(LPCSTR);
typedef BOOL (WINAPI *memory_fn)(void *, DWORD, DWORD);
typedef HRESULT (WINAPI *device_fn)(WCHAR *, UINT32, UINT32 *, BOOL *);
typedef UINT32 (WINAPI *log_fn)(UINT32, BYTE *, UINT32 *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE crypt = LoadLibraryW(L"crypt32.dll");
    HMODULE tbs = LoadLibraryW(L"tbs.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    HMODULE csp = LoadLibraryW(L"cryptsp.dll");
    CHECK(crypt && tbs && advapi && csp);
    memory_fn protect = (memory_fn)(void *)GetProcAddress(crypt, "CryptProtectMemory");
    memory_fn unprotect = (memory_fn)(void *)GetProcAddress(crypt, "CryptUnprotectMemory");
    device_fn device = (device_fn)(void *)GetProcAddress(tbs, "GetDeviceIDString");
    log_fn log_query = (log_fn)(void *)GetProcAddress(tbs, "Tbsi_Get_TCG_Log_Ex");
    file_fn verify = (file_fn)(void *)GetProcAddress(advapi, "SystemFunction035");
    file_fn signature = (file_fn)(void *)GetProcAddress(csp, "CheckSignatureInFile");
    CHECK(protect && unprotect && device && log_query && verify && signature);
    CHECK(!verify(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!verify("unverified.dll") && GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);
    CHECK(!signature("unverified.dll") && GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    unsigned char data[18], copy[18];
    memset(data, 0xA9, sizeof(data));
    memcpy(copy, data, sizeof(data));
    CHECK(!protect(data + 1, 15, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!unprotect(data + 1, 16, 3) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!memcmp(copy, data, sizeof(data)));
    CHECK(protect(data + 1, 16, 0));
    CHECK(data[0] == 0xA9 && data[17] == 0xA9 && memcmp(copy, data, sizeof(data)));
    CHECK(unprotect(data + 1, 16, 0));
    CHECK(!memcmp(copy, data, sizeof(data)));

    UINT32 used = 16;
    BOOL backed = 42;
    CHECK(device((WCHAR *)(data + 1), 8, &used, &backed) == E_NOTIMPL);
    CHECK(!used && !backed && data[0] == 0xa9 && !data[1] && !data[2]);
    CHECK(!memcmp(copy + 3, data + 3, sizeof(data) - 3));
    memcpy(data, copy, sizeof(data));
    used = 16;
    CHECK(log_query(0, data + 1, &used) == 0x8028400F);
    CHECK(used == 16 && !memcmp(copy, data, sizeof(data)));
    puts("PASS crypto_local");
    return 0;
}
