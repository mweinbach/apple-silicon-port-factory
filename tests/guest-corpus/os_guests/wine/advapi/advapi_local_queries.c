// Guest-only policy catalog and enabled-privilege reads plus process-local
// ETW provider-group routing. No real or virtual privilege adjustments.
#undef _WIN32_WINNT
#include "check.h"
#include <ntsecapi.h>
#include <evntprov.h>
#include <evntrace.h>
#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)
typedef struct {
    LSA_UNICODE_STRING name;
    LUID value;
} PRIVILEGE_NAME;
typedef NTSTATUS(NTAPI *enumerate_fn)(LSA_HANDLE, ULONG *, PVOID *, ULONG, ULONG *);
typedef NTSTATUS(NTAPI *privilege_fn)(HANDLE, PPRIVILEGE_SET, BOOLEAN *);

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll"), nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(adv && nt);
    BIND(LsaOpenPolicy);
    BIND(LsaClose);
    BIND(LsaFreeMemory);
    BIND(LsaNtStatusToWinError);
    BIND(PrivilegeCheck);
    BIND(OpenProcessToken);
    enumerate_fn enumerate = (void *)GetProcAddress(adv, "LsaEnumeratePrivileges");
    privilege_fn native_check = (void *)GetProcAddress(nt, "NtPrivilegeCheck");
    CHECK(enumerate && native_check && sizeof(PRIVILEGE_NAME) == 24);
    LSA_HANDLE policy = NULL;
    LSA_OBJECT_ATTRIBUTES attributes = {0};
    attributes.Length = sizeof(attributes);
    CHECK(!pLsaOpenPolicy(NULL, &attributes, POLICY_LOOKUP_NAMES, &policy));
    ULONG cursor = 0, count = 0;
    PVOID buffer = NULL;
    CHECK((ULONG)enumerate(policy, &cursor, &buffer, 1, &count) == 0xc0000022UL);
    CHECK(!count && !cursor && !buffer);
    CHECK(!pLsaClose(policy));
    CHECK(!pLsaOpenPolicy(NULL, &attributes, POLICY_VIEW_LOCAL_INFORMATION, &policy));
    NTSTATUS status = enumerate(policy, &cursor, &buffer, 1, &count);
    CHECK(status == 0x105 && pLsaNtStatusToWinError(status) == ERROR_MORE_DATA);
    CHECK(count == 1 && cursor == 1 && buffer);
    PRIVILEGE_NAME *names = buffer;
    CHECK(names[0].value.LowPart == 2 && !names[0].value.HighPart);
    CHECK(!wcscmp(names[0].name.Buffer, L"SeCreateTokenPrivilege"));
    CHECK(!pLsaFreeMemory(buffer));
    CHECK(!enumerate(policy, &cursor, &buffer, 0xffffffff, &count));
    CHECK(count > 1 && cursor == count + 1);
    names = buffer;
    LUID enabled = {0};
    for (ULONG i = 0; i < count; i++) {
        CHECK(names[i].name.MaximumLength == names[i].name.Length + 2);
        if (!wcscmp(names[i].name.Buffer, L"SeChangeNotifyPrivilege"))
            enabled = names[i].value;
    }
    CHECK(enabled.LowPart == 23 && !enabled.HighPart);
    CHECK(!pLsaFreeMemory(buffer));
    CHECK((ULONG)enumerate(policy, &cursor, &buffer, 32, &count) == 0x8000001aUL);
    CHECK(!buffer && !count && !pLsaClose(policy));
    HANDLE token = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token));
    PRIVILEGE_SET set = {0};
    set.PrivilegeCount = 1;
    set.Control = PRIVILEGE_SET_ALL_NECESSARY;
    set.Privilege[0].Luid = enabled;
    BOOL result = FALSE;
    CHECK(pPrivilegeCheck(token, &set, &result) && result);
    CHECK(set.Privilege[0].Attributes == SE_PRIVILEGE_USED_FOR_ACCESS);
    set.Privilege[0].Attributes = 0;
    BYTE slots[] = {0xab, 0xab, 0xab};
    CHECK(!native_check(token, &set, slots + 1));
    CHECK(slots[1] == 1 && slots[0] == 0xab && slots[2] == 0xab);
    set.Privilege[0].Luid.HighPart = 1;
    CHECK(pPrivilegeCheck(token, &set, &result) && !result);
    CHECK(CloseHandle(token));

    BIND(StartTraceA);
    BIND(UpdateTraceA);
    BIND(UpdateTraceW);
    BIND(StopTraceW);
    BIND(EventRegister);
    BIND(EventSetInformation);
    BIND(EventUnregister);
    BIND(EventProviderEnabled);
    BIND(EventWriteString);
    BIND(EnableTraceEx2);
    BIND(TraceSetInformation);
    BIND(EnumerateTraceGuidsEx);
    EVENT_TRACE_PROPERTIES *props;
    BYTE raw[512] = {0};
    props = (EVENT_TRACE_PROPERTIES *)raw;
    props->Wnode.BufferSize = sizeof(raw);
    props->Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props->LoggerNameOffset = sizeof(*props);
    props->LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    TRACEHANDLE session = 0;
    CHECK(!pStartTraceA(&session, "guest-group", props));
    props->MaximumBuffers = 5;
    props->FlushTimer = 3;
    CHECK(!pUpdateTraceA(session, NULL, props));
    props->MaximumBuffers = 4;
    props->FlushTimer = 0;
    CHECK(!pUpdateTraceW(0, L"GUEST-GROUP", props));
    CHECK(props->MaximumBuffers == 4 && props->FlushTimer == 3);
    GUID provider = {0x11772233, 1, 2, {3, 4, 5, 6, 7, 8, 9, 0}};
    GUID group = {0x99224455, 1, 2, {3, 4, 5, 6, 7, 8, 9, 0}};
    GUID active = {0};
    ULONG needed = 0;
    REGHANDLE event = 0;
    CHECK(!pEventRegister(&provider, NULL, NULL, &event));
    BYTE traits[23] = {23, 0, 'g', 0, 19, 0, 1};
    memcpy(traits + 7, &group, 16);
    CHECK(!pEventSetInformation(event, (EVENT_INFO_CLASS)2, traits, sizeof(traits)));
    CHECK(!pEnumerateTraceGuidsEx(TraceGroupQueryList, NULL, 0, &active, sizeof(active), &needed));
    CHECK(needed == 16 && !memcmp(&active, &group, 16));
    ENABLE_TRACE_PARAMETERS params = {0};
    params.Version = 2;
    params.EnableProperty = 0x20; // EVENT_ENABLE_PROPERTY_PROVIDER_GROUP
    CHECK(!pEnableTraceEx2(session, &group, 1, 3, 2, 0, 30000, &params));
    CHECK(pEventProviderEnabled(event, 3, 2) && !pEventProviderEnabled(event, 4, 2));
    CHECK(!pEnableTraceEx2(session, &provider, 1, 4, 4, 0, 30000, NULL));
    CHECK(pEventProviderEnabled(event, 4, 4) && !pEventProviderEnabled(event, 4, 2));
    CHECK(!pEventWriteString(event, 2, 6, L"both routes, one event"));
    CHECK(pTraceSetInformation(session, TraceSetDisallowList, &provider, 15) == ERROR_INVALID_PARAMETER);
    CHECK(!pTraceSetInformation(session, TraceSetDisallowList, &provider, 16));
    CHECK(!pEventProviderEnabled(event, 3, 2) && pEventProviderEnabled(event, 4, 4));
    CHECK(!pEventWriteString(event, 2, 2, L"excluded"));
    CHECK(!pTraceSetInformation(session, TraceSetDisallowList, NULL, 0));
    CHECK(pEventProviderEnabled(event, 3, 2));
    CHECK(!pEventWriteString(event, 2, 2, L"included"));
    CHECK(!pStopTraceW(session, NULL, props));
    CHECK(props->BuffersWritten == 2 && !props->EventsLost);
    CHECK(!pEventUnregister(event));
    puts("PASS advapi_local_queries");
    return 0;
}
