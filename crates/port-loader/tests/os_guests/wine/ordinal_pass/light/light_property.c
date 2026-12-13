// Shell property bags, typed values, guest property callbacks and ownership.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <oaidl.h>
#define SLOT(n, type) ((type)(void *)GetProcAddress(shell, MAKEINTRESOURCEA(n)))

typedef HRESULT (WINAPI *create_fn)(DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *read_fn)(void *, LPCWSTR, void *);
typedef HRESULT (WINAPI *write_ptr_fn)(void *, LPCWSTR, const void *);
typedef HRESULT (WINAPI *write_fn)(void *, LPCWSTR, DWORD);
typedef HRESULT (WINAPI *text_fn)(void *, LPCWSTR, LPWSTR, INT);
typedef HRESULT (WINAPI *delete_fn)(void *, LPCWSTR);
typedef HRESULT (WINAPI *typed_fn)(void *, LPCWSTR, VARIANT *, VARTYPE);
typedef HRESULT (WINAPI *query_fn)(void *, LONG, const GUID *, void **);
typedef INT (WINAPI *screen_fn)(LPWSTR, INT, DWORD);
typedef void (WINAPI *free_fn)(BSTR);

static const GUID iid_bag = {0x55272a00, 0x42cb, 0x11ce, {0x81,0x35,0x00,0xaa,0x00,0x4b,0xb8,0x51}};
struct probe { void **table; ULONG refs, reads, writes; };
static HRESULT WINAPI qi(struct probe *self, const GUID *iid, void **out) {
    *out = NULL;
    if (iid->Data1 != 0x6d5140c1) return E_NOINTERFACE;
    ++self->refs;
    *out = self;
    return S_OK;
}
static ULONG WINAPI retain(struct probe *self) { return ++self->refs; }
static ULONG WINAPI release(struct probe *self) { return --self->refs; }
static HRESULT WINAPI service(struct probe *self, const GUID *sid, const GUID *iid, void **out) {
    if (sid->Data1 != 0x4c96be40 || iid->Data1 != 0xdfbc7e30) return E_NOINTERFACE;
    *out = self;
    ++self->refs;
    return S_OK;
}
static HRESULT WINAPI property(struct probe *self, DWORD flags, const GUID *iid, void **out) {
    if (flags != 0x15 || memcmp(iid, &iid_bag, sizeof(iid_bag))) return E_INVALIDARG;
    *out = self;
    ++self->refs;
    return S_OK;
}
static HRESULT WINAPI write_prop(struct probe *self, LPCWSTR name, VARIANT *v) {
    static const LPCWSTR fields[] = {L"r.left", L"r.top", L"r.right", L"r.bottom", L"r.right"};
    ULONG i = self->writes++;
    if (i >= 5 || wcscmp(name, fields[i])) return E_INVALIDARG;
    if (i == 4) return V_VT(v) == VT_EMPTY ? S_OK : E_INVALIDARG;
    if (V_VT(v) != VT_I4 || V_I4(v) != (LONG)i + 1) return E_INVALIDARG;
    return i == 3 ? E_FAIL : S_OK;
}
static HRESULT WINAPI read_prop(struct probe *self, LPCWSTR name, VARIANT *v, void *err) {
    ++self->reads;
    if (err || wcscmp(name, L"Short") || V_VT(v) != VT_UI2) return E_INVALIDARG;
    V_UI2(v) = 0xff80;
    return S_OK;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    HMODULE automation = LoadLibraryW(L"oleaut32.dll");
    CHECK(shell && automation);
    create_fn create = SLOT(477, create_fn);
    typed_fn typed = SLOT(493, typed_fn);
    text_fn text = SLOT(494, text_fn);
    write_ptr_fn set_text = SLOT(495, write_ptr_fn);
    write_fn set_bool = SLOT(499, write_fn);
    read_fn get_guid = SLOT(505, read_fn);
    write_ptr_fn set_guid = SLOT(506, write_ptr_fn);
    read_fn get_number = SLOT(507, read_fn);
    write_fn set_number = SLOT(508, write_fn);
    read_fn get_bstr = SLOT(520, read_fn);
    read_fn get_rect = SLOT(523, read_fn);
    write_ptr_fn set_rect = SLOT(524, write_ptr_fn);
    read_fn get_short = SLOT(527, read_fn);
    screen_fn screen = SLOT(533, screen_fn);
    delete_fn erase = SLOT(535, delete_fn);
    query_fn query = SLOT(536, query_fn);
    free_fn free_text = (free_fn)(void *)GetProcAddress(automation, "SysFreeString");
    CHECK(create && typed && text && set_text && set_bool && get_guid && set_guid);
    CHECK(get_number && set_number && get_bstr && get_rect && set_rect && get_short);
    CHECK(screen && erase && query && free_text);
    CHECK(!GetProcAddress(shell, "SHCreatePropertyBagOnMemory") && !GetProcAddress(shell, "#477"));
    CHECK(!GetProcAddress(shell, "SHPropertyBag_ReadDWORD") && !GetProcAddress(shell, "#507"));
    IPropertyBag *bag = NULL;
    CHECK(create(0, &iid_bag, (void **)&bag) == S_OK && bag);
    DWORD number = 0xdeadbeef;
    CHECK(get_number(bag, L"A", &number) == E_FAIL && number == 0xdeadbeef);
    CHECK(set_number(bag, L"A", 0x80001234) == S_OK);
    CHECK(get_number(bag, L"a", &number) == S_OK && number == 0x80001234);
    CHECK(set_bool(bag, L"A", 42) == S_OK);
    VARIANT v;
    CHECK(typed(bag, L"A", &v, VT_EMPTY) == S_OK);
    CHECK(V_VT(&v) == VT_BOOL && V_BOOL(&v) == VARIANT_TRUE);
    CHECK(erase(bag, L"A") == S_OK);
    CHECK(typed(bag, L"A", &v, VT_I4) == E_FAIL && V_VT(&v) == VT_EMPTY);
    RECT input = {1,2,3,4}, output = {0};
    CHECK(set_rect(bag, L"r", &input) == S_OK);
    CHECK(get_rect(bag, L"R", &output) == S_OK && !memcmp(&input, &output, sizeof(input)));
    GUID id;
    CHECK(set_guid(bag, L"guid", &iid_bag) == S_OK);
    CHECK(get_guid(bag, L"guid", &id) == S_OK && !memcmp(&id, &iid_bag, sizeof(id)));
    CHECK(set_text(bag, L"text", L"abcdef") == S_OK);
    WCHAR dst[32] = {1,2,3,4,5};
    CHECK(text(bag, L"text", dst, 4) == S_OK && !wcscmp(dst, L"abc") && dst[4] == 5);
    BSTR saved = NULL;
    CHECK(get_bstr(bag, L"text", &saved) == S_OK && saved);
    CHECK(IPropertyBag_Release(bag) == 0);
    CHECK(!wcscmp(saved, L"abcdef"));
    free_text(saved);
    CHECK(!screen(dst, 32, 1) && dst[0] == L'a');
    CHECK(screen(dst, 32, 0) > 0);

    void *table[20] = {(void *)qi, (void *)retain, (void *)release, (void *)read_prop, (void *)write_prop};
    struct probe p = {table, 1, 0, 0};
    SHORT n = 0;
    CHECK(get_short(&p, L"Short", &n) == S_OK && n == -128 && p.reads == 1);
    CHECK(set_rect(&p, L"r", &input) == S_OK && p.writes == 5);
    table[3] = (void *)service;
    table[19] = (void *)property;
    void *result = NULL;
    CHECK(query(&p, 0x15, &iid_bag, &result) == S_OK && result == &p && p.refs == 2);
    CHECK(release(&p) == 1);
    puts("PASS light_property");
    return 0;
}
