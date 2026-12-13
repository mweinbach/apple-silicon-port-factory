// Read-only guest policy lookups and passive service metadata queries.
#undef _WIN32_WINNT
#include "check.h"
#include <ntsecapi.h>
#include <winsvc.h>

#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)
typedef NTSTATUS(NTAPI *privilege_fn)(LSA_HANDLE, PLUID, PLSA_UNICODE_STRING *);
static int check_string(const LSA_UNICODE_STRING *s, const wchar_t *expected) {
    size_t n = wcslen(expected) * 2;
    return s->Length == n && s->MaximumLength == n + 2 && s->Buffer && !memcmp(s->Buffer, expected, n + 2);
}
typedef NTSTATUS(NTAPI *display_fn)(LSA_HANDLE, PLSA_UNICODE_STRING, PLSA_UNICODE_STRING *, USHORT *);
int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    BIND(LsaOpenPolicy);
    BIND(LsaClose);
    BIND(LsaLookupNames);
    BIND(LsaLookupNames2);
    BIND(LsaLookupSids);
    BIND(LsaFreeMemory);
    BIND(LsaNtStatusToWinError);
    privilege_fn pLsaLookupPrivilegeName = (void *)GetProcAddress(adv, "LsaLookupPrivilegeName");
    CHECK(pLsaLookupPrivilegeName);
    LSA_HANDLE policy = NULL;
    LSA_OBJECT_ATTRIBUTES attributes = {0};
    attributes.Length = sizeof(attributes);
    CHECK((ULONG)pLsaOpenPolicy(NULL, &attributes, POLICY_ALL_ACCESS, &policy) == 0xc0000022UL);
    CHECK(!policy);
    CHECK(!pLsaOpenPolicy(NULL, &attributes, POLICY_LOOKUP_NAMES, &policy));
    CHECK(policy != NULL);
    WCHAR sid_name[] = {L'L', L'O', L'C', L'A', L'L', L' ', L'S', L'E', L'R', L'V', L'I', L'C', L'E'};
    WCHAR other[] = L"NT AUTHORITY\\LocalService";
    LSA_UNICODE_STRING lookup[3] = {{sizeof(sid_name), sizeof(sid_name), sid_name},
                                    {sizeof(sid_name) - 2, sizeof(sid_name) - 2, sid_name},
                                    {sizeof(other) - 2, sizeof(other), other}};
    PLSA_REFERENCED_DOMAIN_LIST domains = NULL;
    PLSA_TRANSLATED_SID2 sids = NULL;
    PLSA_TRANSLATED_SID relative = NULL;
    NTSTATUS status = pLsaLookupNames2(policy, 0x80000000UL, 3, lookup, &domains, &sids);
    CHECK(status == 0x107 && pLsaNtStatusToWinError(status) == ERROR_SOME_NOT_MAPPED);
    CHECK(domains && domains->Entries == 1 && check_string(&domains->Domains[0].Name, L"NT AUTHORITY"));
    CHECK(sids && sids[0].Use == SidTypeWellKnownGroup && sids[0].DomainIndex == 0 && !sids[0].Flags);
    CHECK(sids[1].Use == SidTypeUnknown && sids[1].DomainIndex == -1);
    CHECK(sids[2].DomainIndex == 0 && sids[0].Sid && sids[2].Sid);
    static const BYTE localservice[] = {1, 1, 0, 0, 0, 0, 0, 5, 19, 0, 0, 0};
    CHECK(!memcmp(sids[0].Sid, localservice, sizeof(localservice)));
    CHECK(!memcmp(sids[2].Sid, localservice, sizeof(localservice)));
    CHECK(!pLsaFreeMemory(domains));
    PSID list[] = {sids[0].Sid, sids[2].Sid};
    PLSA_TRANSLATED_NAME names = NULL;
    CHECK(!pLsaLookupSids(policy, 2, list, &domains, &names));
    CHECK(domains && domains->Entries == 1 && names && check_string(&names[0].Name, L"LOCAL SERVICE"));
    CHECK(check_string(&names[1].Name, L"LOCAL SERVICE"));
    CHECK(!pLsaFreeMemory(names) && !pLsaFreeMemory(domains) && !pLsaFreeMemory(sids));
    CHECK(!pLsaLookupNames(policy, 1, lookup, &domains, &relative));
    CHECK(relative && relative->RelativeId == 19 && relative->DomainIndex == 0);
    CHECK(!pLsaFreeMemory(domains) && !pLsaFreeMemory(relative));
    status = pLsaLookupNames(policy, 1, lookup + 1, &domains, &relative);
    CHECK((ULONG)status == 0xc0000073UL && pLsaNtStatusToWinError(status) == ERROR_NONE_MAPPED);
    CHECK(domains && !domains->Entries && relative && relative->Use == SidTypeUnknown);
    CHECK(!pLsaFreeMemory(domains) && !pLsaFreeMemory(relative));

    LUID id = {23, 0};
    PLSA_UNICODE_STRING priv = NULL;
    CHECK(!pLsaLookupPrivilegeName(policy, &id, &priv));
    CHECK(priv && check_string(priv, L"SeChangeNotifyPrivilege"));
    display_fn display = (void *)GetProcAddress(adv, "LsaLookupPrivilegeDisplayName");
    CHECK(display);
    USHORT language = 0;
    PLSA_UNICODE_STRING label = NULL;
    CHECK(!display(policy, priv, &label, &language));
    CHECK(language == 0x409 && check_string(label, L"Bypass traverse checking"));
    CHECK(!pLsaFreeMemory(label));
    CHECK(!pLsaFreeMemory(priv));
    BIND(LookupPrivilegeDisplayNameW);
    BIND(LookupPrivilegeDisplayNameA);
    DWORD length = 0, lang = 0;
    CHECK(!pLookupPrivilegeDisplayNameW(NULL, L"SeTimeZonePrivilege", NULL, &length, &lang));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && length == 21);
    WCHAR labelw[21];
    CHECK(pLookupPrivilegeDisplayNameW(NULL, L"SeTimeZonePrivilege", labelw, &length, &lang));
    CHECK(length == 20 && lang == 0x409 && !wcscmp(labelw, L"Change the time zone"));
    char labela[40];
    length = sizeof(labela);
    CHECK(pLookupPrivilegeDisplayNameA(NULL, "SeRemoteShutdownPrivilege", labela, &length, &lang));
    CHECK(lang == 0x409 && !strcmp(labela, "Force shutdown from a remote system"));
    BIND(IsTokenRestricted);
    SetLastError(0);
    CHECK(!pIsTokenRestricted(NULL) && GetLastError() == ERROR_INVALID_HANDLE);
    id.HighPart = 1;
    status = pLsaLookupPrivilegeName(policy, &id, &priv);
    CHECK((ULONG)status == 0xc0000060UL && !priv &&
          pLsaNtStatusToWinError(status) == ERROR_NO_SUCH_PRIVILEGE);
    CHECK(!pLsaClose(policy));
    CHECK((ULONG)pLsaClose(policy) == 0xc0000008UL);

    BIND(OpenSCManagerW);
    BIND(CloseServiceHandle);
    BIND(EnumServicesStatusExW);
    BIND(EnumServicesStatusA);
    BIND(GetServiceDisplayNameA);
    BIND(GetServiceKeyNameW);
    BIND(QueryServiceConfigW);
    BIND(QueryServiceConfig2A);
    BIND(EnumDependentServicesW);
    SC_HANDLE restricted = pOpenSCManagerW(NULL, NULL, SC_MANAGER_CONNECT);
    CHECK(restricted);
    DWORD size = 123, count = 456, resume = 0;
    CHECK(
        !pEnumServicesStatusA(restricted, SERVICE_WIN32, SERVICE_STATE_ALL, NULL, 0, &size, &count, &resume));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED && !size && !count);
    CHECK(pCloseServiceHandle(restricted));
    SC_HANDLE manager = pOpenSCManagerW(NULL, NULL, SC_MANAGER_ENUMERATE_SERVICE | SC_MANAGER_CONNECT);
    CHECK(manager);
    BYTE buffer[33] = {0};
    size = count = 123;
    CHECK(pEnumServicesStatusExW(manager, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, buffer + 1,
                                 32, &size, &count, &resume, NULL));
    CHECK(!size && !count && !resume);
    CHECK(!pEnumServicesStatusExW(manager, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, buffer + 1,
                                  32, &size, &count, &resume, L"GuestGroupMissing"));
    CHECK(GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST);
    size = 5;
    char output[5] = "init";
    CHECK(!pGetServiceDisplayNameA(manager, "NoSuchService", output, &size));
    CHECK(GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST && !*output);
    WCHAR wide[5] = L"orig";
    CHECK(!pGetServiceKeyNameW(manager, L"NoSuchService", wide, &size));
    CHECK(GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST && !*wide);
    CHECK(!pQueryServiceConfigW(manager, NULL, 0, &size) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pQueryServiceConfig2A(manager, SERVICE_CONFIG_DESCRIPTION, NULL, 0, &size) &&
          GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pEnumDependentServicesW(manager, SERVICE_STATE_ALL, NULL, 0, &size, &count) &&
          GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pCloseServiceHandle(manager));
    puts("PASS advapi_policy");
    return 0;
}
