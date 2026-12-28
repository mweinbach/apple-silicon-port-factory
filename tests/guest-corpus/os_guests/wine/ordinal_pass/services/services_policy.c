#undef _WIN32_WINNT
#include "check.h"
#include <ntsecapi.h>

typedef LONG (WINAPI *enum_fn)(HANDLE, DWORD *, void **, DWORD, DWORD *);
typedef LONG (WINAPI *watch_fn)(DWORD, HANDLE);
typedef LONG (WINAPI *name_fn)(LSA_UNICODE_STRING **, LSA_UNICODE_STRING **);
typedef HANDLE (WINAPI *listen_fn)(HANDLE, void *, void *);
typedef BOOL (WINAPI *stop_fn)(HANDLE);
static DWORD WINAPI listener(HANDLE context, DWORD code, void *header) {
    (void)context;
    (void)code;
    (void)header;
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE a = LoadLibraryA("advapi32.dll"), s = LoadLibraryA("sechost.dll");
    CHECK(a && s);
    __typeof__(&LsaOpenPolicy) open_policy = (void *)GetProcAddress(a, "LsaOpenPolicy");
    __typeof__(&LsaClose) close_policy = (void *)GetProcAddress(a, "LsaClose");
    __typeof__(&LsaFreeMemory) release = (void *)GetProcAddress(a, "LsaFreeMemory");
    __typeof__(&LsaQueryInformationPolicy) query = (void *)GetProcAddress(s, "LsaQueryInformationPolicy");
    enum_fn domains = (void *)GetProcAddress(a, "LsaEnumerateTrustedDomainsEx");
    enum_fn accounts = (void *)GetProcAddress(a, "LsaEnumerateAccounts");
    LONG (WINAPI *open_account)(HANDLE, PSID, DWORD, HANDLE *) = (void *)GetProcAddress(a, "LsaOpenAccount");
    LONG (WINAPI *privs)(HANDLE, PRIVILEGE_SET **) = (void *)GetProcAddress(a, "LsaEnumeratePrivilegesOfAccount");
    LONG (WINAPI *access_flags)(HANDLE, DWORD *) = (void *)GetProcAddress(a, "LsaGetSystemAccessAccount");
    CHECK(accounts && open_account && privs && access_flags);
    name_fn name = (void *)GetProcAddress(a, "LsaGetUserName");
    watch_fn watch = (void *)GetProcAddress(a, "LsaRegisterPolicyChangeNotification");
    watch_fn unwatch = (void *)GetProcAddress(a, "LsaUnregisterPolicyChangeNotification");
    listen_fn listen = (void *)GetProcAddress(s, "I_ScRegisterDeviceNotification");
    stop_fn stop = (void *)GetProcAddress(s, "I_ScUnregisterDeviceNotification");
    CHECK(open_policy && close_policy && release && query && name && domains && watch && unwatch);
    CHECK(listen && stop);
    LSA_OBJECT_ATTRIBUTES attrs = {0};
    LSA_HANDLE h = NULL;
    CHECK(!open_policy(NULL, &attrs, POLICY_VIEW_LOCAL_INFORMATION | POLICY_LOOKUP_NAMES, &h) && h);
    void *buf = NULL;
    CHECK(!query(h, PolicyPrimaryDomainInformation, &buf) && buf);
    POLICY_PRIMARY_DOMAIN_INFO *domain = buf;
    CHECK(!domain->Sid && domain->Name.Length == 18 && domain->Name.MaximumLength == 20);
    CHECK(!memcmp(domain->Name.Buffer, L"WORKGROUP", 20) && !release(buf));
    DWORD pos = 0, count = 99;
    CHECK((DWORD)domains(h, &pos, &buf, 128, &count) == 0x8000001A);
    CHECK(!buf && !pos && !count);
    CHECK(!accounts(h, &pos, &buf, 128, &count) && buf && count == 1);
    PSID sid = *(PSID *)buf;
    HANDLE acct = NULL;
    CHECK((DWORD)open_account(h, sid, 2, &acct) == 0xc0000022 && !acct);
    CHECK(!open_account(h, sid, GENERIC_READ, &acct) && acct && !release(buf));
    PRIVILEGE_SET *set = NULL;
    CHECK((DWORD)privs(h, &set) == 0xc0000008 && !set);
    CHECK(!close_policy(h));
    DWORD flags = 0xffffffff;
    CHECK(!access_flags(acct, &flags) && !flags);
    CHECK(!privs(acct, &set) && set && set->PrivilegeCount == 1 && !set->Control);
    CHECK(!close_policy(acct));
    CHECK((DWORD)access_flags(acct, &flags) == 0xc0000008);
    CHECK(set->Privilege[0].Luid.LowPart == 23 && !set->Privilege[0].Luid.HighPart);
    CHECK(set->Privilege[0].Attributes == (SE_PRIVILEGE_ENABLED | SE_PRIVILEGE_ENABLED_BY_DEFAULT));
    CHECK(!release(set));
    CHECK((DWORD)query(h, PolicyPrimaryDomainInformation, &buf) == 0xc0000008 && !buf);
    LSA_UNICODE_STRING *user = NULL, *machine = NULL;
    CHECK(!name(&user, &machine) && user && machine);
    CHECK(user->Length && user->MaximumLength == user->Length + 2 && machine->Length);
    CHECK(!release(user) && !release(machine));
    HANDLE e = CreateEventA(NULL, TRUE, FALSE, NULL);
    CHECK(e && !watch(2, e) && WaitForSingleObject(e, 0) == WAIT_TIMEOUT);
    CHECK(!unwatch(2, e) && unwatch(2, e) && CloseHandle(e));
    DWORD filter[3] = {12,5,0};
    HANDLE registration = listen(NULL, filter, (void *)listener);
    CHECK(registration && stop(registration));
    CHECK(!stop(registration) && GetLastError() == ERROR_INVALID_HANDLE);
    filter[0] = 8;
    CHECK(!listen(NULL, filter, (void *)listener) && GetLastError() == ERROR_INVALID_DATA);
    puts("PASS services_policy");
    return 0;
}
