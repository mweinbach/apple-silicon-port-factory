// Local Win64 ABI exercise. Only initialization, options, error text and cleanup.
#define SECURITY_WIN32
#undef _WIN32_WINNT
#include "check.h"
#include <winldap.h>
#include <stddef.h>

_Static_assert(sizeof(LDAP) == 184, "LDAP Win64 size");
_Static_assert(offsetof(LDAP, ld_host) == 88, "host offset");
_Static_assert(offsetof(LDAP, ld_version) == 96, "version offset");
_Static_assert(offsetof(LDAP, ld_deref) == 104, "deref offset");
_Static_assert(offsetof(LDAP, ld_timelimit) == 108, "time limit offset");
_Static_assert(offsetof(LDAP, ld_sizelimit) == 112, "size limit offset");
_Static_assert(offsetof(LDAP, ld_errno) == 116, "errno offset");
_Static_assert(sizeof(LDAPAPIInfoW) == 40, "API info Win64 size");
_Static_assert(offsetof(LDAPAPIInfoW, ldapai_extensions) == 16, "extensions offset");
_Static_assert(offsetof(LDAPAPIInfoA, ldapai_vendor_name) == 24, "vendor offset");
_Static_assert(offsetof(LDAPAPIInfoW, ldapai_vendor_version) == 32, "vendor version offset");

#define BIND(symbol, ord, type, ...)                                              \
    type(LDAPAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol && (void *)symbol == (void *)GetProcAddress(module, MAKEINTRESOURCEA(ord)))

int main(void) {
    HMODULE module = LoadLibraryW(L"wldap32.dll");
    CHECK(module);
    BIND(ldap_initA, 144, LDAP *, PCHAR, ULONG);
    BIND(ldap_get_optionW, 12, ULONG, LDAP *, int, void *);
    BIND(ldap_set_optionW, 14, ULONG, LDAP *, int, const void *);
    BIND(ldap_perror, 82, void, LDAP *, PCHAR);
    BIND(ldap_get_option, 136, ULONG, LDAP *, int, void *);
    BIND(ldap_get_optionA, 137, ULONG, LDAP *, int, void *);
    BIND(ldap_set_option, 211, ULONG, LDAP *, int, const void *);
    BIND(ldap_set_optionA, 212, ULONG, LDAP *, int, const void *);
    BIND(ldap_memfreeA, 146, void, PCHAR);
    BIND(ldap_memfreeW, 147, void, PWCHAR);
    BIND(ldap_unbind_s, 46, ULONG, LDAP *);
    CHECK(ldap_get_option == ldap_get_optionA && ldap_set_option == ldap_set_optionA);
    LDAP *ld = ldap_initA(NULL, LDAP_PORT);
    CHECK(ld);
    ULONG number = 0;
    BYTE slot[16];
    memset(slot, 0xee, sizeof(slot));
    CHECK(ldap_get_optionW(ld, LDAP_OPT_PROTOCOL_VERSION, slot + 1) == LDAP_SUCCESS);
    memcpy(&number, slot + 1, sizeof(number));
    CHECK(number == LDAP_VERSION3 && slot[0] == 0xee && slot[5] == 0xee);
    number = LDAP_VERSION2;
    memcpy(slot + 1, &number, sizeof(number));
    CHECK(ldap_set_option(ld, LDAP_OPT_PROTOCOL_VERSION, slot + 1) == LDAP_SUCCESS);
    CHECK(ld->ld_version == LDAP_VERSION2);
    number = 5;
    CHECK(ldap_set_optionW(ld, LDAP_OPT_PROTOCOL_VERSION, &number) == LDAP_PARAM_ERROR);
    CHECK(ldap_get_optionA(ld, LDAP_OPT_PROTOCOL_VERSION, &number) == LDAP_SUCCESS);
    CHECK(number == LDAP_VERSION2);
    PWCHAR name = L"server.invalid:1389";
    memcpy(slot + 1, &name, sizeof(name));
    CHECK(ldap_set_optionW(ld, LDAP_OPT_HOST_NAME, slot + 1) == LDAP_SUCCESS);
    CHECK(ldap_get_option(ld, LDAP_OPT_HOST_NAME, slot + 1) == LDAP_SUCCESS);
    PCHAR copied = NULL;
    memcpy(&copied, slot + 1, sizeof(copied));
    CHECK(copied && !strcmp(copied, "server.invalid:1389") && slot[9] == 0xee);
    LDAPAPIInfoW info = {0};
    info.ldapai_info_version = LDAP_API_INFO_VERSION;
    CHECK(ldap_get_optionW(ld, LDAP_OPT_API_INFO, &info) == LDAP_SUCCESS);
    CHECK(info.ldapai_api_version == LDAP_API_VERSION && info.ldapai_protocol_version == LDAP_VERSION_MAX);
    CHECK(info.ldapai_vendor_name && !wcscmp(info.ldapai_vendor_name, LDAP_VENDOR_NAME_W));
    ldap_memfreeW(info.ldapai_vendor_name);
    CHECK(ldap_set_optionA(ld, LDAP_OPT_REFERRALS, LDAP_OPT_OFF) == LDAP_SUCCESS);
    CHECK(ldap_set_optionA(ld, LDAP_OPT_SSL, LDAP_OPT_ON) == LDAP_NOT_SUPPORTED);
    CHECK(ldap_get_optionW(ld, LDAP_OPT_DEREF, NULL) == LDAP_PARAM_ERROR);
    number = LDAP_TIMELIMIT_EXCEEDED;
    CHECK(ldap_set_optionA(ld, LDAP_OPT_ERROR_NUMBER, &number) == LDAP_SUCCESS);
    CHECK(ld->ld_errno == LDAP_TIMELIMIT_EXCEEDED);
    ldap_perror(ld, "WinLDAP offline diagnostic");
    // The Windows host option remains borrowed until replacement or unbind.
    CHECK(!strcmp(copied, "server.invalid:1389"));
    CHECK(ld->ld_host == copied);
    CHECK(ldap_unbind_s(ld) == LDAP_SUCCESS);
    CHECK(ldap_get_optionW(ld, LDAP_OPT_DEREF, &number) == LDAP_PARAM_ERROR);
    CHECK(FreeLibrary(module));
    puts("wldap_options ok");
    puts("PASS wldap_options");
    return 0;
}
