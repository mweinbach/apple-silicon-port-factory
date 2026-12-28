// Synthetic guest-only keys. No host files, commands, hive files or licenses.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    USHORT length, maximum;
    WCHAR *buffer;
} us_t;
typedef struct {
    ULONG size;
    HANDLE root;
    us_t *name;
    ULONG attributes;
    void *security, *qos;
} oa_t;
_Static_assert(sizeof(us_t) == 16 && sizeof(oa_t) == 48, "Win64 layout");

static us_t text(WCHAR *s) {
    USHORT bytes = (USHORT)(wcslen(s) * 2);
    return (us_t){bytes, bytes, s};
}
static oa_t object(HANDLE key, us_t *name) {
    return (oa_t){sizeof(oa_t), key, name, 0x40, NULL, NULL};
}

#define BIND(module, ret, name, ...) \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)
#define NT(name, ...) BIND(nt, LONG, name, __VA_ARGS__)
#define INVALID ((LONG)0xc000000d)
#define BAD_HANDLE ((LONG)0xc0000008)
#define DENIED ((LONG)0xc0000022)
#define NO_NAME ((LONG)0xc0000034)
#define NO_PATH ((LONG)0xc000003a)
#define DELETED ((LONG)0xc000017c)
#define PENDING_STATUS ((LONG)0x103)
#define KEY_ALL ((ULONG)0x000f003f)
#define RTL_HANDLE 0x40000000u

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE ktm = LoadLibraryW(L"ktmw32.dll");
    CHECK(nt && adv && ktm);
    BIND(adv, LONG, RegOpenCurrentUser, ULONG, HANDLE *);
    BIND(ktm, HANDLE, CreateTransaction, void *, void *, ULONG, ULONG, ULONG, ULONG, const WCHAR *);
    BIND(ktm, BOOL, GetTransactionInformation, HANDLE, ULONG *, ULONG *, ULONG *, ULONG *, ULONG, WCHAR *);
    NT(NtClose, HANDLE);
    NT(NtOpenKeyEx, HANDLE *, ULONG, const oa_t *, ULONG);
    NT(NtQueryKey, HANDLE, ULONG, void *, ULONG, ULONG *);
    NT(NtQueryValueKey, HANDLE, const us_t *, ULONG, void *, ULONG, ULONG *);
    NT(NtCreateKey, HANDLE *, ULONG, const oa_t *, ULONG, const us_t *, ULONG, ULONG *);
    NT(RtlpNtCreateKey, HANDLE *, ULONG, const oa_t *, ULONG, const us_t *, ULONG, ULONG *);
    NT(NtDeleteKey, HANDLE);
    NT(RtlpNtMakeTemporaryKey, HANDLE);
    NT(NtSetValueKey, HANDLE, const us_t *, ULONG, ULONG, const void *, ULONG);
    NT(RtlpNtSetValueKey, HANDLE, ULONG, const void *, ULONG);
    NT(NtDeleteValueKey, HANDLE, const us_t *);
    NT(NtFlushKey, HANDLE);
    NT(NtRenameKey, HANDLE, us_t *);
    NT(NtSetInformationKey, HANDLE, int, void *, ULONG);
    NT(RtlCreateRegistryKey, ULONG, WCHAR *);
    NT(RtlWriteRegistryValue, ULONG, const WCHAR *, const WCHAR *, ULONG, void *, ULONG);
    NT(RtlDeleteRegistryValue, ULONG, const WCHAR *, const WCHAR *);
    NT(NtNotifyChangeKey, HANDLE, HANDLE, void *, void *, void *, ULONG, BYTE, void *, ULONG, BYTE);
    NT(NtNotifyChangeMultipleKeys, HANDLE, ULONG, oa_t *, HANDLE, void *, void *, void *, ULONG, BYTE,
       void *, ULONG, BYTE);
    NT(LdrQueryImageFileExecutionOptions, const us_t *, const WCHAR *, ULONG, void *, ULONG, ULONG *);
    NT(NtQueryLicenseValue, const us_t *, ULONG *, void *, ULONG, ULONG *);
    NT(NtRollbackTransaction, HANDLE, BYTE);
    NT(NtCreateKeyTransacted, HANDLE *, ULONG, const oa_t *, ULONG, const us_t *, ULONG, HANDLE, ULONG *);
    NT(NtOpenKeyTransacted, HANDLE *, ULONG, const oa_t *, HANDLE);
    NT(NtOpenKeyTransactedEx, HANDLE *, ULONG, const oa_t *, ULONG, HANDLE);
    NT(NtLoadKey, const oa_t *, oa_t *);
    NT(NtLoadKey2, const oa_t *, oa_t *, ULONG);
    NT(NtLoadKeyEx, const oa_t *, oa_t *, ULONG, HANDLE, HANDLE, ULONG, HANDLE *, void *);
    NT(NtUnloadKey, oa_t *);
    NT(NtSaveKey, HANDLE, HANDLE);
    NT(NtRestoreKey, HANDLE, HANDLE, ULONG);
    NT(NtReplaceKey, oa_t *, HANDLE, oa_t *);

    HANDLE user = NULL, key = NULL, sub = NULL;
    us_t base = text(L"PortFactoryRegistryFixtureV1");
    us_t child = text(L"Child"), missing = text(L"Absent\\Child"), moved = text(L"Moved");
    us_t name = text(L"Data"), empty = {0}, cls = text(L"Class");
    CHECK(!pRegOpenCurrentUser(KEY_ALL, &user));
    oa_t attrs = object(user, &base);
    ULONG disp = 0;
    CHECK(!pNtCreateKey(&key, KEY_ALL, &attrs, 0, &cls, 0, &disp) && key && disp == 1);
    HANDLE sentinel = (HANDLE)(uintptr_t)0x123456;
    attrs = object(key, &missing);
    disp = 0xabcd;
    sub = sentinel;
    CHECK(pNtCreateKey(&sub, KEY_ALL, &attrs, 0, NULL, 0, &disp) == NO_PATH);
    CHECK(!sub && disp == 0xabcd);
    attrs = object(key, &child);
    attrs.attributes |= 0x30;
    CHECK(!pRtlpNtCreateKey(&sub, KEY_ALL, &attrs, 1, &cls, 1, &disp));
    CHECK(sub && disp == 1 && attrs.attributes == 0x70);
    attrs.attributes = 0x40;
    CHECK(pNtDeleteKey(key) == DENIED);
    HANDLE ro = NULL;
    CHECK(!pNtCreateKey(&ro, 1, &attrs, 0, NULL, 0, &disp) && disp == 2);
    BYTE value[] = {1, 0, 3};
    CHECK(pNtSetValueKey(ro, &name, 0, REG_BINARY, value, sizeof(value)) == DENIED);
    CHECK(pNtDeleteKey(ro) == DENIED);

    // The trailing length and BOOLEAN occupy separate x64 slots. A zero
    // filter and null event make both modes deterministic without a wait.
    BYTE ios[18], out[128];
    memset(ios, 0xa5, sizeof(ios));
    CHECK(pNtNotifyChangeKey(sub, NULL, NULL, NULL, ios+1, 0, 0, NULL, 1, 1) == INVALID);
    CHECK(pNtNotifyChangeKey(sub, NULL, NULL, NULL, ios+1, 0, 0, NULL, 0, 0) == INVALID);
    CHECK(pNtNotifyChangeKey(sub, NULL, NULL, NULL, ios+1, 0, 0, NULL, 0, 1) == BAD_HANDLE);
    CHECK(pNtNotifyChangeMultipleKeys(sub, 0, NULL, NULL, NULL, NULL, ios+1, 0, 0, NULL, 5, 1) == INVALID);
    CHECK(pNtNotifyChangeMultipleKeys(sub, 0, NULL, NULL, NULL, NULL, ios+1, 0, 0, NULL, 0, 0) == INVALID);
    CHECK(pNtNotifyChangeMultipleKeys(sub, 0, NULL, NULL, NULL, NULL, ios+1, 0, 0, NULL, 0, 1) == BAD_HANDLE);
    __typeof__(pNtNotifyChangeKey) zw_one = (void *)GetProcAddress(nt, "ZwNotifyChangeKey");
    __typeof__(pNtNotifyChangeMultipleKeys) zw_two = (void *)GetProcAddress(nt, "ZwNotifyChangeMultipleKeys");
    if (zw_one) CHECK(zw_one(sub, NULL, NULL, NULL, ios+1, 0, 0, NULL, 0, 1) == BAD_HANDLE);
    if (zw_two) CHECK(zw_two(sub, 0, NULL, NULL, NULL, NULL, ios+1, 0, 0, NULL, 0, 1) == BAD_HANDLE);

    HANDLE event = CreateEventW(NULL, TRUE, TRUE, NULL);
    CHECK(event);
    CHECK(pNtNotifyChangeKey(ro, event, NULL, NULL, ios+1, 4, 0, NULL, 0, 1) == DENIED);
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    CHECK(pNtNotifyChangeKey(sub, event, NULL, NULL, ios+1, 4, 0, NULL, 0, 1) == PENDING_STATUS);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    SetLastError(0x5151);
    CHECK(!pNtSetValueKey(sub, &name, 0, REG_BINARY, value, sizeof(value)));
    CHECK(GetLastError() == 0x5151);
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    ULONG need = 0;
    memset(out, 0xcc, sizeof(out));
    CHECK(!pNtQueryValueKey(ro, &name, 2, out+1, sizeof(out)-2, &need) && need == 15);
    CHECK(!memcmp(out+13, value, sizeof(value)) && out[0] == 0xcc && out[16] == 0xcc);
    CHECK(!pNtDeleteValueKey(sub, &name));
    CHECK(pNtDeleteValueKey(sub, &name) == NO_NAME);
    CHECK(!pRtlpNtSetValueKey(sub, REG_BINARY, value, sizeof(value)));
    CHECK(!pNtQueryValueKey(ro, &empty, 2, out, sizeof(out), &need) && need == 15);
    CHECK(!memcmp(out+12, value, sizeof(value)));
    CHECK(!pNtDeleteValueKey(sub, &empty));
    CHECK(!pNtFlushKey(ro));

    us_t machine_name = text(L"\\Registry\\Machine");
    oa_t machine_attrs = object(NULL, &machine_name);
    HANDLE machine = NULL;
    CHECK(!pNtOpenKeyEx(&machine, 16, &machine_attrs, 0));
    CHECK(pNtNotifyChangeMultipleKeys(key, 1, &attrs, event, NULL, NULL, ios+1, 4, 0, NULL, 0, 1) == INVALID);
    CHECK(pNtNotifyChangeMultipleKeys(machine, 1, &attrs, event, NULL, NULL, ios+1, 4, 0, NULL, 0, 1) == PENDING_STATUS);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(!pRtlWriteRegistryValue(RTL_HANDLE, (const WCHAR *)sub, L"Data", REG_BINARY, value, sizeof(value)));
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    CHECK(ResetEvent(event));
    CHECK(!pRtlDeleteRegistryValue(RTL_HANDLE, (const WCHAR *)sub, L"Data"));
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(!pNtClose(machine));

    ULONGLONG ticks = 132537600001234567ULL;
    CHECK(!pNtSetInformationKey(sub, 0, &ticks, 8));
    CHECK(!pNtQueryKey(ro, 0, out+1, sizeof(out)-1, &need) && need == 26);
    CHECK(!memcmp(out+1, &ticks, 8));
    CHECK(!pNtRenameKey(sub, &moved));
    CHECK(!pNtQueryKey(ro, 0, out, sizeof(out), &need) && need == 26);
    CHECK(!memcmp(out+16, moved.buffer, moved.length));
    CHECK(!pNtDeleteKey(sub));
    CHECK(pNtFlushKey(ro) == DELETED);
    CHECK(!pNtClose(ro) && !pNtClose(sub));

    CHECK(!pRtlCreateRegistryKey(5, L"PortFactoryRegistryFixtureV1\\RtlChild"));
    us_t rtl = text(L"RtlChild");
    attrs = object(key, &rtl);
    HANDLE other = NULL;
    CHECK(!pNtCreateKey(&other, KEY_ALL, &attrs, 0, NULL, 0, &disp) && disp == 2);
    CHECK(!pNtCreateKey(&sub, KEY_ALL, &attrs, 0, NULL, 0, &disp) && disp == 2);
    CHECK(pNtNotifyChangeKey(other, event, NULL, NULL, ios+1, 4, 0, NULL, 0, 1) == PENDING_STATUS);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT && !pNtClose(other));
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    CHECK(!pRtlpNtMakeTemporaryKey(sub));
    CHECK(!pNtClose(sub));

    HANDLE tx = pCreateTransaction(NULL, NULL, 0, 0, 0, 0, NULL);
    CHECK(tx && tx != INVALID_HANDLE_VALUE);
    other = sentinel;
    disp = 0xdead;
    CHECK(pNtCreateKeyTransacted(&other, KEY_ALL, &attrs, 0, NULL, 0, tx, &disp) == (LONG)0xc019003f);
    CHECK(pNtOpenKeyTransacted(&other, 1, &attrs, tx) == (LONG)0xc019003f);
    CHECK(pNtOpenKeyTransactedEx(&other, 1, &attrs, 0, tx) == (LONG)0xc019003f);
    CHECK(other == sentinel && disp == 0xdead);
    CHECK(!pNtRollbackTransaction(tx, 0));
    ULONG outcome = 0;
    CHECK(pGetTransactionInformation(tx, &outcome, NULL, NULL, NULL, 0, NULL));
    CHECK(outcome == 3 && WaitForSingleObject(tx, 0) == WAIT_OBJECT_0);
    CHECK(pNtOpenKeyTransacted(&other, 1, &attrs, tx) == (LONG)0xc0190003);
    CHECK(pNtRollbackTransaction(tx, 1) == (LONG)0xc0190013);
    CHECK(!pNtClose(tx));

    us_t nam = text(L"\\??\\C:\\synthetic.invalid");
    oa_t file = object(NULL, &nam);
    LONG privilege = (LONG)0xc0000061, wrong_kind = (LONG)0xc0000024;
    CHECK(pNtLoadKey(&attrs, &file) == privilege);
    CHECK(pNtLoadKey2(&attrs, &file, 0x20) == INVALID);
    CHECK(pNtLoadKeyEx(&attrs, &file, 0, NULL, event, 0, &other, ios+1) == privilege);
    CHECK(other == sentinel);
    CHECK(pNtReplaceKey(&file, key, &file) == privilege);
    CHECK(pNtRestoreKey(key, event, 0) == wrong_kind);
    CHECK(pNtSaveKey(key, event) == wrong_kind);
    CHECK(pNtUnloadKey(&attrs) == privilege);
    for (unsigned i = 0; i < sizeof(ios); ++i) CHECK(ios[i] == 0xa5);
    ULONG type = 0xbad;
    need = 0xface;
    us_t absent = text(L"PortFactoryAbsentFixture");
    CHECK(pNtQueryLicenseValue(&absent, &type, out, sizeof(out), &need) == NO_NAME);
    CHECK(type == 0xbad && need == 0xface);
    CHECK(pLdrQueryImageFileExecutionOptions(&absent, L"Fixture", REG_BINARY, out, sizeof(out), &need) == NO_NAME);
    CHECK(need == 0xface);
    CHECK(!pNtDeleteKey(key));
    CHECK(!pNtClose(key) && !pNtClose(user) && CloseHandle(event));
    puts("PASS ldap_nt_registry");
    return 0;
}
