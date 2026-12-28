// Only the supplied guest frame can advance the local HLINK history.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>
#include <hlink.h>
#define BIND(mod, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)

static IHlinkBrowseContext *history;
static const GUID browse_iid = {0x79eac9c7, 0xbaf9, 0x11ce, {0x8c, 0x82, 0, 0xaa, 0, 0x4b, 0xa9, 0x0b}};
static ULONG refs = 1;
static int cancel = 1;
static unsigned calls;

static ULONG STDMETHODCALLTYPE retain(IHlinkFrame *self) {
    (void)self;
    return ++refs;
}
static ULONG STDMETHODCALLTYPE release(IHlinkFrame *self) {
    (void)self;
    return --refs;
}
static HRESULT STDMETHODCALLTYPE query(IHlinkFrame *self, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 && iid->Data1 != 0x79eac9c5)
        return E_NOINTERFACE;
    *out = self;
    retain(self);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE browse(IHlinkFrame *self, IHlinkBrowseContext **out) {
    (void)self;
    *out = history;
    IHlinkBrowseContext_AddRef(history);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE navigate(IHlinkFrame *self, DWORD flags, LPBC bc, IBindStatusCallback *sink,
                                          IHlink *link) {
    (void)self;
    ++calls;
    if (!link || !bc || sink)
        return E_INVALIDARG;
    ULONG id;
    if (flags == HLNF_NAVIGATINGBACK)
        id = HLID_PREVIOUS;
    else if (flags == HLNF_NAVIGATINGFORWARD)
        id = HLID_NEXT;
    else
        return E_INVALIDARG;
    IHlink *other = NULL;
    if (IHlinkBrowseContext_GetHlink(history, id, &other) != S_OK || !other)
        return E_FAIL;
    int same = link == other;
    IHlink_Release(other);
    if (!same)
        return E_FAIL;
    if (cancel)
        return E_ABORT;
    return IHlinkBrowseContext_SetCurrentHlink(history, id);
}
static IHlinkFrameVtbl frame_table = {.QueryInterface = query,
                                      .AddRef = retain,
                                      .Release = release,
                                      .GetBrowseContext = browse,
                                      .Navigate = navigate};
int main(void) {
    HMODULE url = LoadLibraryW(L"urlmon.dll");
    HMODULE hlink = LoadLibraryW(L"hlink.dll");
    CHECK(url && hlink);
    BIND(url, HlinkGoBack);
    BIND(url, HlinkGoForward);
    BIND(url, CreateURLMoniker);
    BIND(hlink, HlinkCreateBrowseContext);
    CHECK(pHlinkCreateBrowseContext(NULL, &browse_iid, (void **)&history) == S_OK && history);
    IHlinkFrame current = {&frame_table};
    IHlinkFrame other = {&frame_table};
    IUnknown *source = (IUnknown *)&current;
    IMoniker *first = NULL, *second = NULL;
    CHECK(pCreateURLMoniker(NULL, L"https://history.invalid/first", &first) == S_OK && first);
    CHECK(pCreateURLMoniker(NULL, L"https://history.invalid/second", &second) == S_OK && second);
    ULONG id = 0;
    CHECK(IHlinkBrowseContext_SetInitialHlink(history, first, NULL, NULL) == S_OK);
    CHECK(IHlinkBrowseContext_OnNavigateHlink(history, 0, second, NULL, NULL, &id) == S_OK && id);
    CHECK(pHlinkGoBack(NULL) == E_INVALIDARG && pHlinkGoBack(source) == E_FAIL);
    DWORD cookie1 = 0, cookie2 = 0;
    CHECK(IHlinkBrowseContext_Register(history, 0, source, first, &cookie1) == S_OK && cookie1);
    CHECK(IHlinkBrowseContext_Register(history, 0, source, second, &cookie2) == S_OK && cookie2);
    CHECK(pHlinkGoBack((IUnknown *)&other) == E_FAIL);
    CHECK(pHlinkGoForward(source) == E_FAIL && calls == 0);
    CHECK(pHlinkGoBack(source) == E_ABORT);
    cancel = 0;
    CHECK(pHlinkGoBack(source) == S_OK);
    CHECK(pHlinkGoBack(source) == E_FAIL);
    CHECK(pHlinkGoForward(source) == S_OK);
    CHECK(pHlinkGoForward(source) == E_FAIL && calls == 3);
    CHECK(IHlinkBrowseContext_Revoke(history, cookie1) == S_OK);
    CHECK(IHlinkBrowseContext_Revoke(history, cookie2) == S_OK);
    CHECK(!IHlinkBrowseContext_Release(history));
    CHECK(!IMoniker_Release(first) && !IMoniker_Release(second));
    CHECK(refs == 1);
    CHECK(FreeLibrary(hlink) && FreeLibrary(url));
    puts("PASS urlmon_history");
    return 0;
}
