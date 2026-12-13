// Win64 WinLDAP validation. Each case completes locally before any network operation.
#undef _WIN32_WINNT
#include "check.h"
#include <winldap.h>
#include <stddef.h>

#define BIND(symbol, number)                                                   \
    __typeof__(&symbol) call_##symbol = (void *)GetProcAddress(dll, #symbol);  \
    CHECK(call_##symbol);                                                      \
    CHECK((void *)call_##symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(number)))

#define ALIAS(name, number, target)                                    \
    CHECK((void *)call_##target == (void *)GetProcAddress(dll, name)); \
    CHECK((void *)call_##target == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(number)))

_Static_assert(sizeof(LDAPModA) == 24 && offsetof(LDAPModW, mod_vals) == 16, "Win64 LDAPMod");
_Static_assert(sizeof(BERVAL) == 16 && offsetof(BERVAL, bv_val) == 8, "Win64 BERVAL");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"wldap32.dll");
    CHECK(dll);
    BIND(ldap_initA, 144);
    BIND(ldap_unbind_s, 46);
    BIND(ldap_set_optionW, 14);
    BIND(LdapGetLastError, 16);
    BIND(ldap_addA, 56);
    BIND(ldap_addW, 42);
    BIND(ldap_add_extA, 58);
    BIND(ldap_add_extW, 62);
    BIND(ldap_add_ext_sA, 64);
    BIND(ldap_add_ext_sW, 65);
    BIND(ldap_add_sA, 66);
    BIND(ldap_add_sW, 69);
    BIND(ldap_deleteA, 104);
    BIND(ldap_deleteW, 105);
    BIND(ldap_delete_extA, 107);
    BIND(ldap_delete_extW, 108);
    BIND(ldap_delete_ext_sA, 110);
    BIND(ldap_delete_ext_sW, 111);
    BIND(ldap_delete_sA, 112);
    BIND(ldap_delete_sW, 113);
    BIND(ldap_modifyA, 148);
    BIND(ldap_modifyW, 149);
    BIND(ldap_modify_extA, 151);
    BIND(ldap_modify_extW, 152);
    BIND(ldap_modify_ext_sA, 154);
    BIND(ldap_modify_ext_sW, 155);
    BIND(ldap_modify_sA, 156);
    BIND(ldap_modify_sW, 157);
    BIND(ldap_modrdn2A, 158);
    BIND(ldap_modrdn2W, 159);
    BIND(ldap_modrdn2_sA, 160);
    BIND(ldap_modrdn2_sW, 161);
    BIND(ldap_modrdnA, 162);
    BIND(ldap_modrdnW, 163);
    BIND(ldap_modrdn_sA, 164);
    BIND(ldap_modrdn_sW, 165);
    BIND(ldap_rename_extA, 184);
    BIND(ldap_rename_extW, 185);
    BIND(ldap_rename_ext_sA, 187);
    BIND(ldap_rename_ext_sW, 188);
    ALIAS("ldap_add", 11, ldap_addA);
    ALIAS("ldap_add_ext", 57, ldap_add_extA);
    ALIAS("ldap_add_ext_s", 63, ldap_add_ext_sA);
    ALIAS("ldap_add_s", 44, ldap_add_sA);
    ALIAS("ldap_delete", 20, ldap_deleteA);
    ALIAS("ldap_delete_ext", 106, ldap_delete_extA);
    ALIAS("ldap_delete_ext_s", 109, ldap_delete_ext_sA);
    ALIAS("ldap_delete_s", 47, ldap_delete_sA);
    ALIAS("ldap_modify", 23, ldap_modifyA);
    ALIAS("ldap_modify_ext", 150, ldap_modify_extA);
    ALIAS("ldap_modify_ext_s", 153, ldap_modify_ext_sA);
    ALIAS("ldap_modify_s", 48, ldap_modify_sA);
    ALIAS("ldap_modrdn", 24, ldap_modrdnA);
    ALIAS("ldap_modrdn2", 67, ldap_modrdn2A);
    ALIAS("ldap_modrdn2_s", 68, ldap_modrdn2_sA);
    ALIAS("ldap_modrdn_s", 49, ldap_modrdn_sA);
    ALIAS("ldap_rename_ext", 183, ldap_rename_extA);
    ALIAS("ldap_rename_ext_s", 186, ldap_rename_ext_sA);

    LDAP *ld = call_ldap_initA("127.0.0.1", 0);
    CHECK(ld);
    const ULONG initial_id = ld->ld_msgid;
    BYTE bytes[6];
    memset(bytes, 0xcc, sizeof(bytes));
    ULONG *id = (void *)(bytes + 1);
    LDAPControlA critical = {"1.2.3", {0, NULL}, TRUE};
    LDAPControlA *local[] = {&critical, NULL};
    LDAPControlW wide_critical = {L"1.2.3", {0, NULL}, TRUE};
    LDAPControlW *wide_local[] = {&wide_critical, NULL};

    // A malformed attribute and an invalid binary value must fail before dispatch.
    LDAPModA bad = {.mod_type = "bad name"};
    LDAPModA *mods[] = {&bad, NULL};
    CHECK(call_ldap_addA(ld, NULL, mods) == 0xffffffffu);
    CHECK(call_LdapGetLastError() == LDAP_UNDEFINED_TYPE && ld->ld_errno == LDAP_UNDEFINED_TYPE);
    CHECK(call_ldap_add_sA(ld, NULL, mods) == LDAP_UNDEFINED_TYPE);
    CHECK(call_ldap_add_extA(ld, NULL, mods, NULL, NULL, id) == LDAP_UNDEFINED_TYPE);
    CHECK(call_ldap_add_ext_sA(ld, NULL, mods, NULL, NULL) == LDAP_UNDEFINED_TYPE);
    BERVAL malformed = {2, NULL};
    BERVAL *values[] = {&malformed, NULL};
    LDAPModW binary = {.mod_op = LDAP_MOD_BVALUES, .mod_type = L"cn"};
    binary.mod_bvalues = values;
    BYTE packed[sizeof(binary) + 1];
    memcpy(packed + 1, &binary, sizeof(binary));
    LDAPModW *wide[] = {(void *)(packed + 1), NULL};
    CHECK(call_ldap_addW(ld, NULL, wide) == 0xffffffffu);
    CHECK(call_LdapGetLastError() == LDAP_PARAM_ERROR);
    CHECK(call_ldap_add_sW(ld, NULL, wide) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_add_extW(ld, NULL, wide, NULL, NULL, id) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_add_ext_sW(ld, NULL, wide, NULL, NULL) == LDAP_PARAM_ERROR);

    // Missing REPLACE values cannot turn into implicit DELETE operations.
    bad.mod_type = "cn";
    bad.mod_op = LDAP_MOD_REPLACE;
    CHECK(call_ldap_modifyA(ld, NULL, mods) == 0xffffffffu);
    CHECK(call_ldap_modify_sA(ld, NULL, mods) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_modify_extA(ld, NULL, mods, NULL, NULL, id) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_modify_ext_sA(ld, NULL, mods, NULL, NULL) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_modifyW(ld, NULL, wide) == 0xffffffffu);
    CHECK(call_ldap_modify_sW(ld, NULL, wide) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_modify_extW(ld, NULL, wide, NULL, NULL, id) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_modify_ext_sW(ld, NULL, wide, NULL, NULL) == LDAP_PARAM_ERROR);
    bad.mod_op = LDAP_MOD_DELETE;
    CHECK(call_ldap_modify_extA(ld, NULL, mods, NULL, local, id) == LDAP_NOT_SUPPORTED);

    CHECK(call_ldap_deleteA(NULL, NULL) == 0xffffffffu);
    CHECK(call_ldap_deleteW(NULL, NULL) == 0xffffffffu);
    CHECK(call_ldap_delete_sA(NULL, NULL) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_delete_sW(NULL, NULL) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_delete_extA(ld, NULL, NULL, local, id) == LDAP_NOT_SUPPORTED);
    CHECK(call_ldap_delete_extW(ld, NULL, NULL, wide_local, id) == LDAP_NOT_SUPPORTED);
    CHECK(call_ldap_delete_ext_sA(ld, NULL, NULL, local) == LDAP_NOT_SUPPORTED);
    CHECK(call_ldap_delete_ext_sW(ld, NULL, NULL, wide_local) == LDAP_NOT_SUPPORTED);

    CHECK(call_ldap_modrdnA(ld, NULL, NULL) == 0xffffffffu);
    CHECK(call_ldap_modrdnW(ld, NULL, NULL) == 0xffffffffu);
    CHECK(call_ldap_modrdn_sA(ld, NULL, NULL) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_modrdn_sW(ld, NULL, NULL) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_modrdn2A(ld, NULL, NULL, 1) == 0xffffffffu);
    CHECK(call_ldap_modrdn2W(ld, NULL, NULL, 1) == 0xffffffffu);
    CHECK(call_ldap_modrdn2_sA(ld, NULL, NULL, 0) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_modrdn2_sW(ld, NULL, NULL, 0) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_rename_extA(ld, NULL, "cn=x", NULL, 1, NULL, local, id) == LDAP_NOT_SUPPORTED);
    CHECK(call_ldap_rename_ext_sW(ld, NULL, L"cn=x", NULL, 0, NULL, wide_local) == LDAP_NOT_SUPPORTED);
    ULONG v2 = 2;
    CHECK(call_ldap_set_optionW(ld, LDAP_OPT_PROTOCOL_VERSION, &v2) == LDAP_SUCCESS);
    CHECK(call_ldap_rename_extW(ld, NULL, L"cn=x", L"", 1, NULL, NULL, id) == LDAP_NOT_SUPPORTED);
    CHECK(call_ldap_rename_ext_sA(ld, NULL, "cn=x", "", 0, NULL, NULL) == LDAP_NOT_SUPPORTED);
    CHECK(!memcmp(bytes, "\xcc\xcc\xcc\xcc\xcc\xcc", sizeof(bytes)));
    CHECK(ld->ld_msgid == initial_id);
    CHECK(call_ldap_unbind_s(ld) == LDAP_SUCCESS);
    CHECK(FreeLibrary(dll));
    puts("PASS ldap_updates");
    return 0;
}
