// Offline URLMON test. All stream bytes come from a temporary guest file.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>
#define BIND(mod, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)

static ULONG refs = 1;
static unsigned started, stopped, delivered, progressed, bad, cancel_on_data;
static HRESULT last_result;
static IStream *retained;

static ULONG STDMETHODCALLTYPE retain(IBindStatusCallback *self) {
    (void)self;
    return ++refs;
}
static ULONG STDMETHODCALLTYPE release(IBindStatusCallback *self) {
    (void)self;
    return --refs;
}
static HRESULT STDMETHODCALLTYPE query(IBindStatusCallback *self, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 != 0 && iid->Data1 != 0x79eac9c1)
        return E_NOINTERFACE;
    *out = self;
    retain(self);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE begin(IBindStatusCallback *self, DWORD reserved, IBinding *binding) {
    (void)self;
    ++started;
    if (reserved != 0xff || !binding)
        ++bad;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE progress(IBindStatusCallback *self, ULONG n, ULONG total, ULONG status,
                                          LPCWSTR text) {
    (void)self;
    (void)text;
    if (status == BINDSTATUS_ENDDOWNLOADDATA && n == 5 && total == 5)
        ++progressed;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE stop(IBindStatusCallback *self, HRESULT hr, LPCWSTR error) {
    (void)self;
    (void)error;
    ++stopped;
    last_result = hr;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE info(IBindStatusCallback *self, DWORD *flags, BINDINFO *bind) {
    (void)self;
    if (!flags || !bind || bind->cbSize != sizeof(BINDINFO)) {
        ++bad;
        return E_FAIL;
    }
    *flags = 0;
    bind->dwBindVerb = BINDVERB_GET;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE data(IBindStatusCallback *self, DWORD flags, DWORD size, FORMATETC *fmt,
                                      STGMEDIUM *stg) {
    (void)self;
    ++delivered;
    if (size != 5 || !(flags & BSCF_LASTDATANOTIFICATION) || !fmt || fmt->tymed != TYMED_ISTREAM || !stg ||
        stg->tymed != TYMED_ISTREAM || !stg->pstm || retained) {
        ++bad;
        return E_FAIL;
    }
    if (cancel_on_data)
        return E_ABORT;
    retained = stg->pstm;
    IStream_AddRef(retained);
    return S_OK;
}
static IBindStatusCallbackVtbl table = {query,    retain, release, begin, NULL, NULL,
                                        progress, stop,   info,    data,  NULL};
static IBindStatusCallback sink = {&table};

static int verify(IStream *stream) {
    char buf[12] = {0};
    ULONG got = 0;
    CHECK(stream && IStream_Read(stream, buf, sizeof(buf), &got) == S_OK);
    CHECK(got == 5 && memcmp(buf, "bytes", 5) == 0);
    CHECK(IStream_Read(stream, buf, 1, &got) == S_FALSE && !got);
    LARGE_INTEGER offset;
    ULARGE_INTEGER pos;
    offset.QuadPart = -2;
    CHECK(IStream_Seek(stream, offset, STREAM_SEEK_END, &pos) == S_OK && pos.QuadPart == 3);
    CHECK(IStream_Read(stream, buf, 2, &got) == S_OK && got == 2 && !memcmp(buf, "es", 2));
    CHECK(IStream_Write(stream, "no", 2, &got) == STG_E_ACCESSDENIED);
    return 0;
}

static int run(const WCHAR *name) {
    HMODULE url = LoadLibraryW(L"urlmon.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(url && ole);
    BIND(url, URLOpenBlockingStreamW);
    BIND(url, URLOpenStreamW);
    BIND(url, URLOpenPullStreamW);
    BIND(url, URLOpenPullStreamA);
    BIND(url, CreateAsyncBindCtxEx);
    BIND(url, RevokeBindStatusCallback);
    BIND(url, CreateURLMoniker);
    BIND(ole, CreateBindCtx);
    const IID stream_iid = {0x0c, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    WCHAR text[MAX_PATH + 10] = L"file:///";
    wcscat(text, name);
    for (WCHAR *p = text; *p; ++p)
        if (*p == '\\')
            *p = '/';
    IStream *stream = NULL;
    CHECK(pURLOpenBlockingStreamW(NULL, text, &stream, 0, &sink) == S_OK);
    CHECK(!verify(stream) && !IStream_Release(stream));
    CHECK(started == 1 && stopped == 1 && !delivered && !bad && progressed == 1 && refs == 1);
    CHECK(pURLOpenStreamW(NULL, text, 0, &sink) == S_OK);
    CHECK(started == 2 && stopped == 2 && delivered == 1 && !bad && progressed == 2 && refs == 1);
    CHECK(!verify(retained) && !IStream_Release(retained));
    retained = NULL;

    IBindCtx *base = NULL, *ctx = NULL;
    CHECK(pCreateBindCtx(0, &base) == S_OK && base);
    CHECK(pCreateAsyncBindCtxEx(base, 0, &sink, NULL, &ctx, 0) == S_OK && ctx && ctx != base);
    BIND_OPTS opts = {sizeof(opts), 0, 0, 0};
    CHECK(IBindCtx_GetBindOptions(base, &opts) == S_OK &&
          opts.grfMode == (STGM_READWRITE | STGM_SHARE_EXCLUSIVE));
    IMoniker *moniker = NULL;
    CHECK(pCreateURLMoniker(NULL, text, &moniker) == S_OK && moniker);
    CHECK(IMoniker_BindToStorage(moniker, ctx, NULL, &stream_iid, (void **)&stream) == S_OK);
    CHECK(retained == stream && delivered == 2 && started == 3 && stopped == 3 && progressed == 3 && !bad);
    CHECK(last_result == S_OK && !verify(stream));
    IStream_Release(retained);
    CHECK(!IStream_Release(stream));
    CHECK(!IMoniker_Release(moniker));
    CHECK(pRevokeBindStatusCallback(ctx, &sink) == S_OK);
    CHECK(!IBindCtx_Release(ctx) && !IBindCtx_Release(base) && refs == 1);
    retained = NULL;
    CHECK(pURLOpenPullStreamA(NULL, NULL, 0, &sink) == E_INVALIDARG);
    CHECK(pURLOpenPullStreamW(NULL, text, 1, &sink) == E_INVALIDARG);
    CHECK(pURLOpenPullStreamW(NULL, text, 0, &sink) == S_OK);
    CHECK(retained && delivered == 3 && started == 4 && stopped == 4 && progressed == 4 && !bad);
    char part[7] = {0};
    ULONG n = 0;
    CHECK(IStream_Read(retained, part, 2, &n) == S_OK && n == 2 && !memcmp(part, "by", 2));
    CHECK(IStream_Read(retained, part, 6, &n) == S_OK && n == 3 && !memcmp(part, "tes", 3));
    CHECK(IStream_Read(retained, part, 1, &n) == S_FALSE && !n);
    CHECK(!IStream_Release(retained));
    retained = NULL;
    cancel_on_data = 1;
    CHECK(pURLOpenPullStreamW(NULL, text, 0, &sink) == E_ABORT);
    CHECK(!retained && last_result == E_ABORT && delivered == 4 && started == 5 && stopped == 5 && !bad);
    CHECK(refs == 1);
    CHECK(FreeLibrary(ole) && FreeLibrary(url));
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
    puts("PASS urlmon_stream");
    return 0;
}
