// Open the WinLDAP library twice, then drop the explicit LoadLibrary
// reference. Each startup must keep the image live until its own cleanup.
#define SECURITY_WIN32
#undef _WIN32_WINNT
#include "check.h"
#include <winldap.h>

_Static_assert(sizeof(LDAP_VERSION_INFO) == 12, "Win64 version structure");
_Static_assert(sizeof(HANDLE) == 8, "Win64 opaque instance");
#define BIND(symbol, ordinal)                                                  \
    __typeof__(&symbol) fn_##symbol = (void *)GetProcAddress(module, #symbol); \
    CHECK(fn_##symbol && (void *)fn_##symbol == (void *)GetProcAddress(module, MAKEINTRESOURCEA(ordinal)))

int main(void) {
    HMODULE module = LoadLibraryW(L"wldap32.dll");
    CHECK(module);
    BIND(ldap_startup, 201);
    BIND(ldap_cleanup, 202);
    LDAP_VERSION_INFO info = {sizeof(info), LAPI_MAJOR_VER1 + 1, LAPI_MINOR_VER1};
    HANDLE first = NULL, second = NULL;
    CHECK(fn_ldap_startup(&info, &first) == LDAP_OPERATIONS_ERROR && first == NULL);
    info.lv_major = LAPI_MAJOR_VER1;
    BYTE storage[28];
    memset(storage, 0xcc, sizeof(storage));
    memcpy(storage + 1, &info, sizeof(info));
    CHECK(fn_ldap_startup((PLDAP_VERSION_INFO)(storage + 1), (HANDLE *)(storage + 15)) == LDAP_SUCCESS);
    memcpy(&first, storage + 15, sizeof(first));
    CHECK(first != NULL && storage[14] == 0xcc && storage[23] == 0xcc);
    CHECK(fn_ldap_startup(&info, &second) == LDAP_SUCCESS && second != NULL && second != first);
    CHECK(fn_ldap_cleanup((HANDLE)((uintptr_t)first ^ ((uintptr_t)1 << 40))) == LDAP_PARAM_ERROR);
    CHECK(FreeLibrary(module));
    CHECK(GetModuleHandleW(L"wldap32.dll") == module);
    CHECK(fn_ldap_cleanup(first) == LDAP_SUCCESS);
    CHECK(GetModuleHandleW(L"wldap32.dll") == module);
    CHECK(fn_ldap_cleanup(first) == LDAP_PARAM_ERROR);
    CHECK(fn_ldap_cleanup(second) == LDAP_SUCCESS);
    puts("ldap_startup ok");
    puts("PASS ldap_startup");
    return 0;
}
