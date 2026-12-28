#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *get_object_fn)(HANDLE, DWORD, void *, DWORD, DWORD *);
typedef BOOL (WINAPI *set_object_fn)(HANDLE, DWORD, const void *);
typedef LONG (WINAPI *key_read_fn)(HKEY, DWORD, void *, DWORD *);
typedef LONG (WINAPI *key_write_fn)(HKEY, DWORD, const void *);
typedef DWORD (WINAPI *named_fn)(LPCSTR, DWORD, DWORD, PSID *, PSID *, PACL *, PACL *, void **);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE a = LoadLibraryA("advapi32.dll");
    CHECK(a);
    get_object_fn query = (void *)GetProcAddress(a, "GetKernelObjectSecurity");
    set_object_fn update = (void *)GetProcAddress(a, "SetKernelObjectSecurity");
    key_read_fn read_key = (void *)GetProcAddress(a, "RegGetKeySecurity");
    key_write_fn write_key = (void *)GetProcAddress(a, "RegSetKeySecurity");
    named_fn named = (void *)GetProcAddress(a, "GetNamedSecurityInfoA");
    CHECK(query && update && read_key && write_key && named);
    HANDLE e = CreateEventA(NULL, TRUE, FALSE, NULL);
    CHECK(e);
    DWORD need = 0;
    CHECK(!query(e, 7, NULL, 0, &need) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    BYTE buf[258];
    memset(buf, 0x5a, sizeof(buf));
    CHECK(need > 20 && need < sizeof(buf) - 1);
    CHECK(!query(e, 7, buf + 1, need - 1, &need) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    for (size_t i = 0; i < sizeof(buf); i++) CHECK(buf[i] == 0x5a);
    CHECK(query(e, 7, buf + 1, need, &need));
    CHECK(buf[1] == 1 && buf[0] == 0x5a && buf[need + 1] == 0x5a);
    const BYTE sd[32] = {1,0,4,128, 0,0,0,0, 0,0,0,0, 0,0,0,0, 20,0,0,0,
                         2,0,12,0,0,0,0,0, 1,2,3,4};
    CHECK(update(e, DACL_SECURITY_INFORMATION, sd));
    CHECK(query(e, 4, buf + 1, 256, &need) && need == sizeof(sd));
    CHECK(!memcmp(buf + 1, sd, sizeof(sd)));
    CHECK(!update(e, SACL_SECURITY_INFORMATION, sd) && GetLastError() == ERROR_PRIVILEGE_NOT_HELD);
    CHECK(CloseHandle(e));
    CHECK(!query(e, 4, buf + 1, 256, &need) && GetLastError() == ERROR_INVALID_HANDLE);
    __typeof__(&RegCreateKeyExA) create = (void *)GetProcAddress(a, "RegCreateKeyExA");
    __typeof__(&RegDeleteKeyA) erase = (void *)GetProcAddress(a, "RegDeleteKeyA");
    __typeof__(&RegCloseKey) close_key = (void *)GetProcAddress(a, "RegCloseKey");
    CHECK(create && erase && close_key);
    DWORD disposition = 0;
    HKEY key = NULL;
    CHECK(!create(HKEY_CURRENT_USER, "ServicesSecurityGuest", 0, NULL,
                           REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &key, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY && !write_key(key, 4, sd));
    need = 0;
    CHECK(read_key(key, 4, NULL, &need) == ERROR_INSUFFICIENT_BUFFER && need == sizeof(sd));
    CHECK(read_key(key, 4, buf + 1, &need) == 0 && !memcmp(buf + 1, sd, sizeof(sd)));
    void *base = NULL;
    PACL acl = NULL;
    CHECK(!named("CURRENT_USER\\ServicesSecurityGuest", 4, 4, NULL, NULL, &acl, NULL, &base));
    CHECK(base && (BYTE *)acl == (BYTE *)base + 20 && !memcmp(base, sd, sizeof(sd)));
    CHECK(!LocalFree(base));
    CHECK(!close_key(key) && !erase(HKEY_CURRENT_USER, "ServicesSecurityGuest"));
    puts("PASS services_security");
    return 0;
}
