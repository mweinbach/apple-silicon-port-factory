// In-process IRawElementProviderSimple with distinct typed pattern providers.
// Each callback records the invoked slot and arguments, including XMM lanes.
#undef _WIN32_WINNT
#include "check.h"
#include <oleauto.h>
typedef HRESULT (WINAPI *simple_fn)(HANDLE);
typedef HRESULT (WINAPI *one_fn)(HANDLE,int);
typedef HRESULT (WINAPI *two_fn)(HANDLE,int,int);
typedef HRESULT (WINAPI *real_fn)(HANDLE,double);
typedef HRESULT (WINAPI *pair_fn)(HANDLE,double,double);
typedef HRESULT (WINAPI *string_fn)(HANDLE,LPCWSTR);
typedef HRESULT (WINAPI *out_fn)(HANDLE,void **);
typedef HRESULT (WINAPI *pattern_fn)(HANDLE,int,HANDLE *);
typedef HRESULT (WINAPI *view_fn)(HANDLE,int,BSTR *);
typedef HRESULT (WINAPI *wait_fn)(HANDLE,int,BOOL *);
typedef HRESULT (WINAPI *item_fn)(HANDLE,HANDLE,int,VARIANT,HANDLE *);
typedef HRESULT (WINAPI *grid_fn)(HANDLE,int,int,HANDLE *);
typedef HRESULT (WINAPI *variant_fn)(VARIANT *,HANDLE *);
typedef BOOL (WINAPI *release_fn)(HANDLE);
typedef __typeof__(&SysAllocString) alloc_fn;
typedef __typeof__(&SysFreeString) free_fn;
static alloc_fn allocate;
static free_fn discard;

typedef struct Provider {
    void **vt;
    ULONG refs;
    DWORD id;
    int last, first, second;
    double x,y;
} Provider;
static Provider node, fragment, pattern[22];
static void *slots[22][9], *root[8], *focus[8];

static ULONG WINAPI add(Provider *p) { return ++p->refs; }
static ULONG WINAPI release(Provider *p) { return --p->refs; }
static HRESULT WINAPI query(Provider *p,const GUID *iid,void **out) {
    *out = NULL;
    if (p == &node && iid->Data1 == fragment.id) p = &fragment;
    if (iid->Data1 && iid->Data1 != p->id) return E_NOINTERFACE;
    *out = p;
    add(p);
    return S_OK;
}
static HRESULT WINAPI get(Provider *p,int id,Provider **out) {
    (void)p;
    *out = NULL;
    if (id >= 10000 && id < 10022 && pattern[id-10000].id) {
        *out = &pattern[id-10000];
        add(*out);
    }
    return S_OK;
}
static HRESULT WINAPI slot3(Provider *p) { p->last = 3; return S_OK; }
static HRESULT WINAPI slot4(Provider *p) { p->last = 4; return S_OK; }
static HRESULT WINAPI slot5(Provider *p) { p->last = 5; return S_OK; }
static HRESULT WINAPI slot7(Provider *p) { p->last = 7; return S_OK; }
static HRESULT WINAPI arg3(Provider *p,int value) { p->first = value; return slot3(p); }
static HRESULT WINAPI arg4(Provider *p,int value) { p->first = value; return slot4(p); }
static HRESULT WINAPI scroll(Provider *p,int a,int b) { p->second = b; return arg3(p,a); }
static HRESULT WINAPI single3(Provider *p,double value) { p->x = value; return slot3(p); }
static HRESULT WINAPI single5(Provider *p,double value) { p->x = value; return slot5(p); }
static HRESULT WINAPI pair3(Provider *p,double x,double y) { p->y = y; return single3(p,x); }
static HRESULT WINAPI pair4(Provider *p,double x,double y) { p->x = x; p->y = y; return slot4(p); }
static HRESULT WINAPI set_value(Provider *p,LPCWSTR s) { return arg3(p,s[0]); }
static HRESULT WINAPI legacy_value(Provider *p,LPCWSTR s) { p->first = s[0]; return slot5(p); }
static HRESULT WINAPI accessible(Provider *p,Provider **out) {
    p->last = 6; *out = &node; add(*out); return S_OK;
}
static HRESULT WINAPI grid(Provider *p,int row,int col,Provider **out) {
    *out = &node; add(*out); return scroll(p,row,col);
}
static HRESULT WINAPI item(Provider *p, Provider *start, int id, VARIANT value, Provider **out) {
    if (start != &node || id != 30001 || V_VT(&value) != VT_I4) return E_INVALIDARG;
    *out = &node; add(*out); return arg3(p,V_I4(&value));
}
static HRESULT WINAPI view(Provider *p,int index,BSTR *out) {
    if (index < 0) { *out = (BSTR)1; return E_FAIL; }
    *out = allocate(L"view");
    return arg3(p,index);
}
static HRESULT WINAPI idle(Provider *p,int ms,BOOL *out) {
    *out = ms == 51; p->first = ms; return slot5(p);
}
static void setup(Provider *p,void **table,DWORD id) {
    table[0] = (void *)query; table[1] = (void *)add; table[2] = (void *)release;
    p->vt = table; p->refs = 1; p->id = id;
}
static void initialize(void) {
    static const DWORD ids[] = {0x54fcb24b,0xfb8b03af,0xc7935180,0x36dc7aef,0xb38b8077,0xd847d3a5,0xb17d6187,0xd02541f1,0x6278cab1,0x987df77b,0x2acad808,0x159bc72c,0x9c860395,0xb9734fa6,0x3589c92c,0x56d00bd0,0x6829ddc4,0x2360c714,0xe44c3566,0xe747770b,0xcb98b665,0x29db1a06};
    setup(&node,root,0xd6dd68d1);
    setup(&fragment,focus,0xf7063da8);
    root[4] = (void *)get;
    focus[7] = (void *)slot7;
    for (int i=0;i<22;i++) {
        setup(&pattern[i],slots[i],ids[i]);
        slots[i][3] = (void *)slot3;
        slots[i][4] = (void *)slot4;
        slots[i][5] = (void *)slot5;
    }
    slots[2][3] = (void *)set_value;
    slots[3][3] = (void *)single3;
    slots[4][3] = (void *)scroll;
    slots[4][4] = (void *)pair4;
    slots[6][3] = (void *)grid;
    slots[8][3] = (void *)view;
    slots[8][4] = (void *)arg4;
    slots[9][3] = (void *)arg3;
    slots[9][5] = (void *)idle;
    slots[11][3] = (void *)arg3;
    slots[16][3] = (void *)pair3;
    slots[16][4] = (void *)pair4;
    slots[16][5] = (void *)single5;
    slots[18][3] = (void *)arg3;
    slots[18][5] = (void *)legacy_value;
    slots[18][6] = (void *)accessible;
    slots[19][3] = (void *)item;
    slots[21][3] = (void *)arg3;
}
#define LOAD(name,type) type p##name = (void *)GetProcAddress(uia,#name); CHECK(p##name)
#define TEST(id,slot,name,...) do { \
    pattern[id].last = 0; \
    CHECK(p##name(handles[id], ##__VA_ARGS__) == S_OK && pattern[id].last == (slot)); \
} while (0)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE uia = LoadLibraryW(L"uiautomationcore.dll"), ole = LoadLibraryW(L"oleaut32.dll");
    CHECK(uia && ole);
    allocate = (void *)GetProcAddress(ole,"SysAllocString");
    discard = (void *)GetProcAddress(ole,"SysFreeString");
    CHECK(allocate && discard);
    LOAD(UiaNodeFromProvider,out_fn);
    LOAD(UiaGetPatternProvider,pattern_fn);
    LOAD(UiaHPatternObjectFromVariant,variant_fn);
    LOAD(UiaPatternRelease,release_fn);
    LOAD(UiaNodeRelease,release_fn);
    LOAD(UiaSetFocus,simple_fn);
    LOAD(UiaDisconnectProvider,simple_fn);
    LOAD(DockPattern_SetDockPosition,one_fn);
    LOAD(ExpandCollapsePattern_Expand,simple_fn);
    LOAD(ExpandCollapsePattern_Collapse,simple_fn);
    LOAD(GridPattern_GetItem,grid_fn);
    LOAD(InvokePattern_Invoke,simple_fn);
    LOAD(ItemContainerPattern_FindItemByProperty,item_fn);
    LOAD(LegacyIAccessiblePattern_Select,one_fn);
    LOAD(LegacyIAccessiblePattern_DoDefaultAction,simple_fn);
    LOAD(LegacyIAccessiblePattern_SetValue,string_fn);
    LOAD(LegacyIAccessiblePattern_GetIAccessible,out_fn);
    LOAD(MultipleViewPattern_GetViewName,view_fn);
    LOAD(MultipleViewPattern_SetCurrentView,one_fn);
    LOAD(RangeValuePattern_SetValue,real_fn);
    LOAD(ScrollItemPattern_ScrollIntoView,simple_fn);
    LOAD(ScrollPattern_Scroll,two_fn);
    LOAD(ScrollPattern_SetScrollPercent,pair_fn);
    LOAD(SelectionItemPattern_AddToSelection,simple_fn);
    LOAD(SelectionItemPattern_RemoveFromSelection,simple_fn);
    LOAD(SelectionItemPattern_Select,simple_fn);
    LOAD(SynchronizedInputPattern_Cancel,simple_fn);
    LOAD(SynchronizedInputPattern_StartListening,one_fn);
    LOAD(TogglePattern_Toggle,simple_fn);
    LOAD(TransformPattern_Move,pair_fn);
    LOAD(TransformPattern_Resize,pair_fn);
    LOAD(TransformPattern_Rotate,real_fn);
    LOAD(ValuePattern_SetValue,string_fn);
    LOAD(VirtualizedItemPattern_Realize,simple_fn);
    LOAD(WindowPattern_Close,simple_fn);
    LOAD(WindowPattern_SetWindowVisualState,one_fn);
    LOAD(WindowPattern_WaitForInputIdle,wait_fn);
    initialize();
    HANDLE root_node, child, handles[22];
    CHECK(pUiaNodeFromProvider(&node,&root_node) == S_OK && node.refs == 2);
    CHECK(pUiaSetFocus(root_node) == S_OK && fragment.last == 7 && fragment.refs == 1);
    CHECK(pUiaGetPatternProvider(root_node,9000,&child) == E_INVALIDARG && !child);
    for (int i=0;i<22;i++) {
        CHECK(pUiaGetPatternProvider(root_node,10000+i,&handles[i]) == S_OK && handles[i]);
        CHECK(pattern[i].refs == 2);
    }
    CHECK(pTogglePattern_Toggle(handles[0]) == E_INVALIDARG);
    TEST(0,3,InvokePattern_Invoke);
    TEST(2,3,ValuePattern_SetValue,L"data");
    CHECK(pattern[2].first == L'd');
    TEST(3,3,RangeValuePattern_SetValue,-1.25);
    CHECK(pattern[3].x == -1.25);
    TEST(4,3,ScrollPattern_Scroll,1,4);
    CHECK(pattern[4].first == 1 && pattern[4].second == 4);
    TEST(4,4,ScrollPattern_SetScrollPercent,12.5,-1.0);
    CHECK(pattern[4].x == 12.5 && pattern[4].y == -1.0);
    CHECK(pScrollPattern_SetScrollPercent(handles[4],101,0) == E_INVALIDARG && pattern[4].x == 12.5);
    TEST(5,3,ExpandCollapsePattern_Expand);
    TEST(5,4,ExpandCollapsePattern_Collapse);
    CHECK(pGridPattern_GetItem(handles[6],-1,3,&child) == E_INVALIDARG && !child);
    TEST(6,3,GridPattern_GetItem,2,3,&child);
    CHECK(pattern[6].first == 2 && pattern[6].second == 3 && pUiaNodeRelease(child));
    BSTR name = (BSTR)1;
    CHECK(pMultipleViewPattern_GetViewName(handles[8],-1,&name) == E_FAIL && !name);
    TEST(8,3,MultipleViewPattern_GetViewName,25,&name);
    CHECK(pattern[8].first == 25 && name && name[3] == L'w');
    discard(name);
    TEST(8,4,MultipleViewPattern_SetCurrentView,26);
    BOOL ok = FALSE;
    TEST(9,3,WindowPattern_SetWindowVisualState,2);
    TEST(9,5,WindowPattern_WaitForInputIdle,51,&ok);
    CHECK(ok && pattern[9].first == 51);
    TEST(9,4,WindowPattern_Close);
    TEST(10,3,SelectionItemPattern_Select);
    TEST(10,4,SelectionItemPattern_AddToSelection);
    TEST(10,5,SelectionItemPattern_RemoveFromSelection);
    TEST(11,3,DockPattern_SetDockPosition,5);
    CHECK(pDockPattern_SetDockPosition(handles[11],6) == E_INVALIDARG && pattern[11].first == 5);
    TEST(15,3,TogglePattern_Toggle);
    TEST(16,3,TransformPattern_Move,0.125,-20.5);
    CHECK(pattern[16].x == 0.125 && pattern[16].y == -20.5);
    TEST(16,4,TransformPattern_Resize,48.25,72.5);
    CHECK(pattern[16].x == 48.25 && pattern[16].y == 72.5);
    TEST(16,5,TransformPattern_Rotate,45.375);
    CHECK(pattern[16].x == 45.375);
    TEST(17,3,ScrollItemPattern_ScrollIntoView);
    TEST(18,3,LegacyIAccessiblePattern_Select,13);
    TEST(18,4,LegacyIAccessiblePattern_DoDefaultAction);
    TEST(18,5,LegacyIAccessiblePattern_SetValue,L"text");
    CHECK(pattern[18].first == L't');
    void *acc;
    TEST(18,6,LegacyIAccessiblePattern_GetIAccessible,&acc);
    CHECK(acc == &node && release(acc) == 2);
    VARIANT v = {0};
    V_VT(&v) = VT_I4; V_I4(&v) = -123;
    TEST(19,3,ItemContainerPattern_FindItemByProperty,root_node,30001,v,&child);
    CHECK(pattern[19].first == -123 && pUiaNodeRelease(child));
    TEST(20,3,VirtualizedItemPattern_Realize);
    TEST(21,3,SynchronizedInputPattern_StartListening,8);
    TEST(21,4,SynchronizedInputPattern_Cancel);
    CHECK(pUiaHPatternObjectFromVariant(&v,&child) == E_INVALIDARG && !child);
    V_VT(&v) = VT_UNKNOWN; V_UNKNOWN(&v) = (IUnknown *)&pattern[15];
    CHECK(pUiaHPatternObjectFromVariant(&v,&child) == S_OK && child && pattern[15].refs == 3);
    CHECK(pTogglePattern_Toggle(child) == S_OK && pUiaPatternRelease(child));
    CHECK(pUiaNodeRelease(root_node) && node.refs == 2);
    CHECK(pUiaDisconnectProvider(&node) == S_OK);
    CHECK(pInvokePattern_Invoke(handles[0]) == (HRESULT)0x80040201);
    for (int i=0;i<22;i++) {
        CHECK(pUiaPatternRelease(handles[i]) && !pUiaPatternRelease(handles[i]));
        CHECK(pattern[i].refs == 1);
    }
    CHECK(node.refs == 1);
    puts("PASS com_uia_patterns");
    return 0;
}
