// Input hints through actual SDK COM vtables. HWND_MESSAGE avoids a native window.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <msctf.h>
#include <inputscope.h>

#define BIND(module, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)

int main(void) {
    HMODULE m = LoadLibraryW(L"msctf.dll"), u = LoadLibraryW(L"user32.dll");
    HMODULE a = LoadLibraryW(L"oleaut32.dll"), o = LoadLibraryW(L"ole32.dll");
    CHECK(m && u && a && o);
    BIND(m, HRESULT, TF_CreateThreadMgr, ITfThreadMgr **);
    BIND(m, HRESULT, SetInputScopeXML, HWND, WCHAR *);
    BIND(m, HRESULT, SetInputScope, HWND, InputScope);
    BIND(u, HWND, CreateWindowExW, DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE,
         void *);
    BIND(u, BOOL, DestroyWindow, HWND);
    BIND(a, void, SysFreeString, BSTR);
    BIND(o, void, CoTaskMemFree, void *);
    const GUID propid = {0x1713dd5a, 0x68e7, 0x4a5b, {0x9a, 0xf6, 0x59, 0x2a, 0x59, 0x5c, 0x77, 0x8d}};
    const GUID iid = {0xfde1eaee, 0x6924, 0x4cdf, {0x91, 0xe7, 0xda, 0x38, 0xcf, 0xf5, 0x55, 0x9d}};
    ITfThreadMgr *manager = NULL;
    ITfDocumentMgr *doc = NULL, *prev = NULL;
    ITfContext *ctx = NULL;
    ITfReadOnlyProperty *prop = NULL;
    ITfInputScope *scope = NULL;
    TfClientId client = 0;
    TfEditCookie cookie = 0;
    HWND hwnd = CreateWindowExW(0, L"Static", NULL, 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(hwnd && TF_CreateThreadMgr(&manager) == S_OK && manager);
    CHECK(ITfThreadMgr_Activate(manager, &client) == S_OK);
    CHECK(ITfThreadMgr_CreateDocumentMgr(manager, &doc) == S_OK);
    CHECK(ITfDocumentMgr_CreateContext(doc, client, 0, NULL, &ctx, &cookie) == S_OK);
    CHECK(ITfDocumentMgr_Push(doc, ctx) == S_OK);
    CHECK(ITfThreadMgr_AssociateFocus(manager, hwnd, doc, &prev) == S_OK && !prev);
    CHECK(ITfContext_GetAppProperty(ctx, &propid, &prop) == S_OK && prop);
    VARIANT v;
    WCHAR xml[] = L"<inputscope>\x8a9e</inputscope>";
    CHECK(SetInputScopeXML(hwnd, xml) == S_OK);
    xml[1] = '?';
    CHECK(SetInputScopeXML(hwnd, NULL) == E_INVALIDARG);
    CHECK(ITfReadOnlyProperty_GetValue(prop, cookie, NULL, &v) == S_OK && V_VT(&v) == VT_UNKNOWN);
    CHECK(IUnknown_QueryInterface(V_UNKNOWN(&v), &iid, (void **)&scope) == S_OK);
    IUnknown_Release(V_UNKNOWN(&v));
    // Track the property in the application namespace, then clear the
    // association before advancing the snapshot enumerator.
    const GUID *tracked_keys[] = {&propid};
    ITfReadOnlyProperty *tracked = NULL;
    CHECK(ITfContext_TrackProperties(ctx, NULL, 0, tracked_keys, 1, &tracked) == S_OK);
    IEnumTfRanges *ranges = NULL;
    CHECK(ITfReadOnlyProperty_EnumRanges(tracked, cookie, &ranges, NULL) == S_OK);
    ITfRange *range = NULL;
    CHECK(IEnumTfRanges_Next(ranges, 1, &range, NULL) == S_OK && range);
    IEnumTfRanges_Release(ranges);
    CHECK(ITfReadOnlyProperty_GetValue(tracked, cookie, range, &v) == S_OK && V_VT(&v) == VT_UNKNOWN);
    ITfRange_Release(range);
    IEnumTfPropertyValue *values = (IEnumTfPropertyValue *)V_UNKNOWN(&v);
    CHECK(SetInputScope(hwnd, IS_DEFAULT) == S_OK);
    TF_PROPERTYVAL row;
    CHECK(IEnumTfPropertyValue_Next(values, 1, &row, NULL) == S_OK);
    CHECK(!memcmp(&row.guidId, &propid, sizeof(GUID)) && V_VT(&row.varValue) == VT_UNKNOWN);
    IEnumTfPropertyValue_Release(values);
    ITfInputScope *snapshot = NULL;
    CHECK(IUnknown_QueryInterface(V_UNKNOWN(&row.varValue), &iid, (void **)&snapshot) == S_OK);
    IUnknown_Release(V_UNKNOWN(&row.varValue));
    BSTR captured = NULL;
    CHECK(ITfInputScope_GetXML(snapshot, &captured) == S_OK &&
          !wcscmp(captured, L"<inputscope>\x8a9e</inputscope>"));
    SysFreeString(captured);
    ITfInputScope_Release(snapshot);
    CHECK(ITfReadOnlyProperty_EnumRanges(tracked, cookie, &ranges, NULL) == S_OK);
    range = NULL;
    CHECK(IEnumTfRanges_Next(ranges, 1, &range, NULL) == S_FALSE && !range);
    IEnumTfRanges_Release(ranges);
    ITfReadOnlyProperty_Release(tracked);
    CHECK(ITfReadOnlyProperty_GetValue(prop, cookie, NULL, &v) == S_FALSE && V_VT(&v) == VT_EMPTY);
    InputScope *ids = NULL;
    UINT count = 0;
    CHECK(ITfInputScope_GetInputScopes(scope, &ids, &count) == S_OK && count == 1 && ids[0] == IS_XML);
    CoTaskMemFree(ids);
    BSTR text = NULL;
    CHECK(ITfInputScope_GetXML(scope, &text) == S_OK && !wcscmp(text, L"<inputscope>\x8a9e</inputscope>"));
    SysFreeString(text);
    ITfInputScope_Release(scope);
    ITfReadOnlyProperty_Release(prop);
    CHECK(ITfThreadMgr_AssociateFocus(manager, hwnd, NULL, &prev) == S_OK && prev == doc);
    ITfDocumentMgr_Release(prev);
    CHECK(ITfDocumentMgr_Pop(doc, TF_POPF_ALL) == S_OK);
    ITfContext_Release(ctx);
    ITfDocumentMgr_Release(doc);
    CHECK(ITfThreadMgr_Deactivate(manager) == S_OK);
    ITfThreadMgr_Release(manager);
    CHECK(DestroyWindow(hwnd));
    CHECK(FreeLibrary(m) && FreeLibrary(a) && FreeLibrary(o) && FreeLibrary(u));
    puts("PASS input_scope");
    return 0;
}
