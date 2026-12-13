// Synchronous URLMON file protocol. The only readable object is a temporary guest file.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>

static ULONG sink_refs = 1, info_refs = 1;
static unsigned progress, got_data, results, bad, cancel;
static HRESULT result;
static IInternetProtocol *protocol;

static ULONG STDMETHODCALLTYPE sink_add(IInternetProtocolSink *self) {
    (void)self;
    return ++sink_refs;
}
static ULONG STDMETHODCALLTYPE sink_release(IInternetProtocolSink *self) {
    (void)self;
    return --sink_refs;
}
static HRESULT STDMETHODCALLTYPE sink_query(IInternetProtocolSink *self, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 && iid->Data1 != 0x79eac9e5)
        return E_NOINTERFACE;
    *out = self;
    sink_add(self);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE on_progress(IInternetProtocolSink *self, ULONG status, LPCWSTR text) {
    (void)self;
    if (status == BINDSTATUS_PROTOCOLCLASSID) {
        if (!text || wcscmp(text, L"{79EAC9E7-BAF9-11CE-8C82-00AA004BA90B}"))
            ++bad;
        progress |= 1;
    }
    if (status == BINDSTATUS_SENDINGREQUEST) {
        if (!text || *text)
            ++bad;
        progress |= 2;
        if (cancel && IInternetProtocol_Abort(protocol, E_ABORT, 0) != S_OK)
            ++bad;
    }
    if (status == BINDSTATUS_CACHEFILENAMEAVAILABLE) {
        if (!text || !text[0] || text[1] != L':')
            ++bad;
        progress |= 4;
    }
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE on_data(IInternetProtocolSink *self, DWORD flags, ULONG n, ULONG total) {
    (void)self;
    char bytes[2];
    ULONG got = 0;
    if (n != 5 || total != 5 || flags != (BSCF_FIRSTDATANOTIFICATION | BSCF_LASTDATANOTIFICATION))
        ++bad;
    if (IInternetProtocol_LockRequest(protocol, 0) != S_OK)
        ++bad;
    if (IInternetProtocol_Read(protocol, bytes, 2, &got) != S_OK || got != 2 || memcmp(bytes, "by", 2))
        ++bad;
    ++got_data;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE on_result(IInternetProtocolSink *self, HRESULT hr, DWORD error,
                                           LPCWSTR text) {
    (void)self;
    if (error || text)
        ++bad;
    result = hr;
    ++results;
    // Exercise the retained binding and release callback references reentrantly.
    if (IInternetProtocol_Terminate(protocol, 0) != S_OK)
        ++bad;
    return S_OK;
}
static IInternetProtocolSinkVtbl sink_table = {sink_query,  sink_add, sink_release, NULL,
                                               on_progress, on_data,  on_result};
static IInternetProtocolSink sink = {&sink_table};

static ULONG STDMETHODCALLTYPE info_add(IInternetBindInfo *self) {
    (void)self;
    return ++info_refs;
}
static ULONG STDMETHODCALLTYPE info_release(IInternetBindInfo *self) {
    (void)self;
    return --info_refs;
}
static HRESULT STDMETHODCALLTYPE info_query(IInternetBindInfo *self, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 && iid->Data1 != 0x79eac9e1)
        return E_NOINTERFACE;
    *out = self;
    info_add(self);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE get_info(IInternetBindInfo *self, DWORD *flags, BINDINFO *value) {
    (void)self;
    if (!flags || !value || value->cbSize != sizeof(*value))
        return E_INVALIDARG;
    *flags = BINDF_OFFLINEOPERATION;
    value->dwBindVerb = BINDVERB_GET;
    return S_OK;
}
static IInternetBindInfoVtbl info_table = {info_query, info_add, info_release, get_info, NULL};
static IInternetBindInfo info = {&info_table};

static int run(const WCHAR *name) {
    HMODULE module = LoadLibraryW(L"urlmon.dll");
    CHECK(module);
    __typeof__(&CoInternetGetSession) get = (void *)GetProcAddress(module, "CoInternetGetSession");
    __typeof__(&CreateUri) create_uri = (void *)GetProcAddress(module, "CreateUri");
    CHECK(get && create_uri);
    const IID priority_iid = {0x79eac9eb, 0xbaf9, 0x11ce, {0x8c, 0x82, 0, 0xaa, 0, 0x4b, 0xa9, 0x0b}};
    const IID ex_iid = {0xc7a98e66, 0x1010, 0x492c, {0xa1, 0xc8, 0xc8, 9, 0xe1, 0xf7, 0x59, 5}};
    WCHAR url[MAX_PATH + 10] = L"file:///";
    wcscat(url, name);
    for (WCHAR *p = url; *p; ++p)
        if (*p == '\\')
            *p = '/';
    IInternetSession *session = NULL;
    CHECK(get(0, &session, 0) == S_OK && session);
    protocol = (void *)session;
    CHECK(IInternetSession_CreateBinding(session, NULL, L"https://offline.invalid/", NULL, NULL, &protocol,
                                         0) == INET_E_UNKNOWN_PROTOCOL &&
          !protocol);
    IUri *uri = NULL;
    CHECK(create_uri(url, 0, 0, &uri) == S_OK && uri);
    for (unsigned step = 0; step != 3; ++step) {
        cancel = step == 2;
        progress = got_data = results = bad = 0;
        result = E_FAIL;
        CHECK(IInternetSession_CreateBinding(session, NULL, url, NULL, NULL, &protocol, 0) == S_OK &&
              protocol);
        IInternetPriority *priority = NULL;
        CHECK(IInternetProtocol_QueryInterface(protocol, &priority_iid, (void **)&priority) == S_OK &&
              priority);
        LONG p = -1;
        CHECK(IInternetPriority_GetPriority(priority, &p) == S_OK && !p);
        CHECK(IInternetPriority_SetPriority(priority, -43) == S_OK);
        CHECK(IInternetPriority_GetPriority(priority, &p) == S_OK && p == -43);
        CHECK(IInternetPriority_Release(priority) == 1);
        CHECK(IInternetProtocol_Terminate(protocol, 0) == E_FAIL);
        CHECK(IInternetProtocol_Start(protocol, url, &sink, &info, PI_FORCE_ASYNC, 0) == E_NOTIMPL);
        CHECK(IInternetProtocol_Start(protocol, url, NULL, &info, 0, 0) == E_INVALIDARG);
        if (step == 1) {
            IInternetProtocolEx *ex = NULL;
            CHECK(IInternetProtocol_QueryInterface(protocol, &ex_iid, (void **)&ex) == S_OK && ex);
            CHECK(IInternetProtocolEx_StartEx(ex, uri, &sink, &info, PI_SYNCHRONOUS, 0) == S_OK);
            CHECK(IInternetProtocolEx_Release(ex) == 1);
        } else {
            CHECK(IInternetProtocol_Start(protocol, url, &sink, &info, 0, 0) == (cancel ? E_ABORT : S_OK));
        }
        CHECK(!bad && sink_refs == 1 && info_refs == 1 && results == 1);
        if (cancel) {
            CHECK(result == E_ABORT && !got_data && progress == 3);
        } else {
            CHECK(result == S_OK && got_data == 1 && progress == 7);
            char bytes[9] = {0};
            ULONG got = 99;
            CHECK(IInternetProtocol_Read(protocol, bytes, sizeof(bytes), &got) == S_FALSE);
            CHECK(got == 3 && !memcmp(bytes, "tes", 3));
            CHECK(IInternetProtocol_Read(protocol, bytes, sizeof(bytes), &got) == S_FALSE && !got);
            CHECK(IInternetProtocol_UnlockRequest(protocol) == S_OK);
            CHECK(IInternetProtocol_Read(protocol, bytes, 1, &got) == INET_E_DATA_NOT_AVAILABLE && !got);
        }
        CHECK(!IInternetProtocol_Release(protocol));
    }
    CHECK(!IUri_Release(uri) && !IInternetSession_Release(session));
    CHECK(FreeLibrary(module));
    return 0;
}
int main(void) {
    WCHAR temp[MAX_PATH], name[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, temp) && GetTempFileNameW(temp, L"u12", 0, name));
    HANDLE h = CreateFileW(name, GENERIC_WRITE, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD n = 0;
    BOOL ok = WriteFile(h, "bytes", 5, &n, NULL) && n == 5;
    CHECK(CloseHandle(h));
    int ret = ok ? run(name) : 1;
    CHECK(DeleteFileW(name));
    CHECK(ret == 0);
    puts("PASS urlmon_protocol");
    return 0;
}
