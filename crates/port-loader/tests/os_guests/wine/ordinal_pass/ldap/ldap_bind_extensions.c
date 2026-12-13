// Win64 WinLDAP validation. Each case completes locally before any network operation.
#undef _WIN32_WINNT
#include "check.h"
#include <winldap.h>

#define BIND(symbol, number)                                                   \
    __typeof__(&symbol) call_##symbol = (void *)GetProcAddress(dll, #symbol);  \
    CHECK(call_##symbol);                                                      \
    CHECK((void *)call_##symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(number)))

#define ALIAS(name, number, target)                                    \
    CHECK((void *)call_##target == (void *)GetProcAddress(dll, name)); \
    CHECK((void *)call_##target == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(number)))

// Release builds discard the debug hook. Never run this guest callback.
static volatile ULONG debug_calls;
static ULONG __cdecl debug_callback(PCH format, ...) {
    (void)format;
    ++debug_calls;
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"wldap32.dll");
    CHECK(dll);
    BIND(ldap_initA, 144);
    BIND(ldap_unbind_s, 46);
    BIND(ldap_set_optionW, 14);
    BIND(LdapGetLastError, 16);
    BIND(ldap_sslinitA, 218);
    BIND(ldap_simple_bind_sA, 215);
    BIND(ldap_bindA, 70);
    BIND(ldap_bindW, 71);
    BIND(ldap_bind_sA, 72);
    BIND(ldap_bind_sW, 73);
    BIND(ldap_close_extended_op, 74);
    BIND(ldap_extended_operationA, 124);
    BIND(ldap_extended_operationW, 125);
    BIND(ldap_extended_operation_sA, 333);
    BIND(ldap_extended_operation_sW, 332);
    BIND(ldap_sasl_bindA, 315);
    BIND(ldap_sasl_bindW, 313);
    BIND(ldap_sasl_bind_sA, 316);
    BIND(ldap_sasl_bind_sW, 314);
    BIND(ldap_set_dbg_flags, 198);
    BIND(ldap_set_dbg_routine, 199);
    BIND(ldap_simple_bindA, 213);
    BIND(ldap_simple_bindW, 214);
    BIND(ldap_simple_bind_sW, 216);
    BIND(ldap_start_tls_sA, 330);
    BIND(ldap_start_tls_sW, 329);
    BIND(ldap_stop_tls_s, 331);
    ALIAS("ldap_bind", 61, ldap_bindA);
    ALIAS("ldap_bind_s", 45, ldap_bind_sA);
    ALIAS("ldap_extended_operation", 123, ldap_extended_operationA);
    ALIAS("ldap_simple_bind", 59, ldap_simple_bindA);

    SetLastError(0x1234);
    CHECK(call_ldap_set_dbg_flags(0xffffffffu) == 0);
    call_ldap_set_dbg_routine(debug_callback);
    CHECK(GetLastError() == 0x1234);
    LDAP *ld = call_ldap_initA("127.0.0.1", 0);
    CHECK(ld);
    const ULONG initial_id = ld->ld_msgid;
    CHECK(call_ldap_bindA(ld, NULL, NULL, LDAP_AUTH_NEGOTIATE) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_bindW(ld, NULL, NULL, LDAP_AUTH_NTLM) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_bind_sA(ld, NULL, NULL, LDAP_AUTH_NEGOTIATE) == LDAP_AUTH_METHOD_NOT_SUPPORTED);
    CHECK(call_ldap_bind_sW(ld, NULL, NULL, LDAP_AUTH_NTLM) == LDAP_AUTH_METHOD_NOT_SUPPORTED);
    CHECK(call_LdapGetLastError() == LDAP_AUTH_METHOD_NOT_SUPPORTED);
    CHECK(ld->ld_errno == LDAP_AUTH_METHOD_NOT_SUPPORTED);
    CHECK(call_ldap_simple_bindA(NULL, NULL, NULL) == 0xffffffffu);
    CHECK(call_ldap_simple_bindW(NULL, NULL, NULL) == 0xffffffffu);
    CHECK(call_ldap_simple_bind_sA(NULL, NULL, NULL) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_simple_bind_sW(NULL, NULL, NULL) == LDAP_PARAM_ERROR);

    BERVAL empty = {0, NULL};
    int message = 0x13572468;
    BERVAL *reply = (void *)(uintptr_t)0x4321;
    CHECK(call_ldap_sasl_bindA(ld, NULL, "TEST", &empty, NULL, NULL, &message) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_sasl_bindW(ld, L"", NULL, &empty, NULL, NULL, &message) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_sasl_bind_sA(ld, "", "TEST", NULL, NULL, NULL, &reply) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_sasl_bind_sW(ld, L"", L"TEST", &empty, NULL, NULL, NULL) == LDAP_PARAM_ERROR);
    CHECK(message == 0x13572468 && (uintptr_t)reply == 0x4321);

    ULONG id = 0xdeadbeef;
    PCHAR name = (void *)(uintptr_t)0x5678;
    CHECK(call_ldap_extended_operationA(ld, "1..2", NULL, NULL, NULL, &id) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_extended_operationW(ld, L"1.3.6.1.4.1.1466.20037", NULL, NULL, NULL, &id) ==
          LDAP_NOT_SUPPORTED);
    CHECK(call_ldap_extended_operation_sA(ld, "", NULL, NULL, NULL, &name, &reply) == LDAP_PARAM_ERROR);
    CHECK(call_ldap_extended_operation_sW(ld, L"1.2.3", NULL, NULL, NULL, (PWCHAR *)&reply, &reply) ==
          LDAP_PARAM_ERROR);
    CHECK(call_ldap_close_extended_op(ld, 99) == LDAP_PARAM_ERROR);
    CHECK((uintptr_t)name == 0x5678 && (uintptr_t)reply == 0x4321 && id == 0xdeadbeef);

    LDAPMessage *result = (void *)(uintptr_t)0xabcd;
    CHECK(call_ldap_start_tls_sA(ld, (ULONG *)&result, &result, NULL, NULL) == LDAP_PARAM_ERROR);
    CHECK(!call_ldap_stop_tls_s(ld));
    ULONG v2 = 2;
    CHECK(call_ldap_set_optionW(ld, LDAP_OPT_PROTOCOL_VERSION, &v2) == LDAP_SUCCESS);
    CHECK(call_ldap_start_tls_sW(ld, &id, &result, NULL, NULL) == LDAP_NOT_SUPPORTED);
    CHECK(call_ldap_sasl_bindW(ld, L"", L"TEST", &empty, NULL, NULL, &message) == LDAP_NOT_SUPPORTED);
    CHECK(call_ldap_extended_operationA(ld, "1.2.3", NULL, NULL, NULL, &id) == LDAP_NOT_SUPPORTED);
    CHECK(message == 0x13572468 && ld->ld_msgid == initial_id);
    LDAP *secure = call_ldap_sslinitA("127.0.0.1", 0, TRUE);
    CHECK(secure);
    CHECK(call_ldap_start_tls_sA(secure, &id, &result, NULL, NULL) == LDAP_UNWILLING_TO_PERFORM);
    CHECK(id == 0xdeadbeef && (uintptr_t)result == 0xabcd);
    CHECK(call_ldap_unbind_s(secure) == LDAP_SUCCESS);
    CHECK(call_ldap_unbind_s(ld) == LDAP_SUCCESS);
    call_ldap_set_dbg_routine(NULL);
    CHECK(call_ldap_set_dbg_flags(0) == 0 && debug_calls == 0);
    CHECK(FreeLibrary(dll));
    puts("PASS ldap_bind_extensions");
    return 0;
}
