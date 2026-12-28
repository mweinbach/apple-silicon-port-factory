// Shell context-menu helpers, folder fallbacks and IWebBrowser2 dispatch.
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#define SLOT(n, type) ((type)(void *)GetProcAddress(shell, MAKEINTRESOURCEA(n)))
typedef BOOL (WINAPI *simple_fn)(void *, HWND, LPCSTR, UINT);
typedef HRESULT (WINAPI *single_fn)(HWND, void *, void *, DWORD, LPCSTR);
typedef HRESULT (WINAPI *many_fn)(HWND, void *, void *, DWORD, LPCSTR *, UINT);
typedef HRESULT (WINAPI *forward_fn)(void *, UINT, WPARAM, LPARAM, LRESULT *, BOOL);
typedef HRESULT (WINAPI *show_fn)(void *, const GUID *, BOOL);
typedef HRESULT (WINAPI *display_fn)(void *, const void *, UINT, STRRET *, DWORD);
typedef HRESULT (WINAPI *parse_fn)(void *, HWND, void *, LPWSTR, ULONG *, void **, ULONG *);
typedef HRESULT (WINAPI *compare_fn)(void *, LPARAM, const void *, const void *);
typedef BOOL (WINAPI *append_fn)(HMENU, UINT, UINT_PTR, LPCWSTR);
typedef BOOL (WINAPI *set_default_fn)(HMENU, UINT, UINT);
typedef BOOL (WINAPI *is_menu_fn)(HMENU);
typedef void (WINAPI *pretty_fn)(LPWSTR, LPCWSTR);
typedef BOOL (WINAPI *description_fn)(LPCWSTR, LPCWSTR, LPCWSTR, LPWSTR, UINT *);
static append_fn add_item;
static set_default_fn select_default;

struct object {
    void **table;
    ULONG refs;
    UINT flags, calls, masks, folder_calls;
    BOOL modern;
    HMENU handle;
    LPARAM param;
};
static HRESULT WINAPI query(struct object *self, const GUID *iid, void **out) {
    *out = NULL;
    switch (iid->Data1) {
        case 0x000214f4: case 0x6d5140c1: break;
        case 0xbcfce0a0: case 0x93f2f68c:
            if (self->modern) break;
            return E_NOINTERFACE;
        default: return E_NOINTERFACE;
    }
    *out = self;
    ++self->refs;
    return S_OK;
}
static ULONG WINAPI retain(struct object *self) { return ++self->refs; }
static ULONG WINAPI drop_ref(struct object *self) { return --self->refs; }
static HRESULT WINAPI menu(struct object *self, HMENU popup, UINT pos, UINT first, UINT last, UINT flags) {
    self->flags = flags;
    self->handle = popup;
    if (pos || first != 1 || last != 0x7fff) return E_INVALIDARG;
    if (!add_item(popup, 0, 9, L"Action") || !select_default(popup, 9, FALSE)) return E_FAIL;
    return 9;
}
static HRESULT WINAPI invoke(struct object *self, const CMINVOKECOMMANDINFOEX *info) {
    ++self->calls;
    if (info->cbSize != sizeof(*info) || info->nShow != SW_SHOWNORMAL) return E_INVALIDARG;
    self->masks = info->fMask;
    if (IS_INTRESOURCE(info->lpVerb)) return (uintptr_t)info->lpVerb == 8 ? S_OK : E_INVALIDARG;
    if (!(info->fMask & CMIC_MASK_UNICODE) || !info->lpVerbW) return E_INVALIDARG;
    if (!wcscmp(info->lpVerbW, L"open")) return S_OK;
    if (!wcscmp(info->lpVerbW, L"cancel")) return HRESULT_FROM_WIN32(ERROR_CANCELLED);
    return E_FAIL;
}
static HRESULT WINAPI legacy(struct object *self, UINT msg, WPARAM w, LPARAM l) {
    self->param = l;
    return (msg == WM_MENUCHAR && w == 0x112233445566ULL) ? S_OK : E_INVALIDARG;
}
static HRESULT WINAPI modern(struct object *self, UINT msg, WPARAM w, LPARAM l, LRESULT *out) {
    if (out) *out = 0x123456788765LL;
    return legacy(self, msg, w, l);
}
static HRESULT WINAPI service(struct object *self, const GUID *sid, const GUID *iid, void **out) {
    if (sid->Data1 != 0x0002df05 || iid->Data1 != 0xd30c1661) return E_NOINTERFACE;
    *out = self;
    ++self->refs;
    return S_OK;
}
static HRESULT WINAPI show_bar(struct object *self, VARIANT *clsid, VARIANT *show, VARIANT *size) {
    ++self->calls;
    if (V_VT(clsid) != VT_BSTR || V_VT(show) != VT_BOOL || V_VT(size) != VT_EMPTY)
        return E_INVALIDARG;
    if (wcscmp(V_BSTR(clsid), L"{11223344-5566-7788-99AA-BBCCDDEEFF00}")) return E_FAIL;
    return V_BOOL(show) == VARIANT_TRUE ? S_OK : S_FALSE;
}
static HRESULT WINAPI display(struct object *self, const void *id, UINT flags, STRRET *out) {
    static const UINT expected[] = {0x5001,0x4001,1,0x8001,1,0};
    UINT i = self->folder_calls++;
    if (id || i >= 6 || expected[i] != flags) return E_UNEXPECTED;
    if (flags) return E_FAIL;
    out->uType = STRRET_CSTR;
    memcpy(out->cStr, "Item", 5);
    return S_OK;
}
static HRESULT WINAPI parse(struct object *self, HWND hwnd, void *ctx, LPWSTR name,
                            ULONG *eaten, void **out, ULONG *attrs) {
    if (hwnd || ctx || wcscmp(name, L"Item") || !eaten || !attrs || !out || *out)
        return E_INVALIDARG;
    *eaten = 4;
    *attrs &= 0xf;
    *out = self;
    return S_OK;
}
static HRESULT WINAPI compare(struct object *self, LPARAM l, const void *a, const void *b) {
    self->param = l;
    return a == b ? 0xffff : E_INVALIDARG;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shlwapi.dll"), user = LoadLibraryW(L"user32.dll");
    CHECK(shell && user);
    add_item = (append_fn)(void *)GetProcAddress(user, "AppendMenuW");
    select_default = (set_default_fn)(void *)GetProcAddress(user, "SetMenuDefaultItem");
    is_menu_fn is_menu = (is_menu_fn)(void *)GetProcAddress(user, "IsMenu");
    simple_fn simple = SLOT(207, simple_fn);
    single_fn single = SLOT(540, single_fn);
    many_fn many = SLOT(541, many_fn);
    forward_fn forward = SLOT(545, forward_fn);
    show_fn show = SLOT(539, show_fn);
    display_fn get_name = SLOT(316, display_fn);
    parse_fn parse_name = SLOT(317, parse_fn);
    compare_fn compare_ids = SLOT(551, compare_fn);
    CHECK(add_item && select_default && is_menu && simple && single && many && forward);
    CHECK(show && get_name && parse_name && compare_ids);
    CHECK(!GetProcAddress(shell, "#545") && !GetProcAddress(shell, "IContextMenu_Invoke"));
    void *table[56] = {query, retain, drop_ref, menu, invoke, NULL, legacy, modern};
    struct object item = {.table = table, .refs = 1};
    CHECK(simple(&item, NULL, NULL, 0x40) && item.flags == 0x41);
    CHECK(item.calls == 1 && !is_menu(item.handle));
    CHECK(single(NULL, NULL, &item, 0x20, "open") == S_OK && item.calls == 2);
    CHECK((item.masks & (CMIC_MASK_UNICODE | CMIC_MASK_FLAG_NO_UI | 0x20)) == 0x4420);
    LPCSTR alternatives[] = {"bad", "cancel", "open"};
    CHECK(many(NULL, NULL, &item, 0, alternatives, 3) == HRESULT_FROM_WIN32(ERROR_CANCELLED));
    CHECK(item.calls == 4 && !is_menu(item.handle));
    LRESULT result = 17;
    CHECK(forward(&item, WM_MENUCHAR, 0x112233445566ULL, -1, &result, FALSE) == E_NOINTERFACE);
    CHECK(result == 17);
    CHECK(forward(&item, WM_MENUCHAR, 0x112233445566ULL, -1, &result, TRUE) == S_FALSE);
    CHECK(result == 0 && item.param == -1 && item.refs == 1);
    item.modern = TRUE;
    CHECK(forward(&item, WM_MENUCHAR, 0x112233445566ULL, -2, &result, FALSE) == S_OK);
    CHECK(result == 0x123456788765LL && item.param == -2 && item.refs == 1);
    table[3] = service;
    table[55] = show_bar;
    GUID id = {0x11223344, 0x5566, 0x7788, {0x99,0xaa,0xbb,0xcc,0xdd,0xee,0xff,0}};
    CHECK(show(&item, &id, 9) == S_OK && item.calls == 5 && item.refs == 1);
    CHECK(show(&item, &id, 0) == S_FALSE && item.calls == 6 && item.refs == 1);
    table[3] = parse;
    table[7] = compare;
    table[11] = display;
    STRRET ret;
    CHECK(get_name(&item, NULL, 0x5001, &ret, 0) == S_OK && item.folder_calls == 6);
    CHECK(ret.uType == STRRET_CSTR && !strcmp(ret.cStr, "Item"));
    WCHAR name[] = L"Item";
    void *parsed = name;
    CHECK(parse_name(&item, NULL, NULL, name, NULL, &parsed, NULL) == S_OK && parsed == &item);
    CHECK(compare_ids(&item, 0x112233445566LL, parsed, parsed) == 65535);
    CHECK(item.param == 0x112233445566LL && item.refs == 1);
    item.modern = FALSE;
    CHECK(compare_ids(&item, 0x10001, parsed, parsed) == 65535 && item.param == 1);
    pretty_fn pretty = SLOT(492, pretty_fn);
    description_fn description = SLOT(348, description_fn);
    CHECK(pretty && description);
    WCHAR title[] = L"Example Viewer   Application";
    pretty(title, L"Missing\0application\0");
    CHECK(!wcscmp(title, L"Example Viewer"));
    UINT len = 12;
    CHECK(!description(L"C:\\MissingShellDesc78ad8765.txt", NULL, NULL, title, &len));
    CHECK(len == 12 && !wcscmp(title, L"Example Viewer"));
    puts("PASS light_context");
    return 0;
}
