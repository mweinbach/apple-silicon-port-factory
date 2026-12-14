// Dynamic Win64 guest test for verified guest-local urlmon.dll retail exports:
//   CDLGetLongPathNameA (Wine 12 ordinal 1, named; retail ord 126, RVA 0xb4140)
//   CDLGetLongPathNameW (Wine 12 ordinal 2, named; retail ord 127, RVA 0xb4160)
//   GetMarkOfTheWeb     (retail ord 189, RVA 0xfa410)
//   PrivateCoInstall    (retail ord 212, RVA 0xb3e50)
//   URLDownloadA        (retail ord 229, RVA 0xe6e30)
//   URLDownloadW        (retail ord 234, RVA 0xe6e90)
//   UrlMkBuildVersion   (retail ord 242, RVA 0xa6d60)
//   ZonesReInit         (retail ord 247, RVA 0xfa8d0)
// Also checks that failure-only retail stubs (CoInternetGetProtocolFlags and
// GetClassURL, ICF-merged at RVA 0x7ef60 returning E_NOTIMPL) remain distinct
// export thunks and are not invoked.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define HR_CS_E_PACKAGE_NOTFOUND        ((HRESULT)0x80040164u)
#define HR_INET_E_INVALID_URL           ((HRESULT)0x800C0002u)
#define HR_INET_E_RESOURCE_NOT_FOUND    ((HRESULT)0x800C0005u)
#define HR_INET_E_DOWNLOAD_FAILURE      ((HRESULT)0x800C0008u)
#define HR_INET_E_CODE_INSTALL_SUPPR    ((HRESULT)0x800C0400u)

#ifndef E_ABORT
#define E_ABORT ((HRESULT)0x80004004u)
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif

typedef DWORD   (WINAPI *fn_CDLGetLongPathNameA)(LPSTR, LPCSTR, DWORD);
typedef DWORD   (WINAPI *fn_CDLGetLongPathNameW)(LPWSTR, LPCWSTR, DWORD);
typedef HRESULT (WINAPI *fn_GetMarkOfTheWeb)(LPCSTR, LPCSTR, DWORD, LPSTR *);
typedef HRESULT (WINAPI *fn_PrivateCoInstall)(void *, DWORD, const void *, const void *, LPWSTR);
typedef HRESULT (WINAPI *fn_URLDownloadA)(void *, LPCSTR, DWORD, void *, DWORD);
typedef HRESULT (WINAPI *fn_URLDownloadW)(void *, LPCWSTR, DWORD, void *, DWORD);
typedef DWORD   (WINAPI *fn_UrlMkBuildVersion)(void);
typedef HRESULT (WINAPI *fn_ZonesReInit)(DWORD);
typedef BOOL    (WINAPI *fn_IsInternetESCEnabledLocal)(void);
typedef HRESULT (WINAPI *fn_CreateURLMonikerEx)(void *, LPCWSTR, void **, DWORD);
typedef HRESULT (WINAPI *fn_RegisterMediaTypeClass)(void *, UINT, const LPCSTR *, const GUID *, DWORD);

typedef HRESULT (WINAPI *fn_CreateBindCtx)(DWORD, void **);
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);

typedef LONG (WINAPI *fn_RegSetKeyValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD, LPCVOID, DWORD);
typedef LONG (WINAPI *fn_RegDeleteKeyValueW)(HKEY, LPCWSTR, LPCWSTR);
typedef LONG (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);

typedef HRESULT (WINAPI *fn_IStreamRead)(void *, void *, ULONG, ULONG *);
typedef ULONG   (WINAPI *fn_IUnknownRelease)(void *);

static const GUID kIidUnknown =
    { 0x00000000u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidClassFactory =
    { 0x00000001u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidStream =
    { 0x0000000Cu, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidOleObject =
    { 0x00000112u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidServiceProvider =
    { 0x6D5140C1u, 0x7436u, 0x11CEu, { 0x80, 0x34, 0x00, 0xAA, 0x00, 0x60, 0x09, 0xFA } };
static const GUID kIidBindStatusCallback =
    { 0x79EAC9C1u, 0xBAF9u, 0x11CEu, { 0x8C, 0x82, 0x00, 0xAA, 0x00, 0x4B, 0xA9, 0x0B } };
static const GUID kIidBindHost =
    { 0xFC4801A1u, 0x2BA9u, 0x11CFu, { 0xA2, 0x29, 0x00, 0xAA, 0x00, 0x3D, 0x73, 0x52 } };
static const GUID kIidObjectWithSite =
    { 0xFC4801A3u, 0x2BA9u, 0x11CFu, { 0xA2, 0x29, 0x00, 0xAA, 0x00, 0x3D, 0x73, 0x52 } };
static const GUID kClsidGuestFactory =
    { 0x7B214E90u, 0x51AAu, 0x4C33u, { 0x8E, 0x12, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x09 } };

static fn_UrlMkBuildVersion g_build_version = NULL;
static fn_CreateURLMonikerEx g_create_moniker_ex = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static void com_release(void *obj) {
    if (!obj) return;
    void *const *vtbl = *(void *const *const *)obj;
    fn_IUnknownRelease rel = (fn_IUnknownRelease)vtbl[2];
    rel(obj);
}

// ---- Guest IClassFactory for PrivateCoInstall ----

typedef struct {
    void *const *vtbl;
    LONG refs;
    int qi_calls;
    DWORD reentrant_version;
} GuestFactory;

static HRESULT WINAPI gf_qi(void *self, const GUID *iid, void **out) {
    GuestFactory *f = (GuestFactory *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    f->qi_calls++;
    if (g_build_version) {
        f->reentrant_version = g_build_version();
    }
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidClassFactory)) {
        f->refs++;
        *out = f;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gf_addref(void *self) { return (ULONG)++((GuestFactory *)self)->refs; }
static ULONG WINAPI gf_release(void *self) { return (ULONG)--((GuestFactory *)self)->refs; }
static HRESULT WINAPI gf_create(void *self, void *outer, const GUID *iid, void **out) {
    (void)self; (void)outer; (void)iid;
    if (out) *out = NULL;
    return E_NOTIMPL;
}
static HRESULT WINAPI gf_lock(void *self, BOOL lock) {
    (void)self; (void)lock;
    return S_OK;
}
static void *const kGuestFactoryVtbl[5] = {
    (void *)gf_qi, (void *)gf_addref, (void *)gf_release, (void *)gf_create, (void *)gf_lock
};

// ---- Guest IBindStatusCallback for URLDownloadA/W ----

typedef struct {
    void *const *vtbl;
    LONG refs;
    int started;
    int progress_calls;
    int data_calls;
    int stopped;
    HRESULT stop_hr;
    int abort_on_progress;
    DWORD reentrant_version;
    char payload[64];
    size_t payload_len;
} GuestBsc;

static HRESULT WINAPI bsc_qi(void *self, const GUID *iid, void **out) {
    GuestBsc *b = (GuestBsc *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidBindStatusCallback)) {
        b->refs++;
        *out = b;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI bsc_addref(void *self) { return (ULONG)++((GuestBsc *)self)->refs; }
static ULONG WINAPI bsc_release(void *self) { return (ULONG)--((GuestBsc *)self)->refs; }
static HRESULT WINAPI bsc_on_start(void *self, DWORD reserved, void *binding) {
    (void)reserved; (void)binding;
    ((GuestBsc *)self)->started++;
    return S_OK;
}
static HRESULT WINAPI bsc_get_priority(void *self, LONG *prio) {
    (void)self;
    if (prio) *prio = 0;
    return S_OK;
}
static HRESULT WINAPI bsc_on_low_res(void *self, DWORD reserved) {
    (void)self; (void)reserved;
    return S_OK;
}
static HRESULT WINAPI bsc_on_progress(
    void *self,
    ULONG cur,
    ULONG max_v,
    ULONG status_code,
    LPCWSTR status_text
) {
    (void)cur; (void)max_v; (void)status_code; (void)status_text;
    GuestBsc *b = (GuestBsc *)self;
    b->progress_calls++;
    if (g_build_version) {
        b->reentrant_version = g_build_version();
    }
    return b->abort_on_progress ? E_ABORT : S_OK;
}
static HRESULT WINAPI bsc_on_stop(void *self, HRESULT hr, LPCWSTR err) {
    (void)err;
    GuestBsc *b = (GuestBsc *)self;
    b->stopped++;
    b->stop_hr = hr;
    return S_OK;
}
static HRESULT WINAPI bsc_get_bind_info(void *self, DWORD *grf, void *bind_info) {
    (void)self; (void)bind_info;
    if (grf) *grf = 0;
    return S_OK;
}
static HRESULT WINAPI bsc_on_data(
    void *self,
    DWORD flags,
    DWORD size,
    void *fmt,
    const uint64_t *stg
) {
    (void)flags; (void)size; (void)fmt;
    GuestBsc *b = (GuestBsc *)self;
    b->data_calls++;
    if (stg && stg[1]) {
        void *stream = (void *)(uintptr_t)stg[1];
        void *const *vtbl = *(void *const *const *)stream;
        fn_IStreamRead read_fn = (fn_IStreamRead)vtbl[3];
        ULONG got = 0;
        if (b->payload_len < sizeof(b->payload) - 1) {
            HRESULT hr = read_fn(
                stream,
                b->payload + b->payload_len,
                (ULONG)(sizeof(b->payload) - 1 - b->payload_len),
                &got
            );
            if (SUCCEEDED(hr) && got > 0) {
                b->payload_len += got;
                b->payload[b->payload_len] = '\0';
            }
        }
    }
    return S_OK;
}
static HRESULT WINAPI bsc_on_object(void *self, const GUID *iid, void *unk) {
    (void)self; (void)iid; (void)unk;
    return S_OK;
}
static void *const kGuestBscVtbl[11] = {
    (void *)bsc_qi,
    (void *)bsc_addref,
    (void *)bsc_release,
    (void *)bsc_on_start,
    (void *)bsc_get_priority,
    (void *)bsc_on_low_res,
    (void *)bsc_on_progress,
    (void *)bsc_on_stop,
    (void *)bsc_get_bind_info,
    (void *)bsc_on_data,
    (void *)bsc_on_object,
};

// ---- Guest IStream + IBindHost + IServiceProvider + IOleObject + IObjectWithSite ----

typedef struct {
    void *const *vtbl;
    LONG refs;
} GuestDummyStream;

static HRESULT WINAPI ds_qi(void *self, const GUID *iid, void **out) {
    GuestDummyStream *s = (GuestDummyStream *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidStream)) {
        s->refs++;
        *out = s;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI ds_addref(void *self) { return (ULONG)++((GuestDummyStream *)self)->refs; }
static ULONG WINAPI ds_release(void *self) { return (ULONG)--((GuestDummyStream *)self)->refs; }
static void *const kDummyStreamVtbl[3] = {
    (void *)ds_qi, (void *)ds_addref, (void *)ds_release
};

typedef struct {
    void *const *vtbl;
    LONG refs;
    int create_calls;
    int bind_calls;
    int saw_cb;
    WCHAR last_url[256];
    GuestDummyStream *stream;
} GuestBindHost;

static HRESULT WINAPI bh_qi(void *self, const GUID *iid, void **out) {
    GuestBindHost *h = (GuestBindHost *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidBindHost)) {
        h->refs++;
        *out = h;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI bh_addref(void *self) { return (ULONG)++((GuestBindHost *)self)->refs; }
static ULONG WINAPI bh_release(void *self) { return (ULONG)--((GuestBindHost *)self)->refs; }
static HRESULT WINAPI bh_create_moniker(
    void *self,
    LPCWSTR name,
    void *pbc,
    void **ppmk,
    DWORD reserved
) {
    (void)pbc; (void)reserved;
    GuestBindHost *h = (GuestBindHost *)self;
    h->create_calls++;
    if (name) {
        wcsncpy(h->last_url, name, 255);
        h->last_url[255] = 0;
    }
    return g_create_moniker_ex(NULL, name, ppmk, 1u);
}
static HRESULT WINAPI bh_bind_storage(
    void *self,
    void *pmk,
    void *pbc,
    void *bsc,
    const GUID *riid,
    void **ppv
) {
    (void)pmk; (void)pbc;
    GuestBindHost *h = (GuestBindHost *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!guid_eq(riid, &kIidStream)) return E_NOINTERFACE;
    h->bind_calls++;
    h->saw_cb = (bsc != NULL);
    h->stream->refs++;
    *ppv = h->stream;
    return S_OK;
}
static void *const kBindHostVtbl[5] = {
    (void *)bh_qi,
    (void *)bh_addref,
    (void *)bh_release,
    (void *)bh_create_moniker,
    (void *)bh_bind_storage,
};

typedef struct {
    void *const *vtbl;
    LONG refs;
    GuestBindHost *host;
} GuestSp;

static HRESULT WINAPI sp_qi(void *self, const GUID *iid, void **out) {
    GuestSp *s = (GuestSp *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidServiceProvider)) {
        s->refs++;
        *out = s;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI sp_addref(void *self) { return (ULONG)++((GuestSp *)self)->refs; }
static ULONG WINAPI sp_release(void *self) { return (ULONG)--((GuestSp *)self)->refs; }
static HRESULT WINAPI sp_query_service(
    void *self,
    const GUID *sid,
    const GUID *iid,
    void **out
) {
    GuestSp *s = (GuestSp *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(sid, &kIidBindHost) && guid_eq(iid, &kIidBindHost)) {
        s->host->refs++;
        *out = s->host;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static void *const kSpVtbl[4] = {
    (void *)sp_qi, (void *)sp_addref, (void *)sp_release, (void *)sp_query_service
};

typedef struct {
    void *const *vtbl;
    LONG refs;
    GuestSp *sp;
} GuestSiteWrapper;

static HRESULT WINAPI ole_qi(void *self, const GUID *iid, void **out) {
    GuestSiteWrapper *w = (GuestSiteWrapper *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidOleObject)) {
        w->refs++;
        *out = w;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI wrap_addref(void *self) { return (ULONG)++((GuestSiteWrapper *)self)->refs; }
static ULONG WINAPI wrap_release(void *self) { return (ULONG)--((GuestSiteWrapper *)self)->refs; }
static HRESULT WINAPI ole_set_client_site(void *self, void *site) {
    (void)self; (void)site;
    return S_OK;
}
static HRESULT WINAPI ole_get_client_site(void *self, void **out) {
    GuestSiteWrapper *w = (GuestSiteWrapper *)self;
    if (!out) return E_POINTER;
    w->sp->refs++;
    *out = w->sp;
    return S_OK;
}
static void *const kOleObjVtbl[5] = {
    (void *)ole_qi,
    (void *)wrap_addref,
    (void *)wrap_release,
    (void *)ole_set_client_site,
    (void *)ole_get_client_site,
};

static HRESULT WINAPI ows_qi(void *self, const GUID *iid, void **out) {
    GuestSiteWrapper *w = (GuestSiteWrapper *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidObjectWithSite)) {
        w->refs++;
        *out = w;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static HRESULT WINAPI ows_set_site(void *self, void *site) {
    (void)self; (void)site;
    return S_OK;
}
static HRESULT WINAPI ows_get_site(void *self, const GUID *iid, void **out) {
    GuestSiteWrapper *w = (GuestSiteWrapper *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidServiceProvider)) {
        w->sp->refs++;
        *out = w->sp;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static void *const kOwsVtbl[5] = {
    (void *)ows_qi,
    (void *)wrap_addref,
    (void *)wrap_release,
    (void *)ows_set_site,
    (void *)ows_get_site,
};

static void wcat2(WCHAR *dst, LPCWSTR a, LPCWSTR b) {
    wcscpy(dst, a);
    wcscat(dst, b);
}

static void path_to_file_url_w(const WCHAR *dos, WCHAR *out, size_t cap) {
    wcscpy(out, L"file:///");
    size_t pos = wcslen(out);
    for (size_t i = 0; dos[i] != 0 && pos + 1 < cap; i++) {
        out[pos++] = (dos[i] == L'\\') ? L'/' : dos[i];
    }
    out[pos] = 0;
}

static void wide_to_ascii(const WCHAR *src, char *dst, size_t cap) {
    size_t i = 0;
    while (src[i] != 0 && i + 1 < cap) {
        dst[i] = (char)(src[i] & 0x7fu);
        i++;
    }
    dst[i] = '\0';
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE urlmon = LoadLibraryW(L"urlmon.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 && urlmon && ole32 && advapi);
    CHECK(is_port_builtin(k32) && is_port_builtin(urlmon));
    CHECK(is_port_builtin(ole32) && is_port_builtin(advapi));

    GET(urlmon, fn_CDLGetLongPathNameA, CDLGetLongPathNameA);
    GET(urlmon, fn_CDLGetLongPathNameW, CDLGetLongPathNameW);
    GET(urlmon, fn_GetMarkOfTheWeb, GetMarkOfTheWeb);
    GET(urlmon, fn_PrivateCoInstall, PrivateCoInstall);
    GET(urlmon, fn_URLDownloadA, URLDownloadA);
    GET(urlmon, fn_URLDownloadW, URLDownloadW);
    GET(urlmon, fn_UrlMkBuildVersion, UrlMkBuildVersion);
    GET(urlmon, fn_ZonesReInit, ZonesReInit);
    GET(urlmon, fn_CreateURLMonikerEx, CreateURLMonikerEx);
    GET(urlmon, fn_RegisterMediaTypeClass, RegisterMediaTypeClass);

    g_build_version = pUrlMkBuildVersion;
    g_create_moniker_ex = pCreateURLMonikerEx;

    /* Wine 12 ordinals 1 and 2 must match the named CDLGetLongPathNameA/W exports. */
    void *ord1 = (void *)GetProcAddress(urlmon, MAKEINTRESOURCEA(1));
    void *ord2 = (void *)GetProcAddress(urlmon, MAKEINTRESOURCEA(2));
    CHECK(ord1 == (void *)pCDLGetLongPathNameA);
    CHECK(ord2 == (void *)pCDLGetLongPathNameW);

    fn_IsInternetESCEnabledLocal pIsEsc =
        (fn_IsInternetESCEnabledLocal)(void *)GetProcAddress(urlmon, MAKEINTRESOURCEA(108));
    CHECK(pIsEsc != NULL);

    /* Withheld failure-only retail stubs stay distinct export thunks (never called). */
    FARPROC fp_proto = GetProcAddress(urlmon, "CoInternetGetProtocolFlags");
    FARPROC fp_class = GetProcAddress(urlmon, "GetClassURL");
    CHECK(fp_proto != NULL && fp_class != NULL);
    CHECK((void *)fp_proto != (void *)pUrlMkBuildVersion);
    CHECK((void *)fp_class != (void *)pUrlMkBuildVersion);

    GET(ole32, fn_CreateBindCtx, CreateBindCtx);
    GET(ole32, fn_CoRegisterClassObject, CoRegisterClassObject);
    GET(ole32, fn_CoRevokeClassObject, CoRevokeClassObject);

    GET(advapi, fn_RegSetKeyValueW, RegSetKeyValueW);
    GET(advapi, fn_RegDeleteKeyValueW, RegDeleteKeyValueW);
    GET(advapi, fn_RegDeleteKeyW, RegDeleteKeyW);

    /* ---- 1. UrlMkBuildVersion ---- */
    CHECK(pUrlMkBuildVersion() == 0x00170001u);

    /* ---- 2. CDLGetLongPathNameA / CDLGetLongPathNameW ---- */
    WCHAR temp_root[MAX_PATH];
    DWORD temp_len = GetTempPathW(MAX_PATH, temp_root);
    CHECK(temp_len > 0 && temp_len < MAX_PATH - 64);

    WCHAR base_dir[MAX_PATH];
    WCHAR sub_dir[MAX_PATH];
    WCHAR file_exact[MAX_PATH];
    WCHAR file_lower[MAX_PATH];
    wcat2(base_dir, temp_root, L"UrlMonRetailTest");
    wcat2(sub_dir, base_dir, L"\\SubDir");
    wcat2(file_exact, sub_dir, L"\\Sample.txt");
    wcat2(file_lower, base_dir, L"\\subdir\\sample.txt");

    CreateDirectoryW(base_dir, NULL);
    CreateDirectoryW(sub_dir, NULL);
    HANDLE hf = CreateFileW(
        file_exact, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    CHECK(hf != INVALID_HANDLE_VALUE);
    const char sample_body[] = "guest-url-download-ok";
    DWORD written = 0;
    CHECK(WriteFile(hf, sample_body, (DWORD)(sizeof(sample_body) - 1), &written, NULL));
    CHECK(written == sizeof(sample_body) - 1);
    CloseHandle(hf);

    /* Negative CDLGetLongPathNameA/W checks. */
    SetLastError(ERROR_SUCCESS);
    CHECK(pCDLGetLongPathNameA(NULL, NULL, 0) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(ERROR_SUCCESS);
    CHECK(pCDLGetLongPathNameW(NULL, NULL, 0) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(ERROR_SUCCESS);
    CHECK(pCDLGetLongPathNameW(NULL, (LPCWSTR)(uintptr_t)0x1000, 0) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    char file_exact_a[MAX_PATH];
    char file_lower_a[MAX_PATH];
    wide_to_ascii(file_exact, file_exact_a, sizeof(file_exact_a));
    wide_to_ascii(file_lower, file_lower_a, sizeof(file_lower_a));

    /* Swapped parameter order: (lpszLongPath, lpszShortPath, cchBuffer). */
    DWORD need_a = pCDLGetLongPathNameA(NULL, file_lower_a, 0);
    CHECK(need_a == (DWORD)strlen(file_exact_a) + 1u);
    SetLastError(ERROR_SUCCESS);
    CHECK(pCDLGetLongPathNameA((LPSTR)(uintptr_t)0x1000, file_lower_a, need_a) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);

    BYTE odd_a[MAX_PATH + 4];
    memset(odd_a, 0x5A, sizeof(odd_a));
    DWORD got_a = pCDLGetLongPathNameA((LPSTR)(odd_a + 1), file_lower_a, need_a);
    CHECK(got_a == need_a - 1u);
    CHECK(strcmp((const char *)(odd_a + 1), file_exact_a) == 0);
    CHECK(odd_a[0] == 0x5A && odd_a[1 + need_a] == 0x5A);

    /* In-place aliasing for ANSI. */
    char alias_a[MAX_PATH];
    strcpy(alias_a, file_lower_a);
    CHECK(pCDLGetLongPathNameA(alias_a, alias_a, (DWORD)sizeof(alias_a)) == need_a - 1u);
    CHECK(strcmp(alias_a, file_exact_a) == 0);

    /* Wide with unaligned (+1) input and output buffers. */
    size_t lower_w_units = wcslen(file_lower) + 1;
    BYTE odd_in_w[MAX_PATH * 2 + 4];
    memset(odd_in_w, 0x33, sizeof(odd_in_w));
    memcpy(odd_in_w + 1, file_lower, lower_w_units * 2);
    DWORD need_w = pCDLGetLongPathNameW(NULL, (LPCWSTR)(const void *)(odd_in_w + 1), 0);
    CHECK(need_w == (DWORD)wcslen(file_exact) + 1u);

    BYTE odd_out_w[MAX_PATH * 2 + 4];
    memset(odd_out_w, 0xA5, sizeof(odd_out_w));
    DWORD got_w = pCDLGetLongPathNameW(
        (LPWSTR)(void *)(odd_out_w + 1),
        (LPCWSTR)(const void *)(odd_in_w + 1),
        need_w
    );
    CHECK(got_w == need_w - 1u);
    WCHAR aligned_out_w[MAX_PATH];
    memcpy(aligned_out_w, odd_out_w + 1, (size_t)need_w * 2);
    CHECK(wcscmp(aligned_out_w, file_exact) == 0);
    CHECK(odd_out_w[0] == 0xA5 && odd_out_w[1 + need_w * 2] == 0xA5);

    /* ---- 3. ZonesReInit ---- */
    const WCHAR *pol_key =
        L"Software\\Policies\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
    const WCHAR *pol_val = L"Security_HKLM_only";
    const WCHAR *zm_key =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\\ZoneMap";
    const WCHAR *esc_val = L"IEHarden";

    CHECK(pZonesReInit(0) == S_OK);
    BOOL esc_before = pIsEsc();
    DWORD esc_toggled = esc_before ? 0u : 1u;
    CHECK(pRegSetKeyValueW(HKEY_CURRENT_USER, zm_key, esc_val, REG_DWORD, &esc_toggled, 4) == 0);
    /* Cached value stays unchanged until ZonesReInit flushes the zones cache. */
    CHECK(pIsEsc() == esc_before);
    DWORD hklm_only = 1u;
    CHECK(pRegSetKeyValueW(HKEY_LOCAL_MACHINE, pol_key, pol_val, REG_DWORD, &hklm_only, 4) == 0);
    CHECK(pZonesReInit(0) == S_OK);
    CHECK(pIsEsc() == (BOOL)esc_toggled);

    pRegDeleteKeyValueW(HKEY_LOCAL_MACHINE, pol_key, pol_val);
    pRegDeleteKeyValueW(HKEY_CURRENT_USER, zm_key, esc_val);
    CHECK(pZonesReInit(0) == S_OK);

    /* ---- 4. GetMarkOfTheWeb ---- */
    CHECK(pGetMarkOfTheWeb("http://example.com/", NULL, 0, NULL) == E_POINTER);
    CHECK(pGetMarkOfTheWeb("http://example.com/", NULL, 0, (LPSTR *)(uintptr_t)0x1000) == E_POINTER);

    BYTE odd_motw[sizeof(LPSTR) + 4];
    memset(odd_motw, 0x77, sizeof(odd_motw));
    LPSTR *p_motw = (LPSTR *)(void *)(odd_motw + 1);
    LPSTR sentinel_ptr = (LPSTR)(uintptr_t)0xdeadbeefULL;
    memcpy(p_motw, &sentinel_ptr, sizeof(sentinel_ptr));
    CHECK(pGetMarkOfTheWeb(NULL, NULL, 0, p_motw) == E_INVALIDARG);
    LPSTR got_ptr = NULL;
    memcpy(&got_ptr, p_motw, sizeof(got_ptr));
    CHECK(got_ptr == NULL);
    CHECK(pGetMarkOfTheWeb((LPCSTR)(uintptr_t)0x1000, NULL, 0, p_motw) == E_INVALIDARG);

    CHECK(pGetMarkOfTheWeb("http://example.com/page.html", NULL, 0, p_motw) == S_OK);
    memcpy(&got_ptr, p_motw, sizeof(got_ptr));
    CHECK(got_ptr != NULL);
    CHECK(strcmp(got_ptr, "<!-- saved from url=(0028)http://example.com/page.html -->\r\n") == 0);
    CHECK(LocalFree(got_ptr) == NULL);
    CHECK(odd_motw[0] == 0x77 && odd_motw[1 + sizeof(LPSTR)] == 0x77);

    CHECK(
        pGetMarkOfTheWeb(
            "https://alice:secret@Example.COM/docs/index.html?token=42#top",
            NULL,
            0,
            p_motw
        ) == S_OK
    );
    memcpy(&got_ptr, p_motw, sizeof(got_ptr));
    CHECK(got_ptr != NULL);
    CHECK(
        strcmp(
            got_ptr,
            "<!-- saved from url=(0061)https://example.com/docs/index.html -->\r\n"
        ) == 0
    );
    CHECK(LocalFree(got_ptr) == NULL);

    CHECK(
        pGetMarkOfTheWeb(
            "ftp://bob:pw@files.example.org/pub/a.zip#sec",
            NULL,
            0,
            p_motw
        ) == S_OK
    );
    memcpy(&got_ptr, p_motw, sizeof(got_ptr));
    CHECK(got_ptr != NULL);
    CHECK(
        strcmp(
            got_ptr,
            "<!-- saved from url=(0044)ftp://files.example.org/pub/a.zip -->\r\n"
        ) == 0
    );
    CHECK(LocalFree(got_ptr) == NULL);

    CHECK(pGetMarkOfTheWeb("about:internet", NULL, 0, p_motw) == S_OK);
    memcpy(&got_ptr, p_motw, sizeof(got_ptr));
    CHECK(got_ptr != NULL);
    CHECK(strcmp(got_ptr, "<!-- saved from url=(0014)about:internet -->\r\n") == 0);
    CHECK(LocalFree(got_ptr) == NULL);

    /* ---- 5. PrivateCoInstall ---- */
    CHECK(pPrivateCoInstall(NULL, 0, NULL, NULL, NULL) == E_INVALIDARG);
    CHECK(pPrivateCoInstall(NULL, 0, (const void *)(uintptr_t)0x1000, NULL, NULL) == E_INVALIDARG);

    BYTE odd_spec[28];
    memset(odd_spec, 0x44, sizeof(odd_spec));
    uint32_t tyspec = 7u;
    memcpy(odd_spec + 1, &tyspec, 4);
    CHECK(pPrivateCoInstall(NULL, 0, odd_spec + 1, NULL, NULL) == E_INVALIDARG);

    tyspec = 0u; /* TYSPEC_CLSID */
    memcpy(odd_spec + 1, &tyspec, 4);
    memcpy(odd_spec + 9, &kClsidGuestFactory, sizeof(GUID));
    CHECK(pPrivateCoInstall(NULL, 0x400u, odd_spec + 1, NULL, NULL) == HR_CS_E_PACKAGE_NOTFOUND);

    WCHAR remote_cab[] = L"https://packages.invalid/ctrl.cab";
    CHECK(
        pPrivateCoInstall(NULL, 0x400u, odd_spec + 1, NULL, remote_cab)
        == HR_INET_E_CODE_INSTALL_SUPPR
    );
    WCHAR bad_cab[] = L"not-a-valid-url";
    CHECK(pPrivateCoInstall(NULL, 0, NULL, NULL, bad_cab) == HR_INET_E_INVALID_URL);

    /* Register live guest IClassFactory and exercise CLSID, PROGID, MIMETYPE, and version checks. */
    GuestFactory gf = { kGuestFactoryVtbl, 1, 0, 0 };
    DWORD reg_cookie = 0;
    CHECK(pCoRegisterClassObject(&kClsidGuestFactory, &gf, 1u, 1u, &reg_cookie) == S_OK);
    CHECK(reg_cookie != 0);

    CHECK(pPrivateCoInstall(NULL, 0x400u, odd_spec + 1, NULL, remote_cab) == S_OK);
    CHECK(gf.qi_calls >= 1 && gf.reentrant_version == 0x00170001u);

    /* Unaligned QUERYCONTEXT with Active Setup version check. */
    BYTE odd_q[36];
    memset(odd_q, 0x99, sizeof(odd_q));
    uint32_t zero_ctx = 0u;
    memcpy(odd_q + 1, &zero_ctx, 4);
    CHECK(pPrivateCoInstall(NULL, 0, odd_spec + 1, odd_q + 1, NULL) == E_INVALIDARG);

    uint32_t ctx_inproc = 1u;
    uint32_t ver_hi = 0x00020000u;
    uint32_t ver_lo = 0x00000005u;
    memcpy(odd_q + 1, &ctx_inproc, 4);
    memcpy(odd_q + 1 + 24, &ver_hi, 4);
    memcpy(odd_q + 1 + 28, &ver_lo, 4);
    CHECK(pPrivateCoInstall(NULL, 0, odd_spec + 1, odd_q + 1, NULL) == HR_CS_E_PACKAGE_NOTFOUND);

    const WCHAR *as_key =
        L"Software\\Microsoft\\Active Setup\\Installed Components\\{7B214E90-51AA-4C33-8E12-AABBCCDDEE09}";
    DWORD installed = 1u;
    const WCHAR *ver_str = L"2,0,0,5";
    CHECK(pRegSetKeyValueW(HKEY_LOCAL_MACHINE, as_key, L"IsInstalled", REG_DWORD, &installed, 4) == 0);
    CHECK(
        pRegSetKeyValueW(
            HKEY_LOCAL_MACHINE, as_key, L"Version", REG_SZ, ver_str, (DWORD)((wcslen(ver_str) + 1) * 2)
        ) == 0
    );
    CHECK(pPrivateCoInstall(NULL, 0x400u, odd_spec + 1, odd_q + 1, NULL) == S_OK);
    CHECK(odd_q[0] == 0x99 && odd_q[33] == 0x99);

    /* Higher requested version fails with CS_E_PACKAGE_NOTFOUND. */
    uint32_t too_high = 0x00030000u;
    memcpy(odd_q + 1 + 24, &too_high, 4);
    CHECK(pPrivateCoInstall(NULL, 0, odd_spec + 1, odd_q + 1, NULL) == HR_CS_E_PACKAGE_NOTFOUND);
    memcpy(odd_q + 1 + 24, &ver_hi, 4);

    /* TYSPEC_PROGID with braced CLSID string. */
    const WCHAR *clsid_str = L"{7B214E90-51AA-4C33-8E12-AABBCCDDEE09}";
    tyspec = 3u;
    memcpy(odd_spec + 1, &tyspec, 4);
    memcpy(odd_spec + 9, &clsid_str, sizeof(clsid_str));
    CHECK(pPrivateCoInstall(NULL, 0, odd_spec + 1, odd_q + 1, NULL) == S_OK);

    /* TYSPEC_MIMETYPE resolved through a native IBindCtx + RegisterMediaTypeClass. */
    void *pbc = NULL;
    CHECK(pCreateBindCtx(0, &pbc) == S_OK && pbc != NULL);
    LPCSTR mime_a = "application/x-zero-urlmon-retail";
    CHECK(pRegisterMediaTypeClass(pbc, 1u, &mime_a, &kClsidGuestFactory, 0) == S_OK);
    const WCHAR *mime_w = L"application/x-zero-urlmon-retail";
    tyspec = 2u;
    memcpy(odd_spec + 1, &tyspec, 4);
    memcpy(odd_spec + 9, &mime_w, sizeof(mime_w));
    CHECK(pPrivateCoInstall(pbc, 0, odd_spec + 1, odd_q + 1, NULL) == S_OK);
    com_release(pbc);

    CHECK(pCoRevokeClassObject(reg_cookie) == S_OK);
    CHECK(gf.refs == 1);
    pRegDeleteKeyValueW(HKEY_LOCAL_MACHINE, as_key, L"IsInstalled");
    pRegDeleteKeyValueW(HKEY_LOCAL_MACHINE, as_key, L"Version");
    pRegDeleteKeyW(HKEY_LOCAL_MACHINE, as_key);

    /* ---- 6. URLDownloadW / URLDownloadA ---- */
    WCHAR file_url_w[MAX_PATH + 16];
    char file_url_a[MAX_PATH + 16];
    path_to_file_url_w(file_exact, file_url_w, MAX_PATH + 16);
    wide_to_ascii(file_url_w, file_url_a, sizeof(file_url_a));

    /* Negative validation. */
    CHECK(pURLDownloadW(NULL, NULL, 0, NULL, 0) == E_INVALIDARG);
    CHECK(pURLDownloadA(NULL, NULL, 0, NULL, 0) == E_INVALIDARG);
    CHECK(pURLDownloadW(NULL, (LPCWSTR)(uintptr_t)0x1000, 0, NULL, 0) == E_INVALIDARG);
    CHECK(pURLDownloadW(NULL, file_url_w, 0, NULL, 0) == E_INVALIDARG);
    CHECK(pURLDownloadW((void *)(uintptr_t)0x1000, file_url_w, 0, NULL, 0) == E_INVALIDARG);

    /* Positive URLDownloadW: local file stream + reentrant IBindStatusCallback. */
    GuestBsc bsc_w;
    memset(&bsc_w, 0, sizeof(bsc_w));
    bsc_w.vtbl = kGuestBscVtbl;
    bsc_w.refs = 1;
    CHECK(pURLDownloadW(NULL, file_url_w, 0, &bsc_w, 0) == S_OK);
    CHECK(bsc_w.started == 1 && bsc_w.progress_calls >= 2 && bsc_w.data_calls == 1);
    CHECK(bsc_w.stopped == 1 && bsc_w.stop_hr == S_OK);
    CHECK(bsc_w.reentrant_version == 0x00170001u);
    CHECK(strcmp(bsc_w.payload, sample_body) == 0);
    CHECK(bsc_w.refs == 1);

    /* Positive URLDownloadA: ANSI file URL delegates to URLDownloadW. */
    GuestBsc bsc_a;
    memset(&bsc_a, 0, sizeof(bsc_a));
    bsc_a.vtbl = kGuestBscVtbl;
    bsc_a.refs = 1;
    CHECK(pURLDownloadA(NULL, file_url_a, 0, &bsc_a, 0) == S_OK);
    CHECK(bsc_a.started == 1 && bsc_a.data_calls == 1 && bsc_a.stop_hr == S_OK);
    CHECK(strcmp(bsc_a.payload, sample_body) == 0);
    CHECK(bsc_a.refs == 1);

    /* Reentrant callback abort returns E_ABORT cleanly. */
    GuestBsc bsc_abort;
    memset(&bsc_abort, 0, sizeof(bsc_abort));
    bsc_abort.vtbl = kGuestBscVtbl;
    bsc_abort.refs = 1;
    bsc_abort.abort_on_progress = 1;
    CHECK(pURLDownloadW(NULL, file_url_w, 0, &bsc_abort, 0) == E_ABORT);
    CHECK(bsc_abort.stopped == 1 && bsc_abort.stop_hr == E_ABORT);
    CHECK(bsc_abort.refs == 1);

    /* Missing local file & offline remote URL fail cleanly with zero network access. */
    GuestBsc bsc_err;
    memset(&bsc_err, 0, sizeof(bsc_err));
    bsc_err.vtbl = kGuestBscVtbl;
    bsc_err.refs = 1;
    WCHAR missing_url_w[MAX_PATH + 32];
    wcat2(missing_url_w, file_url_w, L".missing");
    CHECK(pURLDownloadW(NULL, missing_url_w, 0, &bsc_err, 0) == HR_INET_E_RESOURCE_NOT_FOUND);
    CHECK(
        pURLDownloadW(NULL, L"https://offline.invalid/payload.txt", 0, &bsc_err, 0)
        == HR_INET_E_DOWNLOAD_FAILURE
    );
    CHECK(bsc_err.refs == 1);

    /* IBindHost discovery across all three retail caller paths. */
    GuestDummyStream dstream = { kDummyStreamVtbl, 1 };
    GuestBindHost bh;
    memset(&bh, 0, sizeof(bh));
    bh.vtbl = kBindHostVtbl;
    bh.refs = 1;
    bh.stream = &dstream;
    GuestSp sp = { kSpVtbl, 1, &bh };
    GuestSiteWrapper ole_wrap = { kOleObjVtbl, 1, &sp };
    GuestSiteWrapper ows_wrap = { kOwsVtbl, 1, &sp };

    /* Path 1: direct IServiceProvider -> IBindHost. */
    CHECK(pURLDownloadW(&sp, file_url_w, 0, &bsc_w, 0) == S_OK);
    CHECK(bh.create_calls == 1 && bh.bind_calls == 1 && bh.saw_cb == 1);
    CHECK(wcscmp(bh.last_url, file_url_w) == 0);
    CHECK(dstream.refs == 1 && bh.refs == 1 && sp.refs == 1);

    /* Path 2: IOleObject::GetClientSite -> IServiceProvider -> IBindHost. */
    CHECK(pURLDownloadW(&ole_wrap, file_url_w, 0, NULL, 0) == S_OK);
    CHECK(bh.create_calls == 2 && bh.bind_calls == 2 && bh.saw_cb == 0);
    CHECK(dstream.refs == 1 && bh.refs == 1 && sp.refs == 1 && ole_wrap.refs == 1);

    /* Path 3: IObjectWithSite::GetSite(IID_IServiceProvider) -> IBindHost (via URLDownloadA). */
    CHECK(pURLDownloadA(&ows_wrap, file_url_a, 0, NULL, 0) == S_OK);
    CHECK(bh.create_calls == 3 && bh.bind_calls == 3 && bh.saw_cb == 0);
    CHECK(dstream.refs == 1 && bh.refs == 1 && sp.refs == 1 && ows_wrap.refs == 1);

    /* Cleanup temp file and directories. */
    DeleteFileW(file_exact);
    RemoveDirectoryW(sub_dir);
    RemoveDirectoryW(base_dir);

    CHECK(FreeLibrary(advapi));
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(urlmon));
    puts("PASS zero_urlmon_retail");
    return 0;
}
