// Dynamic Win64 guest verification for sechost.dll domain SDDL APIs:
// ConvertStringSDToSDDomainA and ConvertStringSDToSDDomainW (interoperating
// with ConvertStringSidToSidW, ConvertSecurityDescriptorToStringSecurityDescriptorW,
// GetSecurityDescriptorOwner/Group, EqualSid, and LocalFree).
#undef _WIN32_WINNT
#include "check.h"
#include <sddl.h>

typedef BOOL (WINAPI *convert_string_sd_domain_a_fn)(
    PSID, PSID, LPCSTR, DWORD, PSECURITY_DESCRIPTOR *, PULONG);
typedef BOOL (WINAPI *convert_string_sd_domain_w_fn)(
    PSID, PSID, LPCWSTR, DWORD, PSECURITY_DESCRIPTOR *, PULONG);
typedef BOOL (WINAPI *read_root_fn)(PSID, LPCWSTR, DWORD, PSECURITY_DESCRIPTOR *, PULONG);
typedef BOOL (WINAPI *write_root_fn)(PSID, PSECURITY_DESCRIPTOR, DWORD, SECURITY_INFORMATION, LPWSTR *, PULONG);
typedef BOOL (WINAPI *convert_str_sid_w_fn)(LPCWSTR, PSID *);
typedef BOOL (WINAPI *convert_sd_to_str_w_fn)(
    PSECURITY_DESCRIPTOR, DWORD, SECURITY_INFORMATION, LPWSTR *, PULONG);
typedef BOOL (WINAPI *get_sd_owner_fn)(PSECURITY_DESCRIPTOR, PSID *, LPBOOL);
typedef BOOL (WINAPI *get_sd_group_fn)(PSECURITY_DESCRIPTOR, PSID *, LPBOOL);
typedef BOOL (WINAPI *equal_sid_fn)(PSID, PSID);
typedef DWORD (WINAPI *get_len_sid_fn)(PSID);

#define TEST_RPC_S_INVALID_STRING_UUID 1705UL

int main(void) {
    HMODULE sec = LoadLibraryW(L"sechost.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(sec && adv && is_port_builtin(sec) && is_port_builtin(adv));

    convert_string_sd_domain_a_fn pDomainA =
        (convert_string_sd_domain_a_fn)GetProcAddress(sec, "ConvertStringSDToSDDomainA");
    convert_string_sd_domain_w_fn pDomainW =
        (convert_string_sd_domain_w_fn)GetProcAddress(sec, "ConvertStringSDToSDDomainW");
    read_root_fn read_root = (read_root_fn)GetProcAddress(sec, "ConvertStringSDToSDRootDomainW");
    write_root_fn write_root = (write_root_fn)GetProcAddress(sec, "ConvertSDToStringSDRootDomainW");
    CHECK(read_root && write_root);
    convert_str_sid_w_fn pStrToSidW =
        (convert_str_sid_w_fn)GetProcAddress(adv, "ConvertStringSidToSidW");
    convert_sd_to_str_w_fn pSdToStrW =
        (convert_sd_to_str_w_fn)GetProcAddress(adv, "ConvertSecurityDescriptorToStringSecurityDescriptorW");
    get_sd_owner_fn pGetOwner =
        (get_sd_owner_fn)GetProcAddress(adv, "GetSecurityDescriptorOwner");
    get_sd_group_fn pGetGroup =
        (get_sd_group_fn)GetProcAddress(adv, "GetSecurityDescriptorGroup");
    equal_sid_fn pEqualSid =
        (equal_sid_fn)GetProcAddress(adv, "EqualSid");
    get_len_sid_fn pGetLengthSid =
        (get_len_sid_fn)GetProcAddress(adv, "GetLengthSid");
    CHECK(pDomainA && pDomainW && pStrToSidW && pSdToStrW && pGetOwner && pGetGroup && pEqualSid && pGetLengthSid);

    PSID domain_sid = NULL, root_sid = NULL, expected_da = NULL, expected_ea = NULL;
    CHECK(pStrToSidW(L"S-1-5-21-101010-202020-303030", &domain_sid));
    CHECK(pStrToSidW(L"S-1-5-21-909090-808080-707070", &root_sid));
    CHECK(pStrToSidW(L"S-1-5-21-101010-202020-303030-512", &expected_da));
    CHECK(pStrToSidW(L"S-1-5-21-909090-808080-707070-519", &expected_ea));
    DWORD domain_len = pGetLengthSid(domain_sid);
    DWORD root_len = pGetLengthSid(root_sid);
    CHECK(domain_len == 24 && root_len == 24);

    // 1. Positive W & A conversion covering domain + root-domain + object GUID + label + controls.
    static const char sddl_a[] =
        "O:DAG:EAD:P(A;OICI;GA;;;LA)(A;;GR;;;LG)(A;;GW;;;DU)(A;;GX;;;DG)"
        "(A;;FR;;;DC)(A;;FW;;;DD)(A;;FX;;;CA)(A;;KR;;;PA)(A;;KW;;;CN)"
        "(A;;RP;;;AP)(A;;WP;;;KA)(A;;CC;;;RS)"
        "(OA;CI;RPWP;12345678-9abc-def0-1234-56789abcdef0;;RO)"
        "S:(AU;SA;GR;;;SA)(AU;FA;GW;;;EK)(ML;;NWNR;;;HI)";
    static const WCHAR sddl_w[] =
        L"O:DAG:EAD:P(A;OICI;GA;;;LA)(A;;GR;;;LG)(A;;GW;;;DU)(A;;GX;;;DG)"
        L"(A;;FR;;;DC)(A;;FW;;;DD)(A;;FX;;;CA)(A;;KR;;;PA)(A;;KW;;;CN)"
        L"(A;;RP;;;AP)(A;;WP;;;KA)(A;;CC;;;RS)"
        L"(OA;CI;RPWP;12345678-9abc-def0-1234-56789abcdef0;;RO)"
        L"S:(AU;SA;GR;;;SA)(AU;FA;GW;;;EK)(ML;;NWNR;;;HI)";

    PSECURITY_DESCRIPTOR sd_w = NULL, sd_a = NULL;
    ULONG sz_w = 0, sz_a = 0;
    CHECK(pDomainW(domain_sid, root_sid, sddl_w, SDDL_REVISION_1, &sd_w, &sz_w));
    CHECK(sd_w && sz_w > 20);
    CHECK(pDomainA(domain_sid, root_sid, sddl_a, SDDL_REVISION_1, &sd_a, &sz_a));
    CHECK(sd_a && sz_a == sz_w && memcmp(sd_a, sd_w, sz_w) == 0);

    PSID owner = NULL, group = NULL;
    BOOL defaulted = TRUE;
    CHECK(pGetOwner(sd_w, &owner, &defaulted) && owner && !defaulted && pEqualSid(owner, expected_da));
    CHECK(pGetGroup(sd_w, &group, &defaulted) && group && !defaulted && pEqualSid(group, expected_ea));

    LPWSTR formatted = NULL;
    ULONG formatted_len = 0;
    const SECURITY_INFORMATION all_info =
        OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION |
        DACL_SECURITY_INFORMATION | SACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
    CHECK(pSdToStrW(sd_w, SDDL_REVISION_1, all_info, &formatted, &formatted_len));
    static const WCHAR expected_str[] =
        L"O:S-1-5-21-101010-202020-303030-512"
        L"G:S-1-5-21-909090-808080-707070-519"
        L"D:P"
        L"(A;OICI;GA;;;S-1-5-21-101010-202020-303030-500)"
        L"(A;;GR;;;S-1-5-21-101010-202020-303030-501)"
        L"(A;;GW;;;S-1-5-21-101010-202020-303030-513)"
        L"(A;;GX;;;S-1-5-21-101010-202020-303030-514)"
        L"(A;;FR;;;S-1-5-21-101010-202020-303030-515)"
        L"(A;;FW;;;S-1-5-21-101010-202020-303030-516)"
        L"(A;;FX;;;S-1-5-21-101010-202020-303030-517)"
        L"(A;;KR;;;S-1-5-21-101010-202020-303030-520)"
        L"(A;;KW;;;S-1-5-21-101010-202020-303030-522)"
        L"(A;;RP;;;S-1-5-21-101010-202020-303030-525)"
        L"(A;;WP;;;S-1-5-21-101010-202020-303030-526)"
        L"(A;;CC;;;S-1-5-21-101010-202020-303030-553)"
        L"(OA;CI;RPWP;12345678-9abc-def0-1234-56789abcdef0;;S-1-5-21-909090-808080-707070-498)"
        L"S:"
        L"(AU;SA;GR;;;S-1-5-21-909090-808080-707070-518)"
        L"(AU;FA;GW;;;S-1-5-21-909090-808080-707070-527)"
        L"(ML;;NWNR;;;HI)";
    CHECK(formatted && wcscmp(formatted, expected_str) == 0);
    CHECK(formatted_len == (ULONG)(wcslen(expected_str) + 1));
    CHECK(LocalFree(formatted) == NULL);
    CHECK(LocalFree(sd_w) == NULL);
    CHECK(LocalFree(sd_a) == NULL);

    // 2. Domain-only, root-domain-only, both-NULL (fixed SIDs), optional size == NULL, and case-insensitive aliases.
    PSECURITY_DESCRIPTOR sd_dom = NULL, sd_root = NULL, sd_fixed = NULL;
    CHECK(pDomainW(domain_sid, NULL, L"O:daD:(A;;GA;;;du)", SDDL_REVISION_1, &sd_dom, NULL));
    CHECK(pSdToStrW(sd_dom, SDDL_REVISION_1, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &formatted, NULL));
    CHECK(wcscmp(formatted, L"O:S-1-5-21-101010-202020-303030-512D:(A;;GA;;;S-1-5-21-101010-202020-303030-513)") == 0);
    CHECK(LocalFree(formatted) == NULL && LocalFree(sd_dom) == NULL);

    CHECK(read_root(root_sid, L"O:eaD:(A;;GA;;;sa)", SDDL_REVISION_1, &sd_root, NULL));
    CHECK(pSdToStrW(sd_root, SDDL_REVISION_1, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &formatted, NULL));
    CHECK(wcscmp(formatted, L"O:S-1-5-21-909090-808080-707070-519D:(A;;GA;;;S-1-5-21-909090-808080-707070-518)") == 0);
    CHECK(LocalFree(formatted) == NULL);
    CHECK(write_root(root_sid, sd_root, 1, 5, &formatted, &formatted_len));
    CHECK(!wcscmp(formatted, L"O:EAD:(A;;GA;;;SA)") && formatted_len == wcslen(formatted) + 1);
    CHECK(LocalFree(formatted) == NULL);
    CHECK(write_root(domain_sid, sd_root, 1, 1, &formatted, NULL));
    CHECK(!wcscmp(formatted, L"O:S-1-5-21-909090-808080-707070-519"));
    CHECK(LocalFree(formatted) == NULL && LocalFree(sd_root) == NULL);

    CHECK(read_root(NULL, L"O:SYG:BAD:NO_ACCESS_CONTROLS:", SDDL_REVISION_1, &sd_fixed, NULL));
    CHECK(pSdToStrW(sd_fixed, SDDL_REVISION_1, 0x0f, &formatted, NULL));
    CHECK(wcscmp(formatted, L"O:SYG:BAD:NO_ACCESS_CONTROLS:") == 0);
    CHECK(LocalFree(formatted) == NULL && LocalFree(sd_fixed) == NULL);

    // 3. Unaligned (odd-offset) guest inputs and output slots with guard bytes.
    BYTE odd_dom[1 + 24 + 1];
    BYTE odd_root[1 + 24 + 1];
    odd_dom[0] = 0xA1;
    odd_dom[25] = 0xA2;
    memcpy(odd_dom + 1, domain_sid, 24);
    odd_root[0] = 0xB1;
    odd_root[25] = 0xB2;
    memcpy(odd_root + 1, root_sid, 24);

    static const WCHAR odd_text[] = L"O:DAG:EA";
    BYTE odd_str[1 + sizeof(odd_text) + 1];
    odd_str[0] = 0xC1;
    odd_str[1 + sizeof(odd_text)] = 0xC2;
    memcpy(odd_str + 1, odd_text, sizeof(odd_text));

    BYTE out_slot[1 + sizeof(PSECURITY_DESCRIPTOR) + 1];
    BYTE len_slot[1 + sizeof(ULONG) + 1];
    memset(out_slot, 0x5A, sizeof(out_slot));
    memset(len_slot, 0x3C, sizeof(len_slot));
    CHECK(pDomainW(
        (PSID)(odd_dom + 1),
        (PSID)(odd_root + 1),
        (LPCWSTR)(odd_str + 1),
        SDDL_REVISION_1,
        (PSECURITY_DESCRIPTOR *)(out_slot + 1),
        (PULONG)(len_slot + 1)));
    CHECK(out_slot[0] == 0x5A && out_slot[1 + sizeof(PSECURITY_DESCRIPTOR)] == 0x5A);
    CHECK(len_slot[0] == 0x3C && len_slot[1 + sizeof(ULONG)] == 0x3C);
    PSECURITY_DESCRIPTOR odd_sd = NULL;
    ULONG odd_len = 0;
    memcpy(&odd_sd, out_slot + 1, sizeof(odd_sd));
    memcpy(&odd_len, len_slot + 1, sizeof(odd_len));
    CHECK(odd_sd && odd_len > 20);
    CHECK(pSdToStrW(odd_sd, SDDL_REVISION_1, OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION, &formatted, NULL));
    CHECK(wcscmp(formatted, L"O:S-1-5-21-101010-202020-303030-512G:S-1-5-21-909090-808080-707070-519") == 0);
    CHECK(LocalFree(formatted) == NULL && LocalFree(odd_sd) == NULL);

    // 4. Negative tests: never synthesize SIDs, never silently map RootDomain -> Domain, never clobber outputs.
    PSECURITY_DESCRIPTOR sentinel = (PSECURITY_DESCRIPTOR)(uintptr_t)0x12345678;
    PSECURITY_DESCRIPTOR out_neg = sentinel;
    ULONG sz_neg = 0xFEEDBEEFUL;

    CHECK(!pDomainW(NULL, root_sid, L"O:DA", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainA(NULL, root_sid, "D:(A;;GA;;;LA)", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainW(domain_sid, NULL, L"O:EA", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_NONE_MAPPED && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainA(domain_sid, NULL, "D:(A;;GA;;;RO)", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_NONE_MAPPED && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainW(domain_sid, NULL, L"D:(A;;GA;;;EK)", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_NONE_MAPPED && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    // Bad revision and NULL required pointers.
    CHECK(!pDomainW(domain_sid, root_sid, L"O:DA", 2, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_UNKNOWN_REVISION && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainA(domain_sid, root_sid, NULL, SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainW(domain_sid, root_sid, L"O:DA", SDDL_REVISION_1, NULL, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && sz_neg == 0xFEEDBEEFUL);

    // Invalid domain/root SIDs (bad revision and max-15 subauthorities with no room for RID).
    BYTE bad_rev_sid[12] = {2, 1, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0};
    BYTE max_sub_sid[8 + 15 * 4];
    memset(max_sub_sid, 0, sizeof(max_sub_sid));
    max_sub_sid[0] = 1;
    max_sub_sid[1] = 15;
    max_sub_sid[7] = 5;

    CHECK(!pDomainW((PSID)bad_rev_sid, NULL, L"O:SY", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainA(domain_sid, (PSID)max_sub_sid, "O:EA", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_SID && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    // Syntax errors, bad GUID, invalid ML SID, unsupported conditional ACE, non-ASCII.
    CHECK(!pDomainW(domain_sid, root_sid, L"D:(A;;GA;;;ZZ)", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_ACL && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainW(domain_sid, root_sid, L"D:(OA;;GA;bad-guid;;DA)", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == TEST_RPC_S_INVALID_STRING_UUID && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainW(domain_sid, root_sid, L"S:(ML;;NW;;;DA)", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_ACL && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(!pDomainW(domain_sid, root_sid, L"D:(XA;;GA;;;DA;(1==1))", SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    const WCHAR non_ascii_w[] = {L'O', L':', 0x00E9, 0};
    CHECK(!pDomainW(domain_sid, root_sid, non_ascii_w, SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    const char non_ascii_a[] = {'O', ':', (char)0xFF, 0};
    CHECK(!pDomainA(domain_sid, root_sid, non_ascii_a, SDDL_REVISION_1, &out_neg, &sz_neg));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && out_neg == sentinel && sz_neg == 0xFEEDBEEFUL);

    CHECK(LocalFree(domain_sid) == NULL);
    CHECK(LocalFree(root_sid) == NULL);
    CHECK(LocalFree(expected_da) == NULL);
    CHECK(LocalFree(expected_ea) == NULL);

    puts("PASS zero_sddlmore");
    return 0;
}
