// Standalone Win64 test. Only local cursor operations and rejected page
// requests are exercised. No LDAP connection or credentials are needed.
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <winldap.h>

#define BIND(name, ord)                                                 \
    __typeof__(&name) call_##name = (void *)GetProcAddress(lib, #name); \
    CHECK(call_##name != NULL);                                         \
    CHECK((void *)call_##name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))

int main(void) {
    HMODULE lib = LoadLibraryW(L"wldap32.dll");
    CHECK(lib != NULL);
    BIND(ldap_initA, 144);
    BIND(ldap_unbind_s, 46);
    BIND(LdapGetLastError, 16);
    BIND(ldap_get_next_page, 134);
    BIND(ldap_get_next_page_s, 135);
    BIND(ldap_get_paged_count, 138);
    BIND(ldap_search_abandon_page, 191);
    BIND(ldap_search_init_pageA, 205);
    BIND(ldap_search_init_pageW, 206);
    CHECK((void *)call_ldap_search_init_pageA == (void *)GetProcAddress(lib, "ldap_search_init_page"));
    CHECK((void *)call_ldap_search_init_pageA == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(204)));

    PLDAP ld = call_ldap_initA(NULL, 0);
    PLDAP second = call_ldap_initA(NULL, 0);
    CHECK(ld && second && ld != second);
    LDAPSortKeyA key = {"cn", NULL, TRUE};
    PLDAPSortKeyA keys[] = {&key, NULL};
    PCHAR attrs[] = {"cn", NULL};
    PLDAPSearch a = call_ldap_search_init_pageA(ld, "dc=test", LDAP_SCOPE_SUBTREE, "(cn=*)", attrs, FALSE,
                                                NULL, NULL, 7, 41, keys);
    CHECK(a != NULL);
    PLDAPSearch w = call_ldap_search_init_pageW(ld, L"", LDAP_SCOPE_BASE, L"(objectClass=*)", NULL, FALSE,
                                                NULL, NULL, 0, 0, NULL);
    CHECK(w && w != a);
    // The ninth and tenth arguments must occupy independent Win64 slots.
    CHECK(call_ldap_search_init_pageA(ld, NULL, 0, NULL, NULL, 0, NULL, NULL, 1, 0xffffffffU, NULL) == NULL);
    CHECK(call_LdapGetLastError() == LDAP_PARAM_ERROR);
    CHECK(call_ldap_search_init_pageW(ld, NULL, 0, NULL, NULL, 0, NULL, NULL, 0xffffffffU, 1, NULL) == NULL);
    CHECK(call_LdapGetLastError() == LDAP_PARAM_ERROR);

    BYTE raw[24];
    memset(raw, 0x5a, sizeof(raw));
    ULONG *count = (ULONG *)(raw + 1);
    PLDAPMessage *result = (PLDAPMessage *)(raw + 9);
    CHECK(call_ldap_get_next_page_s(ld, w, NULL, 0xffffffffU, count, result) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_get_next_page(ld, a, 0xffffffffU, count) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_get_paged_count(ld, w, count, NULL) == LDAP_PARAM_ERROR);
    for (size_t i = 0; i < sizeof(raw); ++i)
        CHECK(raw[i] == 0x5a);
    CHECK(call_ldap_get_paged_count(ld, w, count, (PLDAPMessage)a) == LDAP_PARAM_ERROR);
    CHECK(!memcmp(raw + 1, "\0\0\0\0", 4));
    CHECK(raw[0] == 0x5a && raw[5] == 0x5a);
    CHECK(call_ldap_search_abandon_page(second, a) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_search_abandon_page(ld, a) == LDAP_SUCCESS);
    CHECK(call_ldap_search_abandon_page(ld, a) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_unbind_s(ld) == LDAP_SUCCESS);
    CHECK(call_ldap_search_abandon_page(ld, w) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_unbind_s(second) == LDAP_SUCCESS);
    CHECK(FreeLibrary(lib));
    puts("wldap32 paging ABI ok");
    puts("PASS ldap_pages");
    return 0;
}
