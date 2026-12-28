// Offline Win64 ABI and ownership exercise. All LDAP request validation
// precedes transport dispatch. No endpoint, credentials or socket required.
#define SECURITY_WIN32
#undef _WIN32_WINNT
#include "check.h"
#include <winldap.h>
#include <winber.h>

#define BIND(symbol, number)                                                \
    __typeof__(&symbol) fn_##symbol = (void *)GetProcAddress(dll, #symbol); \
    CHECK(fn_##symbol && (void *)fn_##symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(number)))
#define ALIAS(symbol, number, target)                                   \
    CHECK((void *)fn_##target == (void *)GetProcAddress(dll, #symbol)); \
    CHECK((void *)fn_##target == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(number)))

int main(void) {
    HMODULE dll = LoadLibraryW(L"wldap32.dll");
    CHECK(dll);
    BIND(ldap_openA, 169);
    BIND(ldap_sslinitA, 218);
    BIND(ldap_sslinitW, 219);
    BIND(cldap_openA, 55);
    BIND(ldap_get_optionW, 12);
    BIND(ldap_unbind, 13);
    BIND(ldap_memfreeA, 146);
    BIND(ldap_memfreeW, 147);
    BIND(ldap_ufn2dnA, 221);
    BIND(ldap_dn2ufnW, 114);
    BIND(ldap_compare_sW, 87);
    BIND(ldap_compare_extA, 80);
    BIND(ldap_compare_ext_sA, 84);
    BIND(ldap_get_dnW, 133);
    BIND(ldap_parse_resultA, 178);
    BIND(ldap_conn_from_msg, 312);
    BIND(ldap_result2error, 21);
    BIND(LdapGetLastError, 16);
    BIND(ber_alloc_t, 304);
    BIND(ber_printf, 310);
    BIND(ber_flatten, 309);
    BIND(ber_init, 300);
    BIND(ber_scanf, 311);
    BIND(ber_peek_tag, 306);
    BIND(ber_free, 301);
    BIND(ber_bvfree, 54);
    ALIAS(ldap_open, 25, ldap_openA);
    ALIAS(cldap_open, 17, cldap_openA);
    ALIAS(ldap_sslinit, 217, ldap_sslinitA);
    ALIAS(ldap_compare_ext, 78, ldap_compare_extA);
    ALIAS(ldap_compare_ext_s, 83, ldap_compare_ext_sA);
    ALIAS(ldap_parse_result, 177, ldap_parse_resultA);

    LDAP *ld = fn_ldap_openA(NULL, 0);
    LDAP *secure = fn_ldap_sslinitW(NULL, 0, 1);
    LDAP *datagram = fn_cldap_openA(NULL, 0);
    CHECK(ld && secure && datagram);
    ULONG option = 99;
    CHECK(fn_ldap_get_optionW(secure, LDAP_OPT_SSL, &option) == LDAP_SUCCESS && option == 1);
    CHECK(fn_ldap_get_optionW(ld, LDAP_OPT_SSL, &option) == LDAP_SUCCESS && option == 0);
    CHECK(datagram->ld_host && !strcmp(datagram->ld_host, "localhost"));
    CHECK(fn_ldap_unbind(datagram) == LDAP_SUCCESS);
    CHECK(fn_ldap_unbind(secure) == LDAP_SUCCESS);
    CHECK(fn_ldap_unbind(secure) == LDAP_PARAM_ERROR);

    ULONG id = 0x12121212;
    BERVAL invalid = {1, NULL};
    CHECK(fn_ldap_compare_ext_sA(ld, NULL, "cn", NULL, &invalid, NULL, NULL) == LDAP_PARAM_ERROR);
    CHECK(fn_ldap_compare_sW(ld, NULL, NULL, NULL) == LDAP_UNDEFINED_TYPE);
    CHECK(fn_ldap_compare_extA(ld, NULL, NULL, NULL, NULL, NULL, NULL, &id) == LDAP_NO_MEMORY);
    CHECK(ld->ld_errno == LDAP_NO_MEMORY && id == 0x12121212);
    CHECK(!fn_ldap_get_dnW(ld, (LDAPMessage *)ld));
    CHECK(!fn_ldap_conn_from_msg(ld, (LDAPMessage *)ld));
    CHECK(fn_ldap_parse_resultA(ld, NULL, &id, NULL, NULL, NULL, NULL, 0) == LDAP_NO_RESULTS_RETURNED);
    CHECK(fn_ldap_result2error(ld, NULL, FALSE) == 0xffffffffu);
    CHECK(fn_LdapGetLastError() == LDAP_NO_RESULTS_RETURNED);
    CHECK(id == 0x12121212);
    CHECK(fn_ldap_unbind(ld) == LDAP_SUCCESS);

    PCHAR dn = NULL;
    CHECK(fn_ldap_ufn2dnA("cn;lang-en=Lee,o=Org,C=US", &dn) == LDAP_SUCCESS);
    CHECK(dn && !strcmp(dn, "cn;lang-en=Lee,o=Org,C=US"));
    fn_ldap_memfreeA(dn);
    PWCHAR display = fn_ldap_dn2ufnW(L"cn=Lee,dc=example,dc=invalid");
    CHECK(display && !wcscmp(display, L"Lee, example.invalid"));
    fn_ldap_memfreeW(display);

    // More than sixteen Win64 slots exercise the actual guest stack window.
    BerElement *writer = fn_ber_alloc_t(1);
    CHECK(writer);
    char format[] = "{iiiiiiiiiiiiiiiiss}";
    CHECK(fn_ber_printf(writer, format, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, "ab", "cd") ==
          0);
    BERVAL *bytes = NULL;
    CHECK(fn_ber_flatten(writer, &bytes) == 0 && bytes && bytes->bv_len == 62);
    fn_ber_free(writer, 1);
    BerElement *reader = fn_ber_init(bytes);
    fn_ber_bvfree(bytes);
    CHECK(reader);
    int out[16] = {0};
    CHECK(fn_ber_scanf(reader, "{iiiiiiiiiiiiiiii", &out[0], &out[1], &out[2], &out[3], &out[4], &out[5],
                       &out[6], &out[7], &out[8], &out[9], &out[10], &out[11], &out[12], &out[13], &out[14],
                       &out[15]) == 0);
    for (int i = 0; i < 16; ++i)
        CHECK(out[i] == i);
    PCHAR a = NULL, b = NULL;
    CHECK(fn_ber_scanf(reader, "aa}", &a, &a) == 0xffffffffu && !a);
    CHECK(fn_ber_scanf(reader, "aa}", &a, &b) == 0);
    fn_ber_free(reader, 1);
    CHECK(fn_ber_peek_tag(reader, &option) == 0xffffffffu);
    CHECK(a && b && !strcmp(a, "ab") && !strcmp(b, "cd"));
    fn_ldap_memfreeA(a);
    fn_ldap_memfreeA(b);
    CHECK(FreeLibrary(dll));
    puts("wldap_local ok");
    puts("PASS wldap_local");
    return 0;
}
