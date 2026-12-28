// All navigation is consumed by a local guest IHlinkFrame. No automatic host navigation.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>
#include <hlink.h>
#include <servprov.h>
#define BIND(module, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(module, #sym); \
    CHECK(p##sym)

static ULONG service_refs = 1, frame_refs = 1, sink_refs = 1;
static unsigned calls, failures, service_calls;
static IBindCtx *context;
static IMoniker *moniker;
static IBindStatusCallback callback;
static IHlink *retained;
static __typeof__(&CoTaskMemFree) task_free;
static ULONG STDMETHODCALLTYPE frame_retain(IHlinkFrame *frame) {
    (void)frame;
    return ++frame_refs;
}
static ULONG STDMETHODCALLTYPE frame_release(IHlinkFrame *frame) {
    (void)frame;
    return --frame_refs;
}
static HRESULT STDMETHODCALLTYPE frame_query(IHlinkFrame *frame, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 && iid->Data1 != 0x79eac9c5)
        return E_NOINTERFACE;
    *out = frame;
    frame_retain(frame);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE frame_navigate(IHlinkFrame *frame, DWORD flags, LPBC bc,
                                                IBindStatusCallback *sink, IHlink *link) {
    (void)frame;
    ++calls;
    if (!link || !bc)
        return E_INVALIDARG;
    if (flags == HLNF_CREATENOHISTORY) {
        if (sink != &callback || bc != context)
            ++failures;
        if (retained != NULL)
            ++failures;
        retained = link;
        IHlink_AddRef(link);
        return E_ABORT;
    }
    if (flags != HLNF_OPENINNEWWINDOW || sink)
        ++failures;
    if (calls == 1) {
        WCHAR *target = NULL, *place = NULL;
        if (IHlink_GetStringReference(link, HLINKGETREF_DEFAULT, &target, &place) != S_OK || !target ||
            wcscmp(target, L"https://links.invalid/item") || !place || wcscmp(place, L"part"))
            ++failures;
        task_free(target);
        task_free(place);
    } else {
        IMoniker *other = NULL;
        if (IHlink_GetMonikerReference(link, HLINKGETREF_DEFAULT, &other, NULL) != S_OK || moniker != other)
            ++failures;
        if (other)
            IMoniker_Release(other);
    }
    return S_OK;
}
static IHlinkFrameVtbl frame_table = {.QueryInterface = frame_query,
                                      .AddRef = frame_retain,
                                      .Release = frame_release,
                                      .Navigate = frame_navigate};
static IHlinkFrame frame = {&frame_table};
static ULONG STDMETHODCALLTYPE service_retain(IServiceProvider *svc) {
    (void)svc;
    return ++service_refs;
}
static ULONG STDMETHODCALLTYPE service_release(IServiceProvider *svc) {
    (void)svc;
    return --service_refs;
}
static HRESULT STDMETHODCALLTYPE service_query(IServiceProvider *svc, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 && iid->Data1 != 0x6d5140c1)
        return E_NOINTERFACE;
    *out = svc;
    service_retain(svc);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE get_service(IServiceProvider *svc, REFGUID sid, REFIID iid, void **out) {
    (void)svc;
    ++service_calls;
    if (sid->Data1 != 0x79eac9c5 || iid->Data1 != 0x79eac9c5)
        return E_NOINTERFACE;
    *out = &frame;
    frame_retain(&frame);
    return S_OK;
}
static IServiceProviderVtbl service_table = {.QueryInterface = service_query,
                                             .AddRef = service_retain,
                                             .Release = service_release,
                                             .QueryService = get_service};
static IServiceProvider service = {&service_table};
static ULONG STDMETHODCALLTYPE sink_retain(IBindStatusCallback *sink) {
    (void)sink;
    return ++sink_refs;
}
static ULONG STDMETHODCALLTYPE sink_release(IBindStatusCallback *sink) {
    (void)sink;
    return --sink_refs;
}
static HRESULT STDMETHODCALLTYPE sink_query(IBindStatusCallback *sink, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 && iid->Data1 != 0x79eac9c1)
        return E_NOINTERFACE;
    *out = sink;
    sink_retain(sink);
    return S_OK;
}
static IBindStatusCallbackVtbl sink_table = {
    .QueryInterface = sink_query, .AddRef = sink_retain, .Release = sink_release};

int main(void) {
    HMODULE dll = LoadLibraryW(L"urlmon.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(dll && ole);
    BIND(dll, HlinkNavigateString);
    BIND(dll, HlinkNavigateMoniker);
    BIND(dll, HlinkSimpleNavigateToString);
    BIND(dll, HlinkSimpleNavigateToMoniker);
    BIND(dll, CreateURLMoniker);
    BIND(ole, CreateBindCtx);
    BIND(ole, CoTaskMemFree);
    task_free = pCoTaskMemFree;
    callback.lpVtbl = &sink_table;
    CHECK(pCreateBindCtx(0, &context) == S_OK && context);
    CHECK(pCreateURLMoniker(NULL, L"https://links.invalid/mk", &moniker) == S_OK && moniker);
    IUnknown *source = (IUnknown *)&service;
    CHECK(pHlinkNavigateString(NULL, L"https://links.invalid/item") == E_NOTIMPL);
    CHECK(pHlinkSimpleNavigateToString(L"https://links.invalid/item", NULL, NULL, source, context, NULL, 0,
                                       1) == E_INVALIDARG);
    CHECK(pHlinkSimpleNavigateToMoniker(moniker, NULL, NULL, source, context, NULL, HLNF_NAVIGATINGBACK, 0) ==
          E_NOTIMPL);
    CHECK(!calls && !service_calls);
    CHECK(pHlinkNavigateString(source, L"https://links.invalid/item#part") == S_OK);
    CHECK(pHlinkNavigateMoniker((IUnknown *)&frame, moniker) == S_OK);
    CHECK(pHlinkSimpleNavigateToMoniker(moniker, L"here", L"view", source, context, &callback,
                                        HLNF_CREATENOHISTORY, 0) == E_ABORT);
    CHECK(!failures && retained && calls == 3 && service_calls == 2);
    WCHAR *name = NULL, *place = NULL;
    IMoniker *other = NULL;
    CHECK(IHlink_GetTargetFrameName(retained, &name) == S_OK && name && !wcscmp(name, L"view"));
    CHECK(IHlink_GetMonikerReference(retained, HLINKGETREF_DEFAULT, &other, &place) == S_OK);
    CHECK(other == moniker && place && !wcscmp(place, L"here"));
    task_free(name);
    task_free(place);
    IMoniker_Release(other);
    CHECK(!IHlink_Release(retained));
    CHECK(!IMoniker_Release(moniker) && !IBindCtx_Release(context));
    CHECK(service_refs == 1 && frame_refs == 1 && sink_refs == 1);
    CHECK(FreeLibrary(ole) && FreeLibrary(dll));
    puts("PASS urlmon_links");
    return 0;
}
