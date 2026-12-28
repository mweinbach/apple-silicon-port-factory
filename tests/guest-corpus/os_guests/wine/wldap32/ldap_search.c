// Offline Win64 WinLDAP request validation. Every search fails before network
// dispatch. Use PORT_OFFLINE=1 as a second guard when running this test.
#undef _WIN32_WINNT
#include "check.h"
#include <winldap.h>

#define BIND(symbol, number)                                                  \
    __typeof__(&symbol) call_##symbol = (void *)GetProcAddress(dll, #symbol); \
    CHECK(call_##symbol);                                                     \
    CHECK((void *)call_##symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(number)))

#define ALIAS(name, number, target)                                    \
    CHECK((void *)call_##target == (void *)GetProcAddress(dll, name)); \
    CHECK((void *)call_##target == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(number)))

// The Win64 ULONG in argument 9 occupies the low half of its 8-byte stack
// slot. Write a value into the undefined high half that would fail the size
// limit check if Darwin packed arguments 9 and 10 together.
__attribute__((naked)) static ULONG dirty_limit(LDAP *ld, PCHAR base, ULONG scope, PCHAR filter, PCHAR *attrs,
                                                ULONG only, PLDAPControlA *server, PLDAPControlA *client,
                                                ULONG seconds, ULONG size, ULONG *id, void *entry) {
    __asm__("movl $-1, 76(%rsp)\n\t"
            "jmp *96(%rsp)");
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"wldap32.dll");
    CHECK(dll);
    BIND(ldap_initA, 144);
    BIND(ldap_unbind_s, 46);
    BIND(LdapGetLastError, 16);
    BIND(ldap_check_filterW, 231);
    BIND(ldap_searchA, 189);
    BIND(ldap_searchW, 190);
    BIND(ldap_search_extA, 193);
    BIND(ldap_search_extW, 194);
    BIND(ldap_search_ext_sA, 196);
    BIND(ldap_search_ext_sW, 203);
    BIND(ldap_search_sA, 207);
    BIND(ldap_search_sW, 208);
    BIND(ldap_search_stA, 209);
    BIND(ldap_search_stW, 210);
    ALIAS("ldap_search", 43, ldap_searchA);
    ALIAS("ldap_search_s", 50, ldap_search_sA);
    ALIAS("ldap_search_st", 51, ldap_search_stA);
    ALIAS("ldap_search_ext", 192, ldap_search_extA);
    ALIAS("ldap_search_ext_s", 195, ldap_search_ext_sA);

    LDAP *ld = call_ldap_initA(NULL, 0);
    CHECK(ld);
    CHECK(call_ldap_check_filterW(ld, L"(&(cn:dn:1.2.3:=\\00A)(sn=x*\\2A))") == LDAP_SUCCESS);
    CHECK(call_ldap_check_filterW(ld, L"(:dn:=A)") == LDAP_FILTER_ERROR);
    char bad[] = "(cn=\\zz)";
    WCHAR bad_w[] = L"(cn=\\zz)";
    CHECK(call_ldap_searchA(ld, NULL, 2, bad, NULL, 0) == 0xffffffffu);
    CHECK(call_LdapGetLastError() == LDAP_FILTER_ERROR);
    CHECK(call_ldap_searchW(ld, NULL, 2, bad_w, NULL, 0) == 0xffffffffu);
    CHECK(call_LdapGetLastError() == LDAP_FILTER_ERROR);

    ULONG id = 0x12345678;
    CHECK(dirty_limit(ld, NULL, 2, bad, NULL, 0, NULL, NULL, 3, 5, &id, (void *)call_ldap_search_extA) ==
          LDAP_FILTER_ERROR);
    CHECK(call_ldap_search_extW(ld, NULL, 2, bad_w, NULL, 0, NULL, NULL, 3, 0xffffffffu, &id) ==
          LDAP_PARAM_ERROR);
    CHECK(id == 0x12345678);

    BYTE bytes[10];
    memset(bytes, 0xcc, sizeof(bytes));
    LDAPMessage **out = (LDAPMessage **)(void *)(bytes + 1);
    CHECK(call_ldap_search_ext_sA(ld, NULL, 2, bad, NULL, 0, NULL, NULL, NULL, 2, out) == LDAP_FILTER_ERROR);
    CHECK(!memcmp(bytes, "\xcc\0\0\0\0\0\0\0\0\xcc", sizeof(bytes)));
    CHECK(call_ldap_search_ext_sW(ld, NULL, 2, bad_w, NULL, 0, NULL, NULL, NULL, 2, out) ==
          LDAP_FILTER_ERROR);
    CHECK(call_ldap_search_sA(ld, NULL, 2, bad, NULL, 0, out) == LDAP_FILTER_ERROR);
    CHECK(call_ldap_search_sW(ld, NULL, 2, bad_w, NULL, 0, out) == LDAP_FILTER_ERROR);
    CHECK(call_ldap_search_stA(ld, NULL, 2, bad, NULL, 0, NULL, out) == LDAP_FILTER_ERROR);
    CHECK(call_ldap_search_stW(ld, NULL, 2, bad_w, NULL, 0, NULL, out) == LDAP_FILTER_ERROR);
    CHECK(!memcmp(bytes, "\xcc\0\0\0\0\0\0\0\0\xcc", sizeof(bytes)));
    CHECK(call_ldap_unbind_s(ld) == LDAP_SUCCESS);
    CHECK(FreeLibrary(dll));
    puts("wldap32 search checks passed");
    puts("PASS ldap_search");
    return 0;
}
