#undef _WIN32_WINNT
#include "check.h"

#define GET(mod, var, ret, symbol, ...)                                                               \
    ret(WINAPI *var)(__VA_ARGS__) = (ret(WINAPI *)(__VA_ARGS__))(void *)GetProcAddress(mod, #symbol); \
    CHECK(var)
#define ADV(sym)                                                                   \
    __typeof__(&sym) p##sym = (__typeof__(&sym))(void *)GetProcAddress(adv, #sym); \
    CHECK(p##sym)
#define SHORT_BUFFER ((LONG)0xc0000023)
#define OVERFLOW_BUFFER ((LONG)0x80000005)
#define LENGTH_MISMATCH ((LONG)0xc0000004)
#define DENIED ((LONG)0xc0000022)
#define MISSING ((LONG)0xc0000034)
#define END_LIST ((LONG)0x8000001a)
#define DELETED ((LONG)0xc000017c)
#define WRONG_TYPE ((LONG)0xc0000024)

typedef struct {
    USHORT len, max;
    WCHAR *buf;
} counted;
typedef struct {
    ULONG length;
    HANDLE root;
    counted *name;
    ULONG flags;
    void *security;
    void *qos;
} attrs;
typedef struct {
    counted *name;
    ULONG length, offset, type, pad;
} value_entry;
_Static_assert(sizeof(counted) == 16 && sizeof(attrs) == 48 && sizeof(value_entry) == 24,
               "Win64 registry ABI");
static ULONG read32(const void *p) {
    ULONG v;
    memcpy(&v, p, 4);
    return v;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(nt && adv);
    ADV(RegCreateKeyExW);
    ADV(RegCloseKey);
    ADV(RegDeleteKeyW);
    ADV(RegSetValueExW);
    GET(nt, open_key, LONG, NtOpenKeyEx, HANDLE *, ULONG, const attrs *, ULONG);
    GET(nt, rtl_open, LONG, RtlpNtOpenKey, HANDLE *, ULONG, attrs *);
    GET(nt, check_key, LONG, RtlCheckRegistryKey, ULONG, const WCHAR *);
    GET(nt, query_key, LONG, NtQueryKey, HANDLE, ULONG, BYTE *, ULONG, ULONG *);
    GET(nt, enum_key, LONG, NtEnumerateKey, HANDLE, ULONG, ULONG, BYTE *, ULONG, ULONG *);
    GET(nt, rtl_enum, LONG, RtlpNtEnumerateSubKey, HANDLE, counted *, ULONG);
    GET(nt, query_value, LONG, NtQueryValueKey, HANDLE, const counted *, ULONG, BYTE *, ULONG, ULONG *);
    GET(nt, enum_value, LONG, NtEnumerateValueKey, HANDLE, ULONG, ULONG, BYTE *, ULONG, ULONG *);
    GET(nt, query_many, LONG, NtQueryMultipleValueKey, HANDLE, value_entry *, ULONG, BYTE *, ULONG *,
        ULONG *);
    GET(nt, default_value, LONG, RtlpNtQueryValueKey, HANDLE, ULONG *, BYTE *, ULONG *, void *);
    GET(nt, user_path, LONG, RtlFormatCurrentUserKeyPath, counted *);
    GET(nt, free_name, void, RtlFreeUnicodeString, counted *);
    GET(nt, query_job, LONG, NtQueryInformationJobObject, HANDLE, ULONG, BYTE *, ULONG, ULONG *);
    GET(nt, job_membership, LONG, NtIsProcessInJob, HANDLE, HANDLE);
    GET(nt, query_process, LONG, NtQueryInformationProcess, HANDLE, ULONG, BYTE *, ULONG, ULONG *);

    HKEY key, child;
    WCHAR cls[] = L"Class", lab[] = L"NtReadFixture", branch[] = L"Child";
    DWORD created = 0;
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER, lab, 0, cls, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &key,
                            &created));
    CHECK(created == REG_CREATED_NEW_KEY);
    CHECK(
        !pRegCreateKeyExW(key, branch, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &child, &created));
    CHECK(created == REG_CREATED_NEW_KEY && !pRegCloseKey(child));
    const BYTE data[] = {1, 2, 3, 7, 8};
    CHECK(!pRegSetValueExW(key, L"Mix", 0, REG_BINARY, data, 3));
    CHECK(!pRegSetValueExW(key, NULL, 0, REG_BINARY, data + 3, 2));

    counted user = {0};
    CHECK(!user_path(&user) && user.buf && user.len > 0);
    WCHAR full[260];
    CHECK(user.len + sizeof(lab) + 2 < sizeof(full));
    memcpy(full, user.buf, user.len);
    full[user.len / 2] = L'\\';
    memcpy(full + user.len / 2 + 1, lab, sizeof(lab));
    counted path = {(USHORT)(user.len + sizeof(lab)), sizeof(full), full};
    free_name(&user);
    CHECK(check_key(0, full) == 0 && check_key(5, lab) == 0);
    attrs a = {sizeof(a), NULL, &path, 0x42, NULL, NULL};
    HANDLE alias = NULL;
    BYTE h[10];
    memset(h, 0x55, sizeof(h));
    CHECK(open_key(&alias, KEY_SET_VALUE, &a, 0) == DENIED);
    SetLastError(0x2345);
    CHECK(open_key((HANDLE *)(h + 1), KEY_READ, &a, 0) == 0 && GetLastError() == 0x2345);
    memcpy(&alias, h + 1, 8);
    CHECK(alias && h[0] == 0x55 && h[9] == 0x55);
    DWORD flags;
    CHECK(GetHandleInformation(alias, &flags) && flags == HANDLE_FLAG_INHERIT);
    CHECK(check_key(0x40000000, (const WCHAR *)alias) == 0);
    BYTE raw[522];
    memset(raw, 0xa5, sizeof(raw));
    BYTE *out = raw + 1;
    ULONG *size = (ULONG *)(out + 516);
    CHECK(query_key(alias, 3, NULL, 0, size) == SHORT_BUFFER);
    CHECK(read32(size) == 4u + path.len);
    CHECK(query_key(alias, 3, out, 5, size) == OVERFLOW_BUFFER);
    CHECK(read32(out) == path.len && out[5] == 0xa5);
    CHECK(!query_key(alias, 3, out, 516, size));
    CHECK(!memcmp(out + 4, full, path.len));
    CHECK(!query_key(alias, 0, out, 516, size) && read32(out + 12) == sizeof(lab) - 2);
    CHECK(!memcmp(out + 16, lab, sizeof(lab) - 2));
    CHECK(!query_key(alias, 2, out, 516, size));
    CHECK(read32(out + 12) == 44 && read32(out + 16) == 10 && read32(out + 20) == 1);
    CHECK(read32(out + 24) == 10 && read32(out + 32) == 2 && read32(out + 36) == 6 && read32(out + 40) == 3);
    CHECK(!memcmp(out + 44, cls, 10));
    CHECK(!query_key(alias, 4, out, 516, size) && read32(size) == 40);
    CHECK(!enum_key(alias, 0, 1, out, 516, size) && read32(out + 20) == 10);
    CHECK(!memcmp(out + 24, branch, 10) && enum_key(alias, 1, 0, out, 516, size) == END_LIST);
    counted small = {0, 8, (WCHAR *)out};
    CHECK(rtl_enum(alias, &small, 0) == OVERFLOW_BUFFER && small.len == 10);
    small.max = 10;
    CHECK(!rtl_enum(alias, &small, 0) && !memcmp(out, branch, 10));
    counted child_name = {10, 12, branch};
    a.root = alias;
    a.name = &child_name;
    a.flags = 0x70;
    HANDLE opened = NULL;
    CHECK(!rtl_open(&opened, KEY_ENUMERATE_SUB_KEYS, &a) && opened && a.flags == 0x40);
    CHECK(query_key(opened, 0, out, 516, size) == DENIED);
    CHECK(!query_key(opened, 3, out, 516, size));
    CHECK(!pRegCloseKey(opened));

    WCHAR q[] = L"mIX", unknown[] = L"Unknown";
    counted value = {6, 8, q}, empty = {0, 0, NULL}, missing = {14, 16, unknown};
    CHECK(query_value(alias, &value, 2, out, 11, size) == SHORT_BUFFER && read32(size) == 15);
    CHECK(query_value(alias, &value, 2, out, 12, size) == OVERFLOW_BUFFER);
    CHECK(read32(out + 4) == REG_BINARY && read32(out + 8) == 3);
    CHECK(!query_value(alias, &value, 1, out, 516, size));
    CHECK(read32(out + 8) == 26 && read32(size) == 29 && !memcmp(out + 20, q, 6) &&
          !memcmp(out + 26, data, 3));
    CHECK(!enum_value(alias, 1, 0, out, 516, size) && !memcmp(out + 12, L"Mix", 6));
    CHECK(enum_value(alias, 2, 0, out, 516, size) == END_LIST);
    ULONG kind = 99, len = 1;
    CHECK(default_value(alias, &kind, out, &len, NULL) == OVERFLOW_BUFFER && kind == 3 && len == 2);
    CHECK(!default_value(alias, &kind, out, &len, NULL) && !memcmp(out, data + 3, 2));
    value_entry entries[] = {{&value, 0, 0, 0, 55}, {&empty, 0, 0, 0, 66}, {&value, 0, 0, 0, 77}};
    ULONG payload[] = {0x55555555, 0x55555555, 0x55555555, 0x55555555};
    ULONG required = 0;
    len = 6;
    CHECK(query_many(alias, entries, 3, (BYTE *)payload, &len, &required) == OVERFLOW_BUFFER);
    CHECK(required == 11 && len == 6 && entries[0].length == 3 && entries[1].offset == 4);
    CHECK(entries[2].length == 0 && !entries[2].type && !entries[2].offset);
    CHECK(payload[0] == 0x55030201 && payload[1] == 0x55550807 && payload[2] == 0x55555555);
    len = 16;
    CHECK(query_many(alias, entries, 3, (BYTE *)payload, &len, &required) == 0);
    CHECK(required == 11 && len == 11 && entries[2].offset == 8 && entries[2].type == 3);
    CHECK(payload[2] == 0x55030201 && payload[3] == 0x55555555 && entries[2].pad == 77);
    entries[2].name = &missing;
    CHECK(query_many(alias, entries, 3, (BYTE *)payload, &len, &required) == MISSING);
    CHECK(raw[0] == 0xa5 && raw[521] == 0xa5);
    CHECK(!pRegDeleteKeyW(key, branch));
    CHECK(!pRegCloseKey(key));
    CHECK(!pRegDeleteKeyW(HKEY_CURRENT_USER, lab));
    CHECK(query_key(alias, 3, out, 516, size) == DELETED);
    CHECK(!pRegCloseKey(alias));

    HANDLE job = CreateJobObjectW(NULL, NULL);
    CHECK(job && job_membership(GetCurrentProcess(), job) == 0x123);
    JOBOBJECT_BASIC_LIMIT_INFORMATION limits = {0};
    limits.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.ActiveProcessLimit = 7;
    CHECK(SetInformationJobObject(job, JobObjectBasicLimitInformation, &limits, sizeof(limits)));
    CHECK(query_job(job, 3, out, 15, size) == LENGTH_MISMATCH);
    CHECK(query_job(job, 3, out, 16, size) == 0 && read32(size) == 8 && !read32(out));
    CHECK(!query_job(job, 2, out, 64, size) && read32(size) == 64 && read32(out + 40) == 7);
    CHECK(!query_job(job, 9, out, 144, size) && read32(size) == 144 && read32(out + 40) == 7);
    CHECK(!query_job(job, 1, out, 48, size) && !read32(out + 40));
    CHECK(!query_job(job, 11, out, 2, size) && read32(size) == 2);
    CHECK(!query_job(job, 14, out, 16, size) && read32(size) == 16);
    CHECK(job_membership(job, job) == WRONG_TYPE);
    CHECK(CloseHandle(job));
    CHECK(!query_process(GetCurrentProcess(), 45, out, 4, size) && read32(size) == 4 && read32(out) <= 2);
    puts("PASS ntdll_registry");
    return 0;
}
