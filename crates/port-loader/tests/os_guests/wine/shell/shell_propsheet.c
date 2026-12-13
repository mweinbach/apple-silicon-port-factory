#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <shlobj.h>

/* Exercise the full path through guest IClassFactory, IShellExtInit,
 * IShellPropSheetExt, a native page relay, and a guest recipient. */
static const GUID clsid = {0x8118c813, 0x8c80, 0x4db3, {0x8d, 0xea, 0x00, 0x07, 1, 2, 3, 4}};
static const WCHAR clsid_name[] = L"{8118C813-8C80-4DB3-8DEA-000701020304}";
static const IID iid_factory = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID iid_unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID iid_pages = {0x214e9, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID iid_init = {0x214e8, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const LPARAM magic = 0x1234fedcba987654LL;

typedef struct {
    IShellPropSheetExt pages;
    IShellExtInit initializer;
    ULONG refs;
    UINT index;
} Handler;
static Handler handlers[8];
static ULONG factory_refs = 1;
static UINT created, initialized, released, calls, invalid, reject_first;
static HKEY root;
static IDataObject *expected_data;
static HPSXA destroy_later;
static void(WINAPI *destroy_array)(HPSXA);
static LPFNADDPROPSHEETPAGE late_callback;
static LPARAM late_token;

static HRESULT WINAPI pages_query(IShellPropSheetExt *self, REFIID iid, void **out) {
    Handler *obj = CONTAINING_RECORD(self, Handler, pages);
    *out = NULL;
    if (!memcmp(iid, &iid_pages, sizeof(*iid)) || !memcmp(iid, &iid_unknown, sizeof(*iid)))
        *out = self;
    else if (!memcmp(iid, &iid_init, sizeof(*iid)))
        *out = &obj->initializer;
    if (!*out)
        return E_NOINTERFACE;
    obj->refs++;
    return S_OK;
}
static ULONG WINAPI pages_addref(IShellPropSheetExt *self) {
    return ++CONTAINING_RECORD(self, Handler, pages)->refs;
}
static ULONG WINAPI pages_release(IShellPropSheetExt *self) {
    Handler *obj = CONTAINING_RECORD(self, Handler, pages);
    if (!--obj->refs)
        ++released;
    return obj->refs;
}
static BOOL WINAPI receive_page(HPROPSHEETPAGE page, LPARAM param) {
    uintptr_t id = (uintptr_t)page;
    if (param != magic || (id & ~0xffULL) != 0x123456780000ULL)
        ++invalid;
    ++calls;
    if (destroy_later) {
        HPSXA h = destroy_later;
        destroy_later = NULL;
        destroy_array(h);
    }
    return (id & 15) != 1;
}
static HRESULT propose(IShellPropSheetExt *self, LPFNADDPROPSHEETPAGE callback, LPARAM token, BOOL replace) {
    Handler *obj = CONTAINING_RECORD(self, Handler, pages);
    if (!obj->refs || !callback || !token) {
        ++invalid;
        return E_FAIL;
    }
    late_callback = callback;
    late_token = token;
    for (UINT i = 1; i <= 3; i++) {
        HPROPSHEETPAGE page = (HPROPSHEETPAGE)(uintptr_t)(0x123456780000ULL + obj->index * 16 + i);
        BOOL accepted = callback(page, token);
        if (!!accepted != (i == 2 || (i == 3 && !replace)) || !obj->refs)
            ++invalid;
    }
    return S_OK;
}
static HRESULT WINAPI pages_add(IShellPropSheetExt *self, LPFNADDPROPSHEETPAGE cb, LPARAM token) {
    return propose(self, cb, token, FALSE);
}
static HRESULT WINAPI pages_replace(IShellPropSheetExt *self, UINT page, LPFNADDPROPSHEETPAGE cb,
                                    LPARAM token) {
    if (page != 0xfedcba98u)
        ++invalid;
    return propose(self, cb, token, TRUE);
}
static IShellPropSheetExtVtbl pages_vt = {pages_query, pages_addref, pages_release, pages_add, pages_replace};

static HRESULT WINAPI init_query(IShellExtInit *self, REFIID iid, void **out) {
    return pages_query(&CONTAINING_RECORD(self, Handler, initializer)->pages, iid, out);
}
static ULONG WINAPI init_addref(IShellExtInit *self) {
    return pages_addref(&CONTAINING_RECORD(self, Handler, initializer)->pages);
}
static ULONG WINAPI init_release(IShellExtInit *self) {
    return pages_release(&CONTAINING_RECORD(self, Handler, initializer)->pages);
}
static HRESULT WINAPI initialize(IShellExtInit *self, PCIDLIST_ABSOLUTE folder, IDataObject *data,
                                 HKEY owner) {
    Handler *obj = CONTAINING_RECORD(self, Handler, initializer);
    if (folder || data != expected_data || owner != root || obj->refs < 2)
        ++invalid;
    ++initialized;
    if (reject_first) {
        reject_first = 0;
        return E_FAIL;
    }
    return S_OK;
}
static IShellExtInitVtbl init_vt = {init_query, init_addref, init_release, initialize};

static HRESULT WINAPI factory_query(IClassFactory *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &iid_factory, sizeof(*iid)) && memcmp(iid, &iid_unknown, sizeof(*iid)))
        return E_NOINTERFACE;
    *out = self;
    ++factory_refs;
    return S_OK;
}
static ULONG WINAPI factory_addref(IClassFactory *self) {
    (void)self;
    return ++factory_refs;
}
static ULONG WINAPI factory_release(IClassFactory *self) {
    (void)self;
    return --factory_refs;
}
static HRESULT WINAPI create(IClassFactory *self, IUnknown *outer, REFIID iid, void **out) {
    (void)self;
    *out = NULL;
    if (outer || memcmp(iid, &iid_pages, sizeof(*iid)) || created >= 8)
        return E_NOINTERFACE;
    Handler *obj = &handlers[created];
    obj->index = created++;
    obj->refs = 1;
    obj->pages.lpVtbl = &pages_vt;
    obj->initializer.lpVtbl = &init_vt;
    *out = &obj->pages;
    return S_OK;
}
static IClassFactoryVtbl factory_vt = {factory_query, factory_addref, factory_release, create, NULL};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(shell);
#define ORD(n) ((void *)GetProcAddress(shell, MAKEINTRESOURCEA(n)))
    UINT(WINAPI * add_pages)(HPSXA, LPFNADDPROPSHEETPAGE, LPARAM) = ORD(167);
    HPSXA(WINAPI * make)(HKEY, LPCWSTR, UINT) = ORD(168);
    destroy_array = ORD(169);
    UINT(WINAPI * replace_page)(HPSXA, UINT, LPFNADDPROPSHEETPAGE, LPARAM) = ORD(170);
    HPSXA(WINAPI * make_ex)(HKEY, LPCWSTR, UINT, IDataObject *) = ORD(194);
    CHECK(add_pages && make && destroy_array && replace_page && make_ex);
    CHECK((void *)make == (void *)GetProcAddress(shell, "SHCreatePropSheetExtArray"));
    CHECK(!GetProcAddress(shell, "SHCreatePropSheetExtArrayEx"));
    CHECK(SUCCEEDED(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED)));
    DWORD disposition = 0;
    const WCHAR test_name[] = L"PortFactory.ShellPropsheetProbe.8118C813";
    CHECK(!RegCreateKeyExW(HKEY_CURRENT_USER, test_name, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                           &root, &disposition) &&
          disposition == REG_CREATED_NEW_KEY);
    CHECK(!make(root, L"missing", 3) && !make(root, NULL, 0));
    HKEY directory, child;
    CHECK(!RegCreateKeyW(root, L"kind\\shellex\\PropertySheetHandlers", &directory));
    HPSXA empty = make(root, L"kind", 2);
    CHECK(empty && !add_pages(empty, receive_page, magic));
    destroy_array(empty);
    CHECK(!RegCreateKeyW(directory, clsid_name, &child) && !RegCloseKey(child));
    CHECK(!RegCreateKeyW(directory, L"alias", &child));
    CHECK(!RegSetValueExW(child, NULL, 0, REG_SZ, (const BYTE *)clsid_name, sizeof(clsid_name)));
    CHECK(!RegCloseKey(child));
    CHECK(!RegCreateKeyW(directory, L"ignored", &child) && !RegCloseKey(child));
    CHECK(!RegCloseKey(directory));

    IClassFactory factory = {&factory_vt};
    DWORD cookie = 0;
    CHECK(CoRegisterClassObject(&clsid, (IUnknown *)&factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
                                &cookie) == S_OK);
    HPSXA array = make(root, L"kind", 4);
    CHECK(array && created == 2 && initialized == 2 && released == 0 && !invalid);
    CHECK(add_pages(array, receive_page, magic) == 4 && calls == 6 && !invalid);
    CHECK(late_callback && !late_callback((HPROPSHEETPAGE)(uintptr_t)0x123456780002ULL, late_token));
    CHECK(replace_page(array, 0xfedcba98u, receive_page, magic) == 2 && calls == 10 && !invalid);
    destroy_array(array);
    CHECK(released == 2 && !add_pages(array, receive_page, magic));

    IDataObject marker = {0};
    expected_data = &marker;
    reject_first = 1;
    array = make_ex(root, L"kind", 1, expected_data);
    CHECK(array && created == 4 && initialized == 4 && released == 3 && !invalid);
    destroy_later = array;
    CHECK(add_pages(array, receive_page, magic) == 2 && calls == 13 && !invalid);
    CHECK(!destroy_later && released == 4 && !add_pages(array, receive_page, magic));
    CHECK(CoRevokeClassObject(cookie) == S_OK && factory_refs == 1);
    CHECK(!RegCloseKey(root));
    CHECK(!RegDeleteTreeW(HKEY_CURRENT_USER, test_name));
    CoUninitialize();
    puts("PASS shell_propsheet");
    return 0;
}
