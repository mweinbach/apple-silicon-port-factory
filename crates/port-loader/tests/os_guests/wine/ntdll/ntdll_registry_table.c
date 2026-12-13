#undef _WIN32_WINNT
#include "check.h"

typedef LONG(WINAPI *query_routine)(const WCHAR *, ULONG, void *, ULONG, void *, void *);
typedef struct {
    query_routine routine;
    ULONG flags;
    const WCHAR *name;
    void *slot;
    ULONG type;
    const void *fallback;
    ULONG bytes;
} row;
typedef struct {
    USHORT len, max;
    WCHAR *buf;
} counted;
typedef LONG(WINAPI *query_fn)(ULONG, const WCHAR *, row *, void *, const WCHAR *);
_Static_assert(sizeof(row) == 56 && sizeof(counted) == 16, "Win64 table layouts");

#define BIND(mod, var, symbol)                                      \
    __typeof__(&symbol) var = (void *)GetProcAddress(mod, #symbol); \
    CHECK(var)
#define SUBKEY 1
#define TOPKEY 2
#define REQUIRED 4
#define NOVALUE 8
#define NOEXPAND 16
#define DIRECT 32
#define TYPECHECK 256
#define TYPED (TYPECHECK | DIRECT)
#define DWORD_CHECK (REG_DWORD << 24)
#define HANDLE_PATH 0x40000000u
#define BAD ((LONG)0xc000000d)
#define SHORT_BUF ((LONG)0xc0000023)
#define MISMATCH ((LONG)0xc0000024)
#define MISSING ((LONG)0xc0000034)
#define ABORTED ((LONG)0xc0000120)
#define REJECTED ((LONG)0xc00000bb)
#define FAIL_TEST ((LONG)0xc0000001)

typedef struct {
    HKEY key;
    __typeof__(&RegSetValueExW) set;
    query_fn query;
    LONG count, split, novalue;
    DWORD changed;
} state;
static ULONG read32(const void *p) {
    ULONG v;
    memcpy(&v, p, 4);
    return v;
}

static LONG WINAPI collect(const WCHAR *name, ULONG type, void *bytes, ULONG len, void *context, void *slot) {
    state *s = context;
    if (!s || s->count > 1 || slot != &s->count || type != REG_DWORD || len != 4 || !name || !bytes)
        return FAIL_TEST;
    if (s->count++ == 0) {
        if (name[0] != 'A' || name[1] || read32(bytes) != 7)
            return FAIL_TEST;
        // A callback may reenter the same key. The current enumeration should
        // retain the previous bytes of B, while a fresh query sees the update.
        DWORD change = 11;
        if (s->set(s->key, L"B", 0, REG_DWORD, (BYTE *)&change, 4))
            return FAIL_TEST;
        row nested[] = {{NULL, TYPED, L"B", &s->changed, DWORD_CHECK, NULL, 0}, {0}};
        if (s->query(HANDLE_PATH, (const WCHAR *)s->key, nested, NULL, NULL) || s->changed != change)
            return FAIL_TEST;
        return SHORT_BUF;
    }
    return (name[0] == 'B' && !name[1] && read32(bytes) == 9) ? 0 : FAIL_TEST;
}

static LONG WINAPI split(const WCHAR *name, ULONG type, void *bytes, ULONG len, void *context, void *slot) {
    state *s = context;
    if (!s || !name || !bytes || slot != &s->split || type != REG_SZ || memcmp(name, L"List", 10))
        return FAIL_TEST;
    if (s->split++ == 0)
        return len == 12 && !memcmp(bytes, L"Alpha", 12) ? 0 : FAIL_TEST;
    return len == 10 && !memcmp(bytes, L"Beta", 10) ? 0 : FAIL_TEST;
}

static LONG WINAPI novalue(const WCHAR *name, ULONG type, void *bytes, ULONG len, void *context, void *slot) {
    state *s = context;
    if (!s || name || type || bytes || len || slot != &s->novalue)
        return FAIL_TEST;
    s->novalue++;
    return 0;
}

static LONG WINAPI abort_walk(const WCHAR *name, ULONG type, void *bytes, ULONG len, void *context,
                              void *slot) {
    return name && type == REG_DWORD && read32(bytes) == 7 && len == 4 && context && slot ? ABORTED
                                                                                          : FAIL_TEST;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryW(L"advapi32.dll"), nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(adv && nt);
    BIND(adv, create, RegCreateKeyExW);
    BIND(adv, close, RegCloseKey);
    BIND(adv, set, RegSetValueExW);
    BIND(adv, remove_key, RegDeleteKeyW);
    query_fn query = (void *)GetProcAddress(nt, "RtlQueryRegistryValues");
    query_fn query_ex = (void *)GetProcAddress(nt, "RtlQueryRegistryValuesEx");
    void(WINAPI * free_string)(counted *) = (void *)GetProcAddress(nt, "RtlFreeUnicodeString");
    CHECK(query && query_ex && free_string);
    HKEY root, child;
    DWORD disposition;
    const WCHAR path[] = L"NtReadTableFixture";
    CHECK(!create(HKEY_CURRENT_USER, path, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &root,
                  &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(!create(root, L"Child", 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &child, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    DWORD a = 7, b = 9, fallback = 42;
    CHECK(!set(root, L"A", 0, REG_DWORD, (BYTE *)&a, 4));
    CHECK(!set(root, L"B", 0, REG_DWORD, (BYTE *)&b, 4));
    const WCHAR list[] = L"Alpha\0Beta";
    const WCHAR text[] = L"%ROOT%:\\bin";
    const WCHAR env[] = L"Other=foo\0Root=Z\0";
    CHECK(!set(child, L"List", 0, REG_MULTI_SZ, (BYTE *)list, sizeof(list) - 2));
    CHECK(!set(child, L"Expand", 0, REG_EXPAND_SZ, (BYTE *)text, sizeof(text)));
    CHECK(!close(child));

    state s = {root, set, query_ex, 0, 0, 0, 0};
    BYTE raw[15];
    memset(raw, 0x55, sizeof(raw));
    counted expanded = {0};
    row rows[] = {{collect, NOEXPAND, NULL, &s.count, 0, NULL, 0},
                  {NULL, SUBKEY | REQUIRED, L"Child", NULL, 0, NULL, 0},
                  {split, 0, L"List", &s.split, 0, NULL, 0},
                  {NULL, TYPED, L"Expand", &expanded, REG_EXPAND_SZ << 24, NULL, 0},
                  {NULL, TYPED | TOPKEY, L"B", raw + 1, DWORD_CHECK, NULL, 0},
                  {novalue, NOVALUE, NULL, &s.novalue, 0, NULL, 0},
                  {NULL, TYPED, L"Default", raw + 5, DWORD_CHECK | REG_DWORD, &fallback, 4},
                  {0}};
    BYTE table[sizeof(rows) + 2];
    memset(table, 0x77, sizeof(table));
    memcpy(table + 1, rows, sizeof(rows));
    CHECK(query(5, path, (row *)(table + 1), &s, env) == 0);
    CHECK(s.count == 2 && s.split == 2 && s.novalue == 1 && s.changed == 11);
    CHECK(read32(raw + 1) == 11 && read32(raw + 5) == 42 && raw[0] == 0x55 && raw[9] == 0x55);
    CHECK(table[0] == 0x77 && table[sizeof(table) - 1] == 0x77);
    CHECK(expanded.len == 12 && expanded.max == 14 && expanded.buf && !memcmp(expanded.buf, L"Z:\\bin", 14));
    free_string(&expanded);

    row checks[] = {
        {abort_walk, 0, L"A", raw, 0, NULL, 0}, {NULL, TYPED, L"A", raw + 9, DWORD_CHECK, NULL, 0}, {0}};
    const WCHAR *h = (const WCHAR *)root;
    CHECK(query_ex(HANDLE_PATH, h, checks, &s, NULL) == ABORTED);
    checks[0].routine = (query_routine)(uintptr_t)1;
    CHECK(query_ex(HANDLE_PATH, h, checks, NULL, NULL) == BAD);
    checks[0].routine = (query_routine)(void *)raw;
    CHECK(query_ex(HANDLE_PATH, h, checks, NULL, NULL) == BAD);
    checks[0] = (row){NULL, TYPED, L"A", raw + 9, REG_SZ << 24, NULL, 0};
    CHECK(query_ex(HANDLE_PATH, h, checks, NULL, NULL) == MISMATCH);
    checks[0].flags = DIRECT;
    CHECK(query(HANDLE_PATH, h, checks, NULL, NULL) == BAD);
    checks[0].flags = TYPED | 0x40u;
    CHECK(query(HANDLE_PATH, h, checks, NULL, NULL) == REJECTED);
    checks[0] = (row){NULL, TYPED | REQUIRED, L"NoValue", raw + 9, DWORD_CHECK, NULL, 0};
    CHECK(query(HANDLE_PATH, h, checks, NULL, NULL) == MISSING);
    CHECK(read32(raw + 9) == 0x55555555);
    SetLastError(0x2345);
    CHECK(!query_ex(HANDLE_PATH, h, checks + 1, NULL, NULL));
    CHECK(read32(raw + 9) == 7 && GetLastError() == 0x2345 && raw[13] == 0x55);
    CHECK(!remove_key(root, L"Child") && !close(root));
    CHECK(!remove_key(HKEY_CURRENT_USER, path));
    puts("PASS ntdll_registry_table");
    return 0;
}
