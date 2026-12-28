// Dynamic Win64 guest regression for retail-verified mf.dll!MFCreateUrlmonSchemePlugin
// (CLSID_UrlmonSchemePlugin -> IMFSchemeHandler over guest VFS file: URLs via urlmon
// URLOpenBlockingStreamW + MFCreateMFByteStreamOnStream + IMFSourceResolver, no outside networks).
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define PAGE_STRIDE 0x4000u
#define MF_VERSION_VAL 0x00020070u

#define MF_RESOLUTION_MEDIASOURCE_VAL 0x00000001u
#define MF_RESOLUTION_BYTESTREAM_VAL  0x00000002u
#define MF_RESOLUTION_WRITE_VAL       0x00020000u

#define MF_OBJECT_MEDIASOURCE_VAL 0u
#define MF_OBJECT_BYTESTREAM_VAL  1u
#define MF_OBJECT_INVALID_VAL     2u

#define MFBYTESTREAM_IS_READABLE_VAL 0x00000001u
#define MFBYTESTREAM_IS_WRITABLE_VAL 0x00000002u
#define MFBYTESTREAM_IS_SEEKABLE_VAL 0x00000004u

#define HR_OK                         ((HRESULT)0x00000000L)
#define HR_NOTIMPL                    ((HRESULT)0x80004001L)
#define HR_NOINTERFACE                ((HRESULT)0x80004002L)
#define HR_POINTER                    ((HRESULT)0x80004003L)
#define HR_PATH_NOT_FOUND             ((HRESULT)0x80070003L)
#define HR_INVALIDARG                 ((HRESULT)0x80070057L)
#define HR_INET_RESOURCE_NOT_FOUND    ((HRESULT)0x800C0005L)
#define HR_MF_UNEXPECTED              ((HRESULT)0xC00D36BBL)
#define HR_MF_UNSUPPORTED_SCHEME      ((HRESULT)0xC00D36C3L)
#define HR_MF_ATTRIBUTENOTFOUND       ((HRESULT)0xC00D36E6L)
#define HR_MF_MUTUALLY_EXCLUSIVE      ((HRESULT)0xC00D36F1L)

typedef HRESULT (WINAPI *PFN_MFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PFN_MFShutdown)(void);
typedef HRESULT (WINAPI *PFN_MFCreateUrlmonSchemePlugin)(const GUID *, void **);

typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot0)(void *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_GetStringLength)(void *, const GUID *, UINT32 *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_GetString)(void *, const GUID *, LPWSTR, UINT32, UINT32 *);

static const GUID kIidUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIidMfAttributes = {
    0x2cd2d921u, 0xc447u, 0x44a7u,
    { 0xa1u, 0x3cu, 0x4au, 0xdau, 0xbfu, 0xc2u, 0x47u, 0xe3u }
};
static const GUID kIidMfAsyncCallback = {
    0xa27003cfu, 0x2354u, 0x4f2au,
    { 0x8du, 0x6au, 0xabu, 0x7cu, 0xffu, 0x15u, 0x43u, 0x7eu }
};
static const GUID kIidMfByteStream = {
    0xad4c1b00u, 0x4bf7u, 0x422fu,
    { 0x91u, 0x75u, 0x75u, 0x66u, 0x93u, 0xd9u, 0x13u, 0x0du }
};
static const GUID kIidMfSchemeHandler = {
    0x6d4c7b74u, 0x52a0u, 0x4bb7u,
    { 0xb0u, 0xdbu, 0x55u, 0xf2u, 0x9fu, 0x47u, 0xa6u, 0x68u }
};
static const GUID kIidMfMediaSource = {
    0x279a808du, 0xaec7u, 0x40c8u,
    { 0x9cu, 0x6bu, 0xa6u, 0xb4u, 0x92u, 0xc7u, 0x8au, 0x66u }
};
static const GUID kMfBytestreamOriginName = {
    0xfc358288u, 0x3cb6u, 0x460cu,
    { 0xa4u, 0x24u, 0xb6u, 0x68u, 0x12u, 0x60u, 0x37u, 0x5au }
};
static const GUID kMfBytestreamContentType = {
    0xfc358289u, 0x3cb6u, 0x460cu,
    { 0xa4u, 0x24u, 0xb6u, 0x68u, 0x12u, 0x60u, 0x37u, 0x5au }
};
static const GUID kMfBytestreamEffectiveUrl = {
    0x9afa0209u, 0x89d1u, 0x42afu,
    { 0x84u, 0x56u, 0x1du, 0xe6u, 0xb5u, 0x62u, 0xd6u, 0x91u }
};

typedef struct UnkVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} UnkVtbl;

typedef struct UnkObj {
    const UnkVtbl *lpVtbl;
} UnkObj;

typedef struct SchemeHandlerVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *BeginCreateObject)(
        void *, LPCWSTR, DWORD, void *, void **, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndCreateObject)(void *, void *, DWORD *, void **);
    HRESULT (STDMETHODCALLTYPE *CancelObjectCreation)(void *, void *);
} SchemeHandlerVtbl;

typedef struct SchemeHandlerObj {
    const SchemeHandlerVtbl *lpVtbl;
} SchemeHandlerObj;

typedef struct ByteStreamVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetCapabilities)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetLength)(void *, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *SetLength)(void *, uint64_t);
    HRESULT (STDMETHODCALLTYPE *GetCurrentPosition)(void *, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *SetCurrentPosition)(void *, uint64_t);
    HRESULT (STDMETHODCALLTYPE *IsEndOfStream)(void *, BOOL *);
    HRESULT (STDMETHODCALLTYPE *Read)(void *, BYTE *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *BeginRead)(void *, BYTE *, ULONG, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndRead)(void *, void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Write)(void *, const BYTE *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *BeginWrite)(void *, const BYTE *, ULONG, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndWrite)(void *, void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Seek)(void *, DWORD, int64_t, DWORD, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *Flush)(void *);
    HRESULT (STDMETHODCALLTYPE *Close)(void *);
} ByteStreamVtbl;

typedef struct ByteStreamObj {
    const ByteStreamVtbl *lpVtbl;
} ByteStreamObj;

typedef struct AsyncCallbackVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(void *, void *);
} AsyncCallbackVtbl;

static void *vslot(void *obj, size_t idx) {
    void **vtbl = *(void ***)obj;
    return vtbl[idx];
}

typedef struct CaptureCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE event;
    void *result;
    LONG invoked;
} CaptureCallback;

static HRESULT STDMETHODCALLTYPE capture_cb_qi(void *self, const GUID *riid, void **ppv) {
    CaptureCallback *cb = (CaptureCallback *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE capture_cb_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((CaptureCallback *)self)->refs);
}

static ULONG STDMETHODCALLTYPE capture_cb_release(void *self) {
    return (ULONG)InterlockedDecrement(&((CaptureCallback *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE capture_cb_params(void *self, DWORD *flags, DWORD *queue) {
    (void)self;
    (void)flags;
    (void)queue;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE capture_cb_invoke(void *self, void *pResult) {
    CaptureCallback *cb = (CaptureCallback *)self;
    if (pResult) {
        ((UnkObj *)pResult)->lpVtbl->AddRef(pResult);
    }
    cb->result = pResult;
    InterlockedIncrement(&cb->invoked);
    SetEvent(cb->event);
    return HR_OK;
}

static const AsyncCallbackVtbl g_capture_cb_vtbl = {
    capture_cb_qi,
    capture_cb_addref,
    capture_cb_release,
    capture_cb_params,
    capture_cb_invoke,
};

typedef struct ReentrantCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE event;
    SchemeHandlerObj *handler;
    HRESULT end_hr;
    DWORD obj_type;
    void *obj;
} ReentrantCallback;

static HRESULT STDMETHODCALLTYPE reentrant_cb_qi(void *self, const GUID *riid, void **ppv) {
    ReentrantCallback *cb = (ReentrantCallback *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE reentrant_cb_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((ReentrantCallback *)self)->refs);
}

static ULONG STDMETHODCALLTYPE reentrant_cb_release(void *self) {
    return (ULONG)InterlockedDecrement(&((ReentrantCallback *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE reentrant_cb_invoke(void *self, void *pResult) {
    ReentrantCallback *cb = (ReentrantCallback *)self;
    cb->obj_type = MF_OBJECT_INVALID_VAL;
    cb->obj = NULL;
    cb->end_hr = cb->handler->lpVtbl->EndCreateObject(
        cb->handler, pResult, &cb->obj_type, &cb->obj);
    SetEvent(cb->event);
    return HR_OK;
}

static const AsyncCallbackVtbl g_reentrant_cb_vtbl = {
    reentrant_cb_qi,
    reentrant_cb_addref,
    reentrant_cb_release,
    capture_cb_params,
    reentrant_cb_invoke,
};

enum HostileMode {
    HOSTILE_CORRUPT_VTBL = 1,
    HOSTILE_PROTECT_RO = 2,
    HOSTILE_RELEASE_OWNER = 3
};

typedef struct HostileCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    volatile LONG fired;
    int mode;
    void *target;
    HANDLE event;
} HostileCallback;

static HRESULT STDMETHODCALLTYPE hostile_cb_qi(void *self, const GUID *riid, void **ppv) {
    HostileCallback *cb = (HostileCallback *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE hostile_cb_addref(void *self) {
    HostileCallback *cb = (HostileCallback *)self;
    ULONG r = (ULONG)InterlockedIncrement(&cb->refs);
    if (InterlockedCompareExchange(&cb->fired, 1, 0) == 0) {
        if (cb->mode == HOSTILE_CORRUPT_VTBL) {
            cb->lpVtbl = (const AsyncCallbackVtbl *)cb->target;
        } else if (cb->mode == HOSTILE_PROTECT_RO) {
            DWORD old = 0;
            VirtualProtect(cb->target, PAGE_STRIDE, PAGE_READONLY, &old);
        } else if (cb->mode == HOSTILE_RELEASE_OWNER) {
            ((UnkObj *)cb->target)->lpVtbl->Release(cb->target);
        }
    }
    return r;
}

static ULONG STDMETHODCALLTYPE hostile_cb_release(void *self) {
    return (ULONG)InterlockedDecrement(&((HostileCallback *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE hostile_cb_invoke(void *self, void *pResult) {
    HostileCallback *cb = (HostileCallback *)self;
    (void)pResult;
    if (cb->event) {
        SetEvent(cb->event);
    }
    return HR_OK;
}

static const AsyncCallbackVtbl g_hostile_cb_vtbl = {
    hostile_cb_qi,
    hostile_cb_addref,
    hostile_cb_release,
    capture_cb_params,
    hostile_cb_invoke,
};

typedef struct ForgedComObj {
    const void *lpVtbl;
    ULONG refs;
    uintptr_t bogus;
} ForgedComObj;

static void *rd_ptr(const uint8_t *p) {
    void *v = NULL;
    memcpy(&v, p, sizeof(v));
    return v;
}

static DWORD rd_u32(const uint8_t *p) {
    DWORD v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void copy_wide_odd(uint8_t *dst, size_t cap, const WCHAR *src) {
    size_t n = wcslen(src) + 1u;
    size_t bytes = n * sizeof(WCHAR);
    memset(dst, 0xA5, cap);
    if (bytes + 2u <= cap) {
        memcpy(dst + 1, src, bytes);
    }
}

static int write_guest_file(const WCHAR *path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

static void build_file_url(WCHAR *dst, size_t cap, const WCHAR *prefix, const WCHAR *dos_path) {
    size_t pos = 0;
    for (const WCHAR *p = prefix; *p && pos + 1u < cap; ++p) {
        dst[pos++] = *p;
    }
    for (const WCHAR *p = dos_path; *p && pos + 4u < cap; ++p) {
        if (*p == L'\\') {
            dst[pos++] = L'/';
        } else if (*p == L' ') {
            dst[pos++] = L'%';
            dst[pos++] = L'2';
            dst[pos++] = L'0';
        } else {
            dst[pos++] = *p;
        }
    }
    dst[pos] = L'\0';
}

int main(void) {
    HMODULE mfplat = LoadLibraryW(L"mfplat.dll");
    HMODULE mf = LoadLibraryW(L"mf.dll");
    CHECK(mfplat != NULL && mf != NULL);

    PFN_MFStartup pMFStartup = (PFN_MFStartup)(void *)GetProcAddress(mfplat, "MFStartup");
    PFN_MFShutdown pMFShutdown = (PFN_MFShutdown)(void *)GetProcAddress(mfplat, "MFShutdown");
    PFN_MFCreateUrlmonSchemePlugin pMFCreateUrlmonSchemePlugin =
        (PFN_MFCreateUrlmonSchemePlugin)(void *)GetProcAddress(mf, "MFCreateUrlmonSchemePlugin");
    CHECK(pMFStartup != NULL && pMFShutdown != NULL);
    CHECK(pMFCreateUrlmonSchemePlugin != NULL);

    CHECK(pMFStartup(MF_VERSION_VAL, 0u) == HR_OK);

    // Guard-page fixtures (0x4000 stride).
    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    memset(ro_page, 0x5A, 64u);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    uint8_t *noaccess = pair + PAGE_STRIDE;
    uint8_t *straddle4 = pair + PAGE_STRIDE - 4u;
    void *wrap_ptr = (void *)(uintptr_t)0xFFFFFFFFFFFFFFFCULL;

    // Isolated per-run temporary VFS directory and fixture files.
    WCHAR temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96u);
    WCHAR work_dir[MAX_PATH];
    swprintf(
        work_dir, MAX_PATH, L"%lsurl196_%lu_%lu",
        temp_root, (unsigned long)GetCurrentProcessId(), (unsigned long)GetTickCount());
    CHECK(CreateDirectoryW(work_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    WCHAR sample_path[MAX_PATH];
    WCHAR wav_path[MAX_PATH];
    WCHAR missing_path[MAX_PATH];
    swprintf(sample_path, MAX_PATH, L"%ls\\sample notes.bin", work_dir);
    swprintf(wav_path, MAX_PATH, L"%ls\\clip.wav", work_dir);
    swprintf(missing_path, MAX_PATH, L"%ls\\missing.bin", work_dir);

    const char kPayload[] = "GUEST-URLMON-SCHEME-196-VFS-PAYLOAD!!";
    CHECK(write_guest_file(sample_path, kPayload, (DWORD)(sizeof(kPayload) - 1u)));

    // Minimal valid 62-byte RIFF/WAVE PCM fixture.
    static const uint8_t kWave[62] = {
        'R','I','F','F', 0x36u,0x00u,0x00u,0x00u, 'W','A','V','E',
        'J','U','N','K', 0x01u,0x00u,0x00u,0x00u, 'a',0x00u,
        'f','m','t',' ', 0x10u,0x00u,0x00u,0x00u,
        0x01u,0x00u, 0x01u,0x00u, 0x40u,0x1fu,0x00u,0x00u,
        0x80u,0x3eu,0x00u,0x00u, 0x02u,0x00u, 0x10u,0x00u,
        'd','a','t','a', 0x08u,0x00u,0x00u,0x00u,
        0x01u,0x02u,0x03u,0x04u, 0x05u,0x06u,0x07u,0x08u
    };
    CHECK(write_guest_file(wav_path, kWave, (DWORD)sizeof(kWave)));

    WCHAR sample_url[MAX_PATH + 32];
    WCHAR wav_localhost_url[MAX_PATH + 32];
    WCHAR missing_url[MAX_PATH + 32];
    build_file_url(sample_url, MAX_PATH + 32, L"file:///", sample_path);
    build_file_url(wav_localhost_url, MAX_PATH + 32, L"file://localhost/", wav_path);
    build_file_url(missing_url, MAX_PATH + 32, L"file:///", missing_path);

    // ========================================================================
    // 1. Factory ABI, guard pages, unaligned I/O, and QI identity
    // ========================================================================
    CHECK(pMFCreateUrlmonSchemePlugin(&kIidMfSchemeHandler, NULL) == HR_INVALIDARG);
    CHECK(pMFCreateUrlmonSchemePlugin(&kIidMfSchemeHandler, (void **)noaccess) == HR_POINTER);
    CHECK(pMFCreateUrlmonSchemePlugin(&kIidMfSchemeHandler, (void **)straddle4) == HR_POINTER);
    CHECK(pMFCreateUrlmonSchemePlugin(&kIidMfSchemeHandler, (void **)ro_page) == HR_POINTER);
    CHECK(pMFCreateUrlmonSchemePlugin(&kIidMfSchemeHandler, (void **)wrap_ptr) == HR_POINTER);

    void *tmp_out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateUrlmonSchemePlugin(NULL, &tmp_out) == HR_POINTER);
    CHECK(tmp_out == NULL);
    tmp_out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateUrlmonSchemePlugin((const GUID *)noaccess, &tmp_out) == HR_POINTER);
    CHECK(tmp_out == NULL);
    tmp_out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateUrlmonSchemePlugin(&kIidMfAttributes, &tmp_out) == HR_NOINTERFACE);
    CHECK(tmp_out == NULL);

    uint8_t odd_iid[18];
    memset(odd_iid, 0xCC, sizeof(odd_iid));
    memcpy(odd_iid + 1, &kIidMfSchemeHandler, sizeof(GUID));
    uint8_t odd_handler[10];
    memset(odd_handler, 0xDD, sizeof(odd_handler));
    CHECK(pMFCreateUrlmonSchemePlugin(
        (const GUID *)(odd_iid + 1), (void **)(odd_handler + 1)) == HR_OK);
    CHECK(odd_handler[0] == 0xDD && odd_handler[9] == 0xDD);
    SchemeHandlerObj *handler = (SchemeHandlerObj *)rd_ptr(odd_handler + 1);
    CHECK(handler != NULL);

    void *other_raw = NULL;
    CHECK(pMFCreateUrlmonSchemePlugin(&kIidMfSchemeHandler, &other_raw) == HR_OK);
    CHECK(other_raw != NULL);
    SchemeHandlerObj *other = (SchemeHandlerObj *)other_raw;

    void *qi_unk = NULL;
    CHECK(handler->lpVtbl->QueryInterface(handler, &kIidUnknown, &qi_unk) == HR_OK);
    CHECK(qi_unk == (void *)handler);
    ((UnkObj *)qi_unk)->lpVtbl->Release(qi_unk);
    void *qi_bad = (void *)(uintptr_t)0x5555u;
    CHECK(handler->lpVtbl->QueryInterface(handler, &kIidMfAttributes, &qi_bad) == HR_NOINTERFACE);
    CHECK(qi_bad == NULL);

    CaptureCallback cap_cb;
    cap_cb.lpVtbl = &g_capture_cb_vtbl;
    cap_cb.refs = 1;
    cap_cb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    cap_cb.result = NULL;
    cap_cb.invoked = 0;
    CHECK(cap_cb.event != NULL);

    // ========================================================================
    // 2. Reject remote/network schemes, UNC, devices, flags, guard pages, forged headers
    // ========================================================================
    static const WCHAR *const kBlockedUrls[] = {
        L"http://example.invalid/a.bin",
        L"https://example.invalid/a.bin",
        L"ftp://example.invalid/a.bin",
        L"rtsp://example.invalid/a.bin",
        L"mms://example.invalid/a.bin",
        L"file://remote.invalid/share/a.bin",
        L"file:////server/share/a.bin",
        L"file://localhost//server/share/a.bin",
        L"file:///%5C%5Cserver%5Cshare%5Ca.bin",
        L"file:///C:/dir/NUL",
        L"file:///etc/passwd",
        L"file:///C:/dir/a.bin:ads",
        L"file:///C:/dir/a%00.bin",
    };
    uint8_t odd_url[1024];
    for (size_t i = 0; i < sizeof(kBlockedUrls) / sizeof(kBlockedUrls[0]); ++i) {
        copy_wide_odd(odd_url, sizeof(odd_url), kBlockedUrls[i]);
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, (LPCWSTR)(odd_url + 1), MF_RESOLUTION_BYTESTREAM_VAL,
            NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    }
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, L"file:///Q:/outside_vfs/a.bin", MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_PATH_NOT_FOUND);

    copy_wide_odd(odd_url, sizeof(odd_url), sample_url);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)(odd_url + 1),
        MF_RESOLUTION_MEDIASOURCE_VAL | MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_MUTUALLY_EXCLUSIVE);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)(odd_url + 1),
        MF_RESOLUTION_BYTESTREAM_VAL | MF_RESOLUTION_WRITE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_INVALIDARG);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)noaccess, MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)(odd_url + 1), MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, (void **)ro_page, &cap_cb, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)(odd_url + 1), MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, handler, NULL) == HR_INVALIDARG);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, NULL) == HR_POINTER);

    // Forged SchemeHandler COM header on stack must be rejected.
    {
        ForgedComObj forged;
        forged.lpVtbl = handler->lpVtbl;
        forged.refs = 1u;
        forged.bogus = (uintptr_t)0xDEADBEEFu;
        SchemeHandlerObj *fs = (SchemeHandlerObj *)&forged;
        void *fout = (void *)(uintptr_t)0x1234u;
        DWORD fkind = 0u;
        CHECK(fs->lpVtbl->QueryInterface(fs, &kIidMfSchemeHandler, &fout) == HR_INVALIDARG);
        CHECK(fout == NULL);
        CHECK(fs->lpVtbl->AddRef(fs) == 0u);
        CHECK(fs->lpVtbl->Release(fs) == 0u);
        CHECK(fs->lpVtbl->BeginCreateObject(
            fs, sample_url, MF_RESOLUTION_BYTESTREAM_VAL, NULL, NULL, &cap_cb, NULL)
            == HR_INVALIDARG);
        CHECK(fs->lpVtbl->EndCreateObject(fs, NULL, &fkind, &fout) == HR_INVALIDARG);
        CHECK(fs->lpVtbl->CancelObjectCreation(fs, (void *)(uintptr_t)1u) == HR_INVALIDARG);
    }

    // ========================================================================
    // 3. Positive async IMFByteStream open (odd URL + mutation + odd outputs + attrs)
    // ========================================================================
    uint8_t odd_cookie[10];
    memset(odd_cookie, 0xEE, sizeof(odd_cookie));
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)(odd_url + 1), MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, (void **)(odd_cookie + 1), &cap_cb, NULL) == HR_OK);
    CHECK(odd_cookie[0] == 0xEE && odd_cookie[9] == 0xEE);
    memset(odd_url, 'X', sizeof(odd_url));
    void *cookie = rd_ptr(odd_cookie + 1);
    CHECK(cookie != NULL);

    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(cap_cb.result != NULL);
    void *bs_res = cap_cb.result;
    cap_cb.result = NULL;

    // Guard-page, overlapping, and cross-plugin calls must not consume result.
    DWORD kind_tmp = MF_OBJECT_INVALID_VAL;
    void *obj_tmp = NULL;
    CHECK(handler->lpVtbl->EndCreateObject(handler, bs_res, (DWORD *)ro_page, &obj_tmp)
        == HR_POINTER);
    CHECK(handler->lpVtbl->EndCreateObject(handler, bs_res, &kind_tmp, (void **)straddle4)
        == HR_POINTER);
    uint8_t overlap_buf[16];
    memset(overlap_buf, 0, sizeof(overlap_buf));
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, bs_res, (DWORD *)overlap_buf, (void **)overlap_buf) == HR_INVALIDARG);
    CHECK(other->lpVtbl->EndCreateObject(other, bs_res, &kind_tmp, &obj_tmp) == HR_MF_UNEXPECTED);
    CHECK(other->lpVtbl->CancelObjectCreation(other, cookie) == HR_MF_UNEXPECTED);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, cookie) == HR_MF_UNEXPECTED);

    uint8_t odd_kind[6];
    uint8_t odd_obj[10];
    memset(odd_kind, 0x77, sizeof(odd_kind));
    memset(odd_obj, 0x88, sizeof(odd_obj));
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, bs_res, (DWORD *)(odd_kind + 1), (void **)(odd_obj + 1)) == HR_OK);
    CHECK(odd_kind[0] == 0x77 && odd_kind[5] == 0x77);
    CHECK(odd_obj[0] == 0x88 && odd_obj[9] == 0x88);
    CHECK(rd_u32(odd_kind + 1) == MF_OBJECT_BYTESTREAM_VAL);
    ByteStreamObj *bs = (ByteStreamObj *)rd_ptr(odd_obj + 1);
    CHECK(bs != NULL);

    // Double EndCreateObject returns MF_E_UNEXPECTED.
    CHECK(handler->lpVtbl->EndCreateObject(handler, bs_res, &kind_tmp, &obj_tmp)
        == HR_MF_UNEXPECTED);

    // Verify IMFByteStream QI, capabilities, length, payload bytes, and IMFAttributes.
    void *bs_qi = NULL;
    CHECK(bs->lpVtbl->QueryInterface(bs, &kIidMfByteStream, &bs_qi) == HR_OK && bs_qi != NULL);
    ((UnkObj *)bs_qi)->lpVtbl->Release(bs_qi);

    DWORD caps = 0;
    CHECK(bs->lpVtbl->GetCapabilities(bs, &caps) == HR_OK);
    CHECK((caps & MFBYTESTREAM_IS_READABLE_VAL) != 0u);
    CHECK((caps & MFBYTESTREAM_IS_SEEKABLE_VAL) != 0u);
    CHECK((caps & MFBYTESTREAM_IS_WRITABLE_VAL) == 0u);

    uint64_t stream_len = 0;
    CHECK(bs->lpVtbl->GetLength(bs, &stream_len) == HR_OK);
    CHECK(stream_len == (uint64_t)(sizeof(kPayload) - 1u));

    char read_buf[64];
    memset(read_buf, 0, sizeof(read_buf));
    ULONG read_n = 0;
    CHECK(bs->lpVtbl->Read(bs, (BYTE *)read_buf, (ULONG)(sizeof(kPayload) - 1u), &read_n) == HR_OK);
    CHECK(read_n == (ULONG)(sizeof(kPayload) - 1u));
    CHECK(memcmp(read_buf, kPayload, sizeof(kPayload) - 1u) == 0);

    void *attrs = NULL;
    CHECK(bs->lpVtbl->QueryInterface(bs, &kIidMfAttributes, &attrs) == HR_OK && attrs != NULL);
    UINT32 slen = 0;
    CHECK(((PFN_GetStringLength)vslot(attrs, 11))(attrs, &kMfBytestreamOriginName, &slen)
        == HR_MF_ATTRIBUTENOTFOUND);
    WCHAR eff_buf[MAX_PATH + 32];
    memset(eff_buf, 0, sizeof(eff_buf));
    CHECK(((PFN_GetString)vslot(attrs, 12))(
        attrs, &kMfBytestreamEffectiveUrl, eff_buf, (UINT32)(MAX_PATH + 32), &slen) == HR_OK);
    CHECK(wcscmp(eff_buf, sample_url) == 0);
    WCHAR ct_buf[64];
    memset(ct_buf, 0, sizeof(ct_buf));
    CHECK(((PFN_GetString)vslot(attrs, 12))(
        attrs, &kMfBytestreamContentType, ct_buf, 64u, &slen) == HR_OK);
    CHECK(wcscmp(ct_buf, L"application/octet-stream") == 0);
    ((UnkObj *)attrs)->lpVtbl->Release(attrs);

    bs->lpVtbl->Release(bs);
    ((UnkObj *)bs_res)->lpVtbl->Release(bs_res);
    ((UnkObj *)cookie)->lpVtbl->Release(cookie);

    // ========================================================================
    // 4. Positive async IMFMediaSource open via file://localhost/ + reentrant EndCreateObject
    // ========================================================================
    ReentrantCallback rcb;
    rcb.lpVtbl = &g_reentrant_cb_vtbl;
    rcb.refs = 1;
    rcb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    rcb.handler = handler;
    rcb.end_hr = HR_MF_UNEXPECTED;
    rcb.obj_type = MF_OBJECT_INVALID_VAL;
    rcb.obj = NULL;
    CHECK(rcb.event != NULL);

    copy_wide_odd(odd_url, sizeof(odd_url), wav_localhost_url);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)(odd_url + 1), MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &rcb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(rcb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(rcb.end_hr == HR_OK);
    CHECK(rcb.obj_type == MF_OBJECT_MEDIASOURCE_VAL);
    CHECK(rcb.obj != NULL);

    void *media_src = NULL;
    CHECK(((UnkObj *)rcb.obj)->lpVtbl->QueryInterface(
        rcb.obj, &kIidMfMediaSource, &media_src) == HR_OK && media_src != NULL);
    CHECK(((PFN_Slot0)vslot(media_src, 12))(media_src) == HR_OK); // Shutdown
    ((UnkObj *)media_src)->lpVtbl->Release(media_src);
    ((UnkObj *)rcb.obj)->lpVtbl->Release(rcb.obj);
    CloseHandle(rcb.event);

    // ========================================================================
    // 5. Missing local VFS file async failure (INET_E_RESOURCE_NOT_FOUND)
    // ========================================================================
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, missing_url, MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(cap_cb.result != NULL);
    void *miss_res = cap_cb.result;
    cap_cb.result = NULL;
    kind_tmp = MF_OBJECT_BYTESTREAM_VAL;
    obj_tmp = (void *)(uintptr_t)0x1234u;
    CHECK(handler->lpVtbl->EndCreateObject(handler, miss_res, &kind_tmp, &obj_tmp)
        == HR_INET_RESOURCE_NOT_FOUND);
    CHECK(kind_tmp == MF_OBJECT_INVALID_VAL && obj_tmp == NULL);
    ((UnkObj *)miss_res)->lpVtbl->Release(miss_res);

    // ========================================================================
    // 6. Hostile callback reentry (corrupt vtable, protect cookie RO, release owner)
    // ========================================================================
    {
        HostileCallback h1;
        h1.lpVtbl = &g_hostile_cb_vtbl;
        h1.refs = 1;
        h1.fired = 0;
        h1.mode = HOSTILE_CORRUPT_VTBL;
        h1.target = noaccess;
        h1.event = NULL;
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, sample_url, MF_RESOLUTION_BYTESTREAM_VAL,
            NULL, NULL, &h1, NULL) == HR_POINTER);
        h1.lpVtbl = &g_hostile_cb_vtbl;

        void *cookie_page = VirtualAlloc(
            NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(cookie_page != NULL);
        HostileCallback h2;
        h2.lpVtbl = &g_hostile_cb_vtbl;
        h2.refs = 1;
        h2.fired = 0;
        h2.mode = HOSTILE_PROTECT_RO;
        h2.target = cookie_page;
        h2.event = NULL;
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, sample_url, MF_RESOLUTION_BYTESTREAM_VAL,
            NULL, (void **)cookie_page, &h2, NULL) == HR_POINTER);
        VirtualFree(cookie_page, 0u, MEM_RELEASE);

        void *doomed_raw = NULL;
        CHECK(pMFCreateUrlmonSchemePlugin(&kIidMfSchemeHandler, &doomed_raw) == HR_OK);
        CHECK(doomed_raw != NULL);
        SchemeHandlerObj *doomed = (SchemeHandlerObj *)doomed_raw;
        HostileCallback h3;
        h3.lpVtbl = &g_hostile_cb_vtbl;
        h3.refs = 1;
        h3.fired = 0;
        h3.mode = HOSTILE_RELEASE_OWNER;
        h3.target = doomed;
        h3.event = CreateEventW(NULL, FALSE, FALSE, NULL);
        CHECK(h3.event != NULL);
        CHECK(doomed->lpVtbl->BeginCreateObject(
            doomed, sample_url, MF_RESOLUTION_BYTESTREAM_VAL,
            NULL, NULL, &h3, NULL) == HR_OK);
        CHECK(WaitForSingleObject(h3.event, 5000u) == WAIT_OBJECT_0);
        CloseHandle(h3.event);
    }

    // Clean up fixtures and platform.
    other->lpVtbl->Release(other);
    handler->lpVtbl->Release(handler);
    CloseHandle(cap_cb.event);
    DeleteFileW(sample_path);
    DeleteFileW(wav_path);
    RemoveDirectoryW(work_dir);
    VirtualFree(pair, 0u, MEM_RELEASE);
    VirtualFree(ro_page, 0u, MEM_RELEASE);
    CHECK(pMFShutdown() == HR_OK);
    puts("PASS zero_url196");
    return 0;
}
