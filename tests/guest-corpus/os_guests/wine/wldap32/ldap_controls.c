// Offline Win64 LDAP controls. No network I/O, binds or server required.
#define SECURITY_WIN32
#undef _WIN32_WINNT
#include "check.h"
#include <winldap.h>

#define API(symbol, ordinal)                                               \
    __typeof__(&symbol) f_##symbol = (void *)GetProcAddress(mod, #symbol); \
    CHECK(f_##symbol && (void *)f_##symbol == (void *)GetProcAddress(mod, MAKEINTRESOURCEA(ordinal)))
#define ALIAS(symbol, ordinal)                                            \
    CHECK((void *)f_##symbol##A == (void *)GetProcAddress(mod, #symbol)); \
    CHECK((void *)f_##symbol##A == (void *)GetProcAddress(mod, MAKEINTRESOURCEA(ordinal)))
#define VALUE(bv, expected) \
    CHECK((bv).bv_len == sizeof(expected) - 1 && !memcmp((bv).bv_val, expected, sizeof(expected) - 1))

int main(void) {
    HMODULE mod = LoadLibraryW(L"wldap32.dll");
    CHECK(mod);
    API(ldap_initA, 144);
    API(ldap_unbind_s, 46);
    API(ber_bvfree, 54);
    API(ldap_control_freeA, 90);
    API(ldap_control_freeW, 91);
    API(ldap_memfreeA, 146);
    API(ldap_memfreeW, 147);
    API(ldap_create_page_controlA, 99);
    API(ldap_create_page_controlW, 100);
    API(ldap_create_sort_controlA, 102);
    API(ldap_create_sort_controlW, 103);
    API(ldap_encode_sort_controlA, 115);
    API(ldap_encode_sort_controlW, 116);
    API(ldap_parse_page_controlA, 172);
    API(ldap_parse_page_controlW, 173);
    API(ldap_parse_sort_controlA, 181);
    API(ldap_parse_sort_controlW, 182);
    API(ldap_create_vlv_controlW, 319);
    API(ldap_create_vlv_controlA, 320);
    API(ldap_parse_vlv_controlW, 321);
    API(ldap_parse_vlv_controlA, 322);
    ALIAS(ldap_create_page_control, 98);
    ALIAS(ldap_create_sort_control, 101);
    ALIAS(ldap_parse_page_control, 171);
    ALIAS(ldap_parse_sort_control, 180);

    LDAP *ld = f_ldap_initA(NULL, 0);
    CHECK(ld);
    BERVAL cookie = {3, "a\0\xff"}, *copy = NULL;
    BYTE buf[sizeof(cookie) + 2] = {0};
    memcpy(buf + 1, &cookie, sizeof(cookie));
    PLDAPControlA a[2] = {0};
    PLDAPControlW w[2] = {0};
    ULONG count = 0;
    CHECK(f_ldap_create_page_controlA(ld, 0x80000000u, NULL, 0, a) == LDAP_PARAM_ERROR && !a[0]);
    CHECK(!f_ldap_create_page_controlA(ld, 128, (void *)(buf + 1), 1, a));
    CHECK(a[0] && !strcmp(a[0]->ldctl_oid, LDAP_PAGED_RESULT_OID_STRING) && a[0]->ldctl_iscritical);
    VALUE(a[0]->ldctl_value, "\x30\x09\x02\x02\x00\x80\x04\x03"
                             "a\0\xff");
    CHECK(!f_ldap_parse_page_controlA(ld, a, &count, &copy) && count == 128 && copy);
    CHECK(!f_ldap_control_freeA(a[0]));
    VALUE(*copy, "a\0\xff");
    f_ber_bvfree(copy);
    CHECK(!f_ldap_create_page_controlW(ld, 0, NULL, 0, w) && w[0] && !w[0]->ldctl_iscritical);
    CHECK(!f_ldap_parse_page_controlW(ld, w, &count, &copy) && !count && copy && !copy->bv_len);
    f_ber_bvfree(copy);
    CHECK(!f_ldap_control_freeW(w[0]));

    LDAPSortKeyA keyA = {"cn", NULL, TRUE}, *keysA[] = {&keyA, NULL};
    LDAPSortKeyW keyW = {L"cn", NULL, TRUE}, *keysW[] = {&keyW, NULL};
    LDAPControlA inlineA = {0};
    LDAPControlW inlineW = {0};
    CHECK(!f_ldap_create_sort_controlA(ld, keysA, 1, a) && a[0]);
    CHECK(!f_ldap_create_sort_controlW(ld, keysW, 1, w) && w[0]);
    CHECK(!f_ldap_encode_sort_controlA(ld, keysA, &inlineA, 0));
    CHECK(!f_ldap_encode_sort_controlW(ld, keysW, &inlineW, 0));
    CHECK(!strcmp(a[0]->ldctl_oid, LDAP_SERVER_SORT_OID) && !wcscmp(w[0]->ldctl_oid, LDAP_SERVER_SORT_OID_W));
    VALUE(a[0]->ldctl_value, "\x30\x09\x30\x07\x04\x02"
                             "cn\x81\x01\xff");
    VALUE(w[0]->ldctl_value, "\x30\x09\x30\x07\x04\x02"
                             "cn\x81\x01\xff");
    VALUE(inlineW.ldctl_value, "\x30\x09\x30\x07\x04\x02"
                               "cn\x81\x01\xff");
    VALUE(inlineA.ldctl_value, "\x30\x09\x30\x07\x04\x02"
                               "cn\x81\x01\xff");
    CHECK(f_ldap_parse_sort_controlW(ld, w, &count, NULL) == LDAP_CONTROL_NOT_FOUND);
    CHECK(!f_ldap_control_freeA(a[0]) && !f_ldap_control_freeW(w[0]));
    f_ldap_memfreeA(inlineA.ldctl_oid);
    f_ldap_memfreeW(inlineW.ldctl_oid);
    f_ldap_memfreeA(inlineA.ldctl_value.bv_val);
    f_ldap_memfreeA(inlineW.ldctl_value.bv_val);
    LDAPControlA sort = {LDAP_SERVER_RESP_SORT_OID,
                         {9, "\x30\x07\x0a\x01\x10\x80\x02"
                             "sn"},
                         FALSE};
    char *attr = NULL;
    a[0] = &sort;
    CHECK(!f_ldap_parse_sort_controlA(ld, a, &count, &attr) && count == 16 && attr && !strcmp(attr, "sn"));
    f_ldap_memfreeA(attr);

    LDAPVLVInfo info = {LDAP_VLVINFO_VERSION, 1, 2, 3, 10, NULL, NULL, NULL};
    CHECK(!f_ldap_create_vlv_controlA(ld, &info, 1, a) && a[0] &&
          !strcmp(a[0]->ldctl_oid, LDAP_CONTROL_VLVREQUEST));
    CHECK(!f_ldap_control_freeA(a[0]));
    info.ldvlv_attrvalue = &cookie;
    CHECK(!f_ldap_create_vlv_controlW(ld, &info, 1, w) && w[0] &&
          !wcscmp(w[0]->ldctl_oid, LDAP_CONTROL_VLVREQUEST_W));
    VALUE(w[0]->ldctl_value, "\x30\x0b\x02\x01\x01\x02\x01\x02\x81\x03"
                             "a\0\xff");
    CHECK(!f_ldap_control_freeW(w[0]));
    LDAPControlW vlv = {LDAP_CONTROL_VLVRESPONSE_W,
                        {15, "\x30\x0d\x02\x01\x02\x02\x01\x04\x0a\x01\x3d\x04\x02\0\xff"},
                        FALSE};
    w[0] = &vlv;
    ULONG pos = 0;
    INT code = 0;
    CHECK(!f_ldap_parse_vlv_controlW(ld, w, &pos, &count, &copy, &code));
    CHECK(pos == 2 && count == 4 && code == 61 && copy);
    VALUE(*copy, "\0\xff");
    f_ber_bvfree(copy);
    LDAPControlA bad = {LDAP_CONTROL_VLVRESPONSE, {2, "\x30\x00"}, FALSE};
    a[0] = &bad;
    CHECK(f_ldap_parse_vlv_controlA(ld, a, &pos, &count, NULL, &code) == LDAP_DECODING_ERROR);
    CHECK(pos == 2 && count == 4 && code == 61);
    CHECK(!f_ldap_unbind_s(ld) && FreeLibrary(mod));
    puts("LDAP_CONTROLS_OK");
    puts("PASS ldap_controls");
    return 0;
}
