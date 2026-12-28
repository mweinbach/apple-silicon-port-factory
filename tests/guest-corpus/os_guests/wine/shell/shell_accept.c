// A guest browser service and a disposable virtual Accepted Documents key.
// Register format names only. No browser, clipboard data or HTTP activity.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <exdisp.h>
#include <servprov.h>
#include <urlmon.h>
#include <stddef.h>
_Static_assert(sizeof(VARIANT) == 24, "Win64 variant");
_Static_assert(offsetof(IWebBrowserAppVtbl, PutProperty) == 34 * sizeof(void *), "put");
_Static_assert(offsetof(IWebBrowserAppVtbl, GetProperty) == 35 * sizeof(void *), "get");
static const GUID provider_iid = {0x6d5140c1, 0x7436, 0x11ce, {0x80, 0x34, 0, 0xaa, 0, 0x60, 9, 0xfa}};
static const GUID browser_iid = {0x0002df05, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID enum_iid = {0x103, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const WCHAR property[] = L"{D0FCA420-D3F5-11CF-B211-00AA004AE837}";
static const WCHAR key[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\\Accepted Documents";
static const WCHAR mime[] = L"application/x-port-accept-probe";
static ULONG refs = 1;
static unsigned requests, stores;
static IEnumFORMATETC *cached;
static BOOL reject;
static IWebBrowserApp browser;
typedef HRESULT(WINAPI *Register)(IBindCtx *, IUnknown *);

static HRESULT WINAPI qi(IServiceProvider *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &provider_iid, sizeof(GUID)))
        return E_NOINTERFACE;
    *out = self;
    refs++;
    return S_OK;
}
static ULONG WINAPI service_add(IServiceProvider *self) {
    (void)self;
    return ++refs;
}
static ULONG WINAPI service_release(IServiceProvider *self) {
    (void)self;
    return --refs;
}
static HRESULT WINAPI service_query(IServiceProvider *self, REFGUID sid, REFIID iid, void **out) {
    (void)self;
    *out = NULL;
    if (memcmp(sid, &browser_iid, sizeof(GUID)) || memcmp(iid, &browser_iid, sizeof(GUID)))
        return E_NOINTERFACE;
    *out = &browser;
    refs++;
    return S_OK;
}
static ULONG WINAPI browser_add(IWebBrowserApp *self) {
    (void)self;
    return ++refs;
}
static ULONG WINAPI browser_release(IWebBrowserApp *self) {
    (void)self;
    return --refs;
}
static HRESULT WINAPI prop_get(IWebBrowserApp *self, BSTR keyname, VARIANT *value) {
    if (self != &browser || wcscmp(keyname, property))
        return E_INVALIDARG;
    requests++;
    if (reject)
        return E_ACCESSDENIED;
    if (!cached) {
        V_VT(value) = VT_EMPTY;
        return S_OK;
    }
    V_VT(value) = VT_UNKNOWN;
    V_UNKNOWN(value) = (IUnknown *)cached;
    IEnumFORMATETC_AddRef(cached);
    return S_OK;
}
static HRESULT WINAPI prop_put(IWebBrowserApp *self, BSTR keyname, VARIANT value) {
    if (self != &browser || wcscmp(keyname, property) || cached || V_VT(&value) != VT_UNKNOWN ||
        !V_UNKNOWN(&value))
        return E_INVALIDARG;
    stores++;
    return IUnknown_QueryInterface(V_UNKNOWN(&value), &enum_iid, (void **)&cached);
}
static IServiceProviderVtbl service_table = {qi, service_add, service_release, service_query};
static IWebBrowserAppVtbl browser_table = {
    .AddRef = browser_add, .Release = browser_release, .GetProperty = prop_get, .PutProperty = prop_put};

static int verify(HKEY owned) {
    HMODULE sh = LoadLibraryA("shlwapi.dll"), ole = LoadLibraryA("ole32.dll"),
            ui = LoadLibraryA("user32.dll");
    CHECK(sh && ole && ui);
    Register reg = (void *)GetProcAddress(sh, MAKEINTRESOURCEA(13));
    __typeof__(&CreateBindCtx) bind = (void *)GetProcAddress(ole, "CreateBindCtx");
    __typeof__(&RegisterClipboardFormatW) format = (void *)GetProcAddress(ui, "RegisterClipboardFormatW");
    CHECK(reg && bind && format && !GetProcAddress(sh, "RegisterDefaultAcceptHeaders") &&
          !GetProcAddress(sh, "#13"));
    IServiceProvider service = {&service_table};
    browser.lpVtbl = &browser_table;
    CHECK(reg(NULL, (IUnknown *)&service) == E_INVALIDARG);
    IBindCtx *ctx = NULL;
    CHECK(bind(0, &ctx) == S_OK && ctx);
    reject = TRUE;
    CHECK(reg(ctx, (IUnknown *)&service) == E_ACCESSDENIED && refs == 1);
    reject = FALSE;
    CHECK(reg(ctx, (IUnknown *)&service) == E_FAIL && refs == 1 && !stores);
    CHECK(!RegSetValueExW(owned, L"isolated", 0, REG_SZ, (const BYTE *)mime, sizeof(mime)));
    IUnknown *saved[2] = {0};
    for (int i = 0; i < 2; i++) {
        CHECK(reg(ctx, (IUnknown *)&service) == S_OK && refs == 1);
        CHECK(cached && stores == 1);
        CHECK(IBindCtx_GetObjectParam(ctx, L"_EnumFORMATETC_", &saved[i]) == S_OK && saved[i]);
        CHECK((void *)saved[i] != (void *)cached);
        CHECK(IBindCtx_RevokeObjectParam(ctx, L"_EnumFORMATETC_") == S_OK);
        if (!i)
            CHECK(!RegDeleteValueW(owned, L"isolated"));
    }
    CHECK(IBindCtx_Release(ctx) == 0);
    CHECK(saved[0] != saved[1] && requests == 4 && stores == 1);
    CHECK(IEnumFORMATETC_Release(cached) == 0);
    cached = NULL;
    for (int i = 0; i < 2; i++) {
        IEnumFORMATETC *entry = (IEnumFORMATETC *)saved[i];
        FORMATETC item = {0};
        ULONG n = 0;
        CHECK(IEnumFORMATETC_Next(entry, 1, &item, &n) == S_OK && n == 1);
        CHECK(item.cfFormat == format(mime) && !item.ptd && item.dwAspect == DVASPECT_CONTENT);
        CHECK(item.lindex == 4 && item.tymed == 0xffffffffu);
        CHECK(IEnumFORMATETC_Next(entry, 1, &item, &n) == S_FALSE && n == 0);
        CHECK(IEnumFORMATETC_Release(entry) == 0);
    }
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HKEY owned = NULL;
    DWORD disposition = 0;
    CHECK(!RegCreateKeyExW(HKEY_LOCAL_MACHINE, key, 0, NULL, REG_OPTION_VOLATILE,
                           KEY_QUERY_VALUE | KEY_SET_VALUE, NULL, &owned, &disposition));
    if (disposition != REG_CREATED_NEW_KEY) {
        RegCloseKey(owned);
        fprintf(stderr, "Refusing to edit existing Accepted Documents fixture\n");
        return 1;
    }
    int result = verify(owned);
    CHECK(!RegCloseKey(owned));
    CHECK(!RegDeleteKeyW(HKEY_LOCAL_MACHINE, key));
    if (!result)
        puts("PASS shell_accept");
    return result;
}
