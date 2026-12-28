// ITextProvider and ITextRangeProvider. The provider deliberately returns
// VT_UNKNOWN vectors so the text selection API must transfer the references.
#undef _WIN32_WINNT
#include "check.h"
#include <oleauto.h>
typedef struct { double x,y; } Point;
typedef struct { void **vt; ULONG refs; DWORD id; } Iface;
static Iface source, text, range;
static int effect;
static __typeof__(&SysAllocString) allocate;
static __typeof__(&SafeArrayCreateVector) vector;
static __typeof__(&SafeArrayPutElement) insert;
static ULONG WINAPI add(Iface *p) { return ++p->refs; }
static ULONG WINAPI release(Iface *p) { return --p->refs; }
static HRESULT WINAPI query(Iface *p,const GUID *iid,void **out) {
    *out = NULL;
    if (iid->Data1 && iid->Data1 != p->id) return E_NOINTERFACE;
    *out = p; add(p); return S_OK;
}
static HRESULT give(Iface *p,Iface **out) { *out = p; add(p); return S_OK; }
static HRESULT WINAPI get(Iface *p,int kind,Iface **out) {
    return p == &source && kind == 10014 ? give(&text,out) : E_FAIL;
}
static HRESULT WINAPI ranges(Iface *p,SAFEARRAY **out) {
    *out = vector(VT_UNKNOWN,-2,1);
    if (!*out) return E_OUTOFMEMORY;
    LONG idx = -2;
    return insert(*out,&idx,p == &text ? &range : &source);
}
static HRESULT WINAPI child(Iface *p,Iface *node,Iface **out) {
    return p == &text && node == &source ? give(&range,out) : E_FAIL;
}
static HRESULT WINAPI point(Iface *p,Point pt,Iface **out) {
    return p == &text && pt.x == -4.125 && pt.y == 17.5 ? give(&range,out) : E_FAIL;
}
static HRESULT WINAPI document(Iface *p,Iface **out) {
    return p == &text || p == &range ? give(&range,out) : E_FAIL;
}
static HRESULT WINAPI supported(Iface *p,int *out) { *out = 2; return p == &text ? S_OK : E_FAIL; }
static HRESULT WINAPI compare(Iface *p,Iface *other,BOOL *out) { *out = p == other; return S_OK; }
static HRESULT WINAPI endpoints(Iface *p,int a,Iface *other,int b,int *out) {
    *out = a-b; return p == other ? S_OK : E_FAIL;
}
static HRESULT WINAPI expand(Iface *p,int unit) { effect = unit; return p == &range ? S_OK : E_FAIL; }
static HRESULT WINAPI attribute(Iface *p,int id,VARIANT value,BOOL backward,Iface **out) {
    if (p != &range || id != 40000 || !backward) return E_FAIL;
    if (V_VT(&value) != VT_R8 || V_R8(&value) != 3.875) return E_INVALIDARG;
    return give(p,out);
}
static HRESULT WINAPI find(Iface *p,BSTR value,BOOL backward,BOOL ignore_case,Iface **out) {
    if (p != &range || !ignore_case || value[0] != L'q') return E_FAIL;
    if (backward) { *out = NULL; return S_OK; }
    return give(p,out);
}
static HRESULT WINAPI read_attribute(Iface *p,int id,VARIANT *out) {
    V_VT(out) = VT_I4; V_I4(out) = id; return p == &range ? S_OK : E_FAIL;
}
static HRESULT WINAPI bounds(Iface *p,SAFEARRAY **out) {
    if (p != &range) return E_FAIL;
    *out = vector(VT_R8,0,4);
    if (!*out) return E_OUTOFMEMORY;
    for (LONG i=0;i<4;i++) {
        double value = i+0.25;
        if (insert(*out,&i,&value) != S_OK) return E_FAIL;
    }
    return S_OK;
}
static HRESULT WINAPI parent(Iface *p,Iface **out) { return p == &range ? give(&source,out) : E_FAIL; }
static HRESULT WINAPI read_text(Iface *p,int count,BSTR *out) {
    *out = allocate(count == -1 ? L"sample" : L"s"); return p == &range ? S_OK : E_FAIL;
}
static HRESULT WINAPI move_range(Iface *p,int unit,int count,int *out) {
    *out = count; return p == &range && unit == 3 ? S_OK : E_FAIL;
}
static HRESULT WINAPI move_end(Iface *p,int endpoint,int unit,int count,int *out) {
    return endpoint == 1 ? move_range(p,unit,count,out) : E_FAIL;
}
static HRESULT WINAPI align(Iface *p,int a,Iface *other,int b) {
    effect = a+b; return p == other ? S_OK : E_FAIL;
}
static HRESULT WINAPI select_text(Iface *p) { return expand(p,16); }
static HRESULT WINAPI add_text(Iface *p) { return expand(p,17); }
static HRESULT WINAPI remove_text(Iface *p) { return expand(p,18); }
static HRESULT WINAPI scroll(Iface *p,BOOL top) { return expand(p,top ? 19 : 0); }
static void *source_vt[] = {query,add,release,NULL,get,NULL,NULL};
static void *text_vt[] = {query,add,release,ranges,ranges,child,point,document,supported};
static void *range_vt[] = {query,add,release,document,compare,endpoints,expand,attribute,find,
    read_attribute,bounds,parent,read_text,move_range,move_end,align,select_text,add_text,
    remove_text,scroll,ranges};
#define LOAD(name,...) HRESULT(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(uia,#name); CHECK(p##name)
#define AUTO(name) __typeof__(&name) p##name = (void *)GetProcAddress(ole,#name); CHECK(p##name)
typedef BOOL(WINAPI *release_fn)(HANDLE);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE uia = LoadLibraryW(L"uiautomationcore.dll"), ole = LoadLibraryW(L"oleaut32.dll");
    CHECK(uia && ole);
    allocate = (void *)GetProcAddress(ole,"SysAllocString");
    vector = (void *)GetProcAddress(ole,"SafeArrayCreateVector");
    insert = (void *)GetProcAddress(ole,"SafeArrayPutElement");
    CHECK(allocate && vector && insert);
    AUTO(SysFreeString); AUTO(SafeArrayDestroy); AUTO(SafeArrayGetVartype);
    AUTO(SafeArrayGetElement); AUTO(VariantClear);
    release_fn free_node = (void *)GetProcAddress(uia,"UiaNodeRelease");
    release_fn free_text = (void *)GetProcAddress(uia,"UiaPatternRelease");
    release_fn free_range = (void *)GetProcAddress(uia,"UiaTextRangeRelease");
    CHECK(free_node && free_text && free_range);
    LOAD(UiaNodeFromProvider,void *,HANDLE *);
    LOAD(UiaGetPatternProvider,HANDLE,int,HANDLE *);
    LOAD(UiaHTextRangeFromVariant,VARIANT *,HANDLE *);
    LOAD(TextPattern_GetSelection,HANDLE,SAFEARRAY **);
    LOAD(TextPattern_GetVisibleRanges,HANDLE,SAFEARRAY **);
    LOAD(TextPattern_RangeFromChild,HANDLE,HANDLE,HANDLE *);
    LOAD(TextPattern_RangeFromPoint,HANDLE,Point,HANDLE *);
    LOAD(TextPattern_get_DocumentRange,HANDLE,HANDLE *);
    LOAD(TextPattern_get_SupportedTextSelection,HANDLE,int *);
    LOAD(TextRange_Clone,HANDLE,HANDLE *);
    LOAD(TextRange_Compare,HANDLE,HANDLE,BOOL *);
    LOAD(TextRange_CompareEndpoints,HANDLE,int,HANDLE,int,int *);
    LOAD(TextRange_ExpandToEnclosingUnit,HANDLE,int);
    LOAD(TextRange_FindAttribute,HANDLE,int,VARIANT,BOOL,HANDLE *);
    LOAD(TextRange_FindText,HANDLE,BSTR,BOOL,BOOL,HANDLE *);
    LOAD(TextRange_GetAttributeValue,HANDLE,int,VARIANT *);
    LOAD(TextRange_GetBoundingRectangles,HANDLE,SAFEARRAY **);
    LOAD(TextRange_GetEnclosingElement,HANDLE,HANDLE *);
    LOAD(TextRange_GetText,HANDLE,int,BSTR *);
    LOAD(TextRange_Move,HANDLE,int,int,int *);
    LOAD(TextRange_MoveEndpointByUnit,HANDLE,int,int,int,int *);
    LOAD(TextRange_MoveEndpointByRange,HANDLE,int,HANDLE,int);
    LOAD(TextRange_Select,HANDLE);
    LOAD(TextRange_AddToSelection,HANDLE);
    LOAD(TextRange_RemoveFromSelection,HANDLE);
    LOAD(TextRange_ScrollIntoView,HANDLE,BOOL);
    LOAD(TextRange_GetChildren,HANDLE,SAFEARRAY **);
    source = (Iface){source_vt,1,0xd6dd68d1};
    text = (Iface){text_vt,1,0x3589c92c};
    range = (Iface){range_vt,1,0x5347ad7b};
    HANDLE node, pattern, doc, other, hit;
    CHECK(pUiaNodeFromProvider(&source,&node) == S_OK);
    CHECK(pUiaGetPatternProvider(node,10014,&pattern) == S_OK && pattern);
    CHECK(pTextPattern_get_DocumentRange(pattern,&doc) == S_OK && doc);
    CHECK(pTextPattern_RangeFromChild(pattern,node,&other) == S_OK && free_range(other));
    Point where = {-4.125,17.5};
    CHECK(pTextPattern_RangeFromPoint(pattern,where,&other) == S_OK && free_range(other));
    int n = 0;
    CHECK(pTextPattern_get_SupportedTextSelection(pattern,&n) == S_OK && n == 2);
    SAFEARRAY *array;
    VARTYPE type;
    VARIANT v = {0};
    for (int i=0;i<2;i++) {
        HRESULT hr = i ? pTextPattern_GetSelection(pattern,&array) : pTextPattern_GetVisibleRanges(pattern,&array);
        CHECK(hr == S_OK && array);
        CHECK(pSafeArrayGetVartype(array,&type) == S_OK && type == VT_VARIANT);
        LONG lower = -2;
        CHECK(pSafeArrayGetElement(array,&lower,&v) == S_OK && V_VT(&v) == VT_UNKNOWN);
        CHECK(pUiaHTextRangeFromVariant(&v,&other) == S_OK && other);
        CHECK(pVariantClear(&v) == S_OK && pSafeArrayDestroy(array) == S_OK);
        CHECK(free_range(other) && range.refs == 2);
    }
    CHECK(pTextRange_Clone(doc,&other) == S_OK && other && range.refs == 3);
    BOOL same = FALSE;
    CHECK(pTextRange_Compare(doc,other,&same) == S_OK && same);
    CHECK(pTextRange_CompareEndpoints(doc,0,other,1,&n) == S_OK && n == -1);
    CHECK(pTextRange_ExpandToEnclosingUnit(doc,4) == S_OK && effect == 4);
    CHECK(pTextRange_ExpandToEnclosingUnit(doc,7) == E_INVALIDARG && effect == 4);
    V_VT(&v) = VT_R8; V_R8(&v) = 3.875;
    CHECK(pTextRange_FindAttribute(doc,40000,v,TRUE,&hit) == S_OK && free_range(hit));
    BSTR query_text = allocate(L"query");
    CHECK(pTextRange_FindText(doc,query_text,FALSE,TRUE,&hit) == S_OK && free_range(hit));
    CHECK(pTextRange_FindText(doc,query_text,TRUE,TRUE,&hit) == S_OK && !hit);
    pSysFreeString(query_text);
    CHECK(pTextRange_GetAttributeValue(doc,40010,&v) == S_OK && V_VT(&v) == VT_I4 && V_I4(&v) == 40010);
    CHECK(pTextRange_GetBoundingRectangles(doc,&array) == S_OK && array);
    CHECK(pSafeArrayGetVartype(array,&type) == S_OK && type == VT_R8);
    LONG idx = 2;
    double coordinate = 0;
    CHECK(pSafeArrayGetElement(array,&idx,&coordinate) == S_OK && coordinate == 2.25);
    CHECK(pSafeArrayDestroy(array) == S_OK);
    CHECK(pTextRange_GetEnclosingElement(doc,&hit) == S_OK && free_node(hit));
    BSTR result;
    CHECK(pTextRange_GetText(doc,-1,&result) == S_OK && result && result[5] == L'e');
    pSysFreeString(result);
    CHECK(pTextRange_GetText(doc,-2,&result) == E_INVALIDARG && !result);
    CHECK(pTextRange_Move(doc,3,-6,&n) == S_OK && n == -6);
    CHECK(pTextRange_MoveEndpointByUnit(doc,1,3,8,&n) == S_OK && n == 8);
    CHECK(pTextRange_MoveEndpointByRange(doc,1,other,0) == S_OK && effect == 1);
    CHECK(pTextRange_Select(doc) == S_OK && effect == 16);
    CHECK(pTextRange_AddToSelection(doc) == S_OK && effect == 17);
    CHECK(pTextRange_RemoveFromSelection(doc) == S_OK && effect == 18);
    CHECK(pTextRange_ScrollIntoView(doc,TRUE) == S_OK && effect == 19);
    CHECK(pTextRange_GetChildren(doc,&array) == S_OK && array);
    CHECK(pSafeArrayGetVartype(array,&type) == S_OK && type == VT_UNKNOWN);
    CHECK(pSafeArrayDestroy(array) == S_OK);
    CHECK(!free_text(doc) && !free_range(pattern));
    CHECK(free_node(node) && free_text(pattern) && free_range(other) && free_range(doc));
    CHECK(pTextRange_Select(doc) == E_INVALIDARG && !free_range(doc));
    CHECK(range.refs == 1 && source.refs == 1 && text.refs == 1);
    puts("PASS com_uia_text");
    return 0;
}
