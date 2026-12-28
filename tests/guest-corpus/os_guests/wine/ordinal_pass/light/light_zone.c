// Guest callbacks verify the nine Win64 arguments to ProcessUrlAction.
#undef _WIN32_WINNT
#include "check.h"
#define SLOT(n, type) ((type)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(n)))

typedef HRESULT (WINAPI *zone_fn)(LPCWSTR, BYTE *, DWORD, BYTE *, DWORD, DWORD, DWORD, void *);
typedef HRESULT (WINAPI *cache_fn)(LPCSTR, BYTE *, DWORD, BYTE *, DWORD, DWORD, DWORD, void *, void *);
typedef HRESULT (WINAPI *host_fn)(void *, LPCWSTR, DWORD);
typedef HRESULT (WINAPI *query_fn)(const GUID *, UINT, DWORD *);
typedef HRESULT (WINAPI *filter_fn)(void *, INT, const GUID *, UINT, DWORD *, void *);

struct manager { void **vtable; UINT refs, calls, sites; };
static HRESULT WINAPI query(struct manager *m, const GUID *iid, void **out) {
    *out = NULL;
    if (iid->Data1 != 0x79eac9ee) return E_NOINTERFACE;
    *out = m;
    m->refs++;
    return S_OK;
}
static ULONG WINAPI retain(struct manager *m) { return ++m->refs; }
static ULONG WINAPI release(struct manager *m) { return --m->refs; }
static HRESULT WINAPI site(struct manager *m, void *s) {
    if (s && s != m) return E_INVALIDARG;
    m->sites |= s ? 1u : 2u;
    return S_OK;
}
static HRESULT WINAPI process(struct manager *m, LPCWSTR url, DWORD action, BYTE *policy,
                              DWORD bytes, BYTE *context, DWORD length, DWORD flags, DWORD reserved) {
    if (!policy || bytes != 4 || !context || reserved || wcscmp(url, L"https://example.invalid/"))
        return E_INVALIDARG;
    DWORD value = 0;
    if (action == 0x4422 && flags == 0x102 && length == 2 &&
        context[0] == 0x35 && context[1] == 0x82 && m->sites == 1 && m->refs == 2) {
        value = 0x12345678;
        m->calls |= 1;
    } else if (action == 0x5500 && !flags && length == 4 && m->refs == 1) {
        DWORD initial = 1;
        memcpy(&initial, context, 4);
        if (initial) return E_INVALIDARG;
        m->calls |= 2;
    } else {
        return E_INVALIDARG;
    }
    memcpy(policy, &value, 4);
    return S_OK;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"shlwapi.dll");
    CHECK(lib);
    zone_fn zone = SLOT(231, zone_fn);
    cache_fn cache = SLOT(232, cache_fn);
    host_fn host = SLOT(234, host_fn);
    query_fn classify = SLOT(202, query_fn);
    filter_fn filter = SLOT(200, filter_fn);
    CHECK(zone && cache && host && classify && filter);
    CHECK(!GetProcAddress(lib, "ZoneCheckUrlExW") && !GetProcAddress(lib, "#231"));
    BYTE buf[6] = {0x55, 1, 2, 3, 4, 0x66};
    BYTE context[2] = {0x35, 0x82};
    BYTE *p = buf + 1;
    CHECK(zone(NULL, p, 4, NULL, 0, 0x1401, 0, NULL) == E_INVALIDARG);
    CHECK(p[0] == 1 && p[3] == 4);
    CHECK(zone(L"https://example.invalid/", p, 4, NULL, 0, 0x1401, 0, NULL) == S_FALSE);
    CHECK(p[0] == 3 && !p[1] && !p[2] && !p[3]);
    void *vtable[8] = {(void *)query, (void *)retain, (void *)release, (void *)site,
                       NULL, NULL, NULL, (void *)process};
    struct manager m = {vtable, 1, 0, 0};
    CHECK(cache("https://example.invalid/", p, 4, context, 2, 0x4422, 0x102, &m, &m) == S_OK);
    CHECK(m.refs == 1 && m.sites == 3 && m.calls == 1);
    CHECK(buf[0] == 0x55 && buf[5] == 0x66);
    CHECK(p[0] == 0x78 && p[1] == 0x56 && p[2] == 0x34 && p[3] == 0x12);
    CHECK(host(&m, L"https://example.invalid/", 0x5500) == S_OK && m.calls == 3);
    DWORD cmds[] = {12, 0xaaaa, 22, 0xbbbb};
    CHECK(classify(NULL, 1, cmds) == 1 && classify(NULL, 2, cmds) == 3);
    CHECK(filter(NULL, 0, NULL, 2, cmds, NULL) == (HRESULT)0x80040100);
    CHECK(cmds[1] == 0xaaaa && cmds[3] == 0xbbbb);
    puts("PASS light_zone");
    return 0;
}
