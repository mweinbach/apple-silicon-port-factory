// Dynamic Win64 guest test for retail-verified local file-backed mf.dll exports:
//   - MFCreateFileSchemePlugin (IMFSchemeHandler over guest VFS, no network)
//   - MFCreateFileBlockMap (IMFBlockMap + IMFMediaBuffer over guest VFS)
//
// MFCreateByteCacheFile and MFCreateCacheManager are intentionally left
// unresolved due to missing x64 retail ABI / SDK evidence.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define PAGE_STRIDE 0x4000u
#define MF_VERSION_VAL 0x00020070u
#define MF_RESOLUTION_WRITE_VAL 0x00020000u
#define MF_OBJECT_BYTESTREAM_VAL 1u
#define FILE_FLAG_BACKUP_SEMANTICS_VAL 0x02000000u
#define MAX_BLOCK_SIZE_VAL (16u * 1024u * 1024u)

#define HR_OK                    ((HRESULT)0x00000000L)
#define HR_NOTIMPL               ((HRESULT)0x80004001L)
#define HR_NOINTERFACE           ((HRESULT)0x80004002L)
#define HR_POINTER               ((HRESULT)0x80004003L)
#define HR_UNEXPECTED            ((HRESULT)0x8000FFFFL)
#define HR_PATH_NOT_FOUND        ((HRESULT)0x80070003L)
#define HR_ACCESS_DENIED         ((HRESULT)0x80070005L)
#define HR_INVALIDARG            ((HRESULT)0x80070057L)
#define HR_MF_INVALIDREQUEST     ((HRESULT)0xC00D36B2L)
#define HR_MF_UNEXPECTED         ((HRESULT)0xC00D36BBL)
#define HR_MF_INVALIDINDEX       ((HRESULT)0xC00D36BFL)
#define HR_MF_UNSUPPORTED_SCHEME ((HRESULT)0xC00D36C3L)
#define HR_MF_SHUTDOWN           ((HRESULT)0xC00D3E85L)

typedef HRESULT (WINAPI *PFN_MFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PFN_MFShutdown)(void);
typedef HRESULT (WINAPI *PFN_MFCreateFileSchemePlugin)(const GUID *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateFileBlockMap)(
    DWORD, LPCWSTR, DWORD, DWORD, LPSECURITY_ATTRIBUTES, DWORD, DWORD, void **);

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
static const GUID kIidMfMediaBuffer = {
    0x045fa593u, 0x8799u, 0x42b8u,
    { 0xbcu, 0x8du, 0x89u, 0x68u, 0xc6u, 0x45u, 0x35u, 0x07u }
};
static const GUID kIidMfByteStream = {
    0xad4c1b00u, 0x4bf7u, 0x422fu,
    { 0x91u, 0x75u, 0x75u, 0x66u, 0x93u, 0xd9u, 0x13u, 0x0du }
};
static const GUID kIidMfSchemeHandler = {
    0x6d4c7b74u, 0x52a0u, 0x4bb7u,
    { 0xb0u, 0xdbu, 0x55u, 0xf2u, 0x9fu, 0x47u, 0xa6u, 0x68u }
};
static const GUID kIidMfBlockMap = {
    0x64961dd1u, 0x1e5bu, 0x4494u,
    { 0xb6u, 0x85u, 0xe6u, 0x30u, 0x5fu, 0xaeu, 0xfau, 0x97u }
};

// Minimal COM vtables matching exact Win64 slot layouts.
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

typedef struct MediaBufferVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *Lock)(void *, BYTE **, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Unlock)(void *);
    HRESULT (STDMETHODCALLTYPE *GetCurrentLength)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *SetCurrentLength)(void *, DWORD);
    HRESULT (STDMETHODCALLTYPE *GetMaxLength)(void *, DWORD *);
} MediaBufferVtbl;

typedef struct MediaBufferObj {
    const MediaBufferVtbl *lpVtbl;
} MediaBufferObj;

typedef struct BlockMapVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetBlockCount)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetBlockSize)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *CreateBlock)(void *, DWORD *, void **);
    HRESULT (STDMETHODCALLTYPE *TrimEndingBlocks)(void *, DWORD);
    HRESULT (STDMETHODCALLTYPE *CommitBlock)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *GetBlock)(void *, DWORD, DWORD, void **);
    HRESULT (STDMETHODCALLTYPE *BeginGetBlock)(void *, DWORD, DWORD, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndGetBlock)(void *, void *, void **);
    HRESULT (STDMETHODCALLTYPE *BeginFlush)(void *, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndFlush)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *Close)(void *);
} BlockMapVtbl;

typedef struct BlockMapObj {
    const BlockMapVtbl *lpVtbl;
} BlockMapObj;

typedef struct AsyncCallbackVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(void *, void *);
} AsyncCallbackVtbl;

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
    CaptureCallback *cb = (CaptureCallback *)self;
    return (ULONG)InterlockedIncrement(&cb->refs);
}

static ULONG STDMETHODCALLTYPE capture_cb_release(void *self) {
    CaptureCallback *cb = (CaptureCallback *)self;
    return (ULONG)InterlockedDecrement(&cb->refs);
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

typedef struct ReentrantSchemeCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE event;
    SchemeHandlerObj *handler;
    HRESULT end_hr;
    DWORD obj_type;
    void *obj;
} ReentrantSchemeCallback;

static HRESULT STDMETHODCALLTYPE rscheme_qi(void *self, const GUID *riid, void **ppv) {
    ReentrantSchemeCallback *cb = (ReentrantSchemeCallback *)self;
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

static ULONG STDMETHODCALLTYPE rscheme_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((ReentrantSchemeCallback *)self)->refs);
}

static ULONG STDMETHODCALLTYPE rscheme_release(void *self) {
    return (ULONG)InterlockedDecrement(&((ReentrantSchemeCallback *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE rscheme_invoke(void *self, void *pResult) {
    ReentrantSchemeCallback *cb = (ReentrantSchemeCallback *)self;
    cb->obj_type = 0;
    cb->obj = NULL;
    cb->end_hr = cb->handler->lpVtbl->EndCreateObject(
        cb->handler, pResult, &cb->obj_type, &cb->obj);
    SetEvent(cb->event);
    return HR_OK;
}

static const AsyncCallbackVtbl g_rscheme_cb_vtbl = {
    rscheme_qi,
    rscheme_addref,
    rscheme_release,
    capture_cb_params,
    rscheme_invoke,
};

typedef struct ReentrantBlockCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE event;
    BlockMapObj *map;
    HRESULT end_hr;
    DWORD count_seen;
} ReentrantBlockCallback;

static HRESULT STDMETHODCALLTYPE rblock_qi(void *self, const GUID *riid, void **ppv) {
    ReentrantBlockCallback *cb = (ReentrantBlockCallback *)self;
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

static ULONG STDMETHODCALLTYPE rblock_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((ReentrantBlockCallback *)self)->refs);
}

static ULONG STDMETHODCALLTYPE rblock_release(void *self) {
    return (ULONG)InterlockedDecrement(&((ReentrantBlockCallback *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE rblock_invoke(void *self, void *pResult) {
    ReentrantBlockCallback *cb = (ReentrantBlockCallback *)self;
    void *buf = NULL;
    cb->end_hr = cb->map->lpVtbl->EndGetBlock(cb->map, pResult, &buf);
    cb->count_seen = 0;
    if (cb->end_hr == HR_OK && buf) {
        (void)cb->map->lpVtbl->GetBlockCount(cb->map, &cb->count_seen);
        ((UnkObj *)buf)->lpVtbl->Release(buf);
    }
    SetEvent(cb->event);
    return HR_OK;
}

static const AsyncCallbackVtbl g_rblock_cb_vtbl = {
    rblock_qi,
    rblock_addref,
    rblock_release,
    capture_cb_params,
    rblock_invoke,
};

typedef struct ForgedComObj {
    const void *lpVtbl;
    ULONG refs;
    uintptr_t bogus;
} ForgedComObj;

enum HostileMode {
    HOSTILE_CORRUPT_VTBL = 1,
    HOSTILE_PROTECT_RO = 2,
    HOSTILE_RELEASE_OWNER = 3
};

typedef struct HostileCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    volatile LONG fired;
    volatile LONG release_calls;
    int mode;
    void *target;
    HANDLE event;
} HostileCallback;

static HRESULT STDMETHODCALLTYPE hostile_qi(void *self, const GUID *riid, void **ppv) {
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

static ULONG STDMETHODCALLTYPE hostile_addref(void *self) {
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

static ULONG STDMETHODCALLTYPE hostile_release(void *self) {
    HostileCallback *cb = (HostileCallback *)self;
    InterlockedIncrement(&cb->release_calls);
    return (ULONG)InterlockedDecrement(&cb->refs);
}

static HRESULT STDMETHODCALLTYPE hostile_invoke(void *self, void *pResult) {
    HostileCallback *cb = (HostileCallback *)self;
    (void)pResult;
    if (cb->event) {
        SetEvent(cb->event);
    }
    return HR_OK;
}

static const AsyncCallbackVtbl g_hostile_cb_vtbl = {
    hostile_qi,
    hostile_addref,
    hostile_release,
    capture_cb_params,
    hostile_invoke,
};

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

static int write_host_file(const WCHAR *path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

static int read_host_file(const WCHAR *path, void *buf, DWORD cap, DWORD *out_len) {
    HANDLE h = CreateFileW(
        path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
        OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD got = 0;
    BOOL ok = ReadFile(h, buf, cap, &got, NULL);
    CloseHandle(h);
    if (out_len) *out_len = got;
    return ok ? 1 : 0;
}

int main(void) {
    HMODULE mfplat = LoadLibraryW(L"mfplat.dll");
    HMODULE mf = LoadLibraryW(L"mf.dll");
    CHECK(mfplat != NULL && mf != NULL);

    PFN_MFStartup pMFStartup = (PFN_MFStartup)(void *)GetProcAddress(mfplat, "MFStartup");
    PFN_MFShutdown pMFShutdown = (PFN_MFShutdown)(void *)GetProcAddress(mfplat, "MFShutdown");
    PFN_MFCreateFileSchemePlugin pMFCreateFileSchemePlugin =
        (PFN_MFCreateFileSchemePlugin)(void *)GetProcAddress(mf, "MFCreateFileSchemePlugin");
    PFN_MFCreateFileBlockMap pMFCreateFileBlockMap =
        (PFN_MFCreateFileBlockMap)(void *)GetProcAddress(mf, "MFCreateFileBlockMap");
    CHECK(pMFStartup != NULL && pMFShutdown != NULL);
    CHECK(pMFCreateFileSchemePlugin != NULL && pMFCreateFileBlockMap != NULL);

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

    // Isolated per-run temporary directory and fixture paths.
    WCHAR temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96u);
    WCHAR work_dir[MAX_PATH];
    swprintf(
        work_dir, MAX_PATH, L"%lsplugin124_%lu_%lu",
        temp_root, (unsigned long)GetCurrentProcessId(), (unsigned long)GetTickCount());
    CHECK(CreateDirectoryW(work_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    WCHAR sample_path[MAX_PATH];
    WCHAR blocks_path[MAX_PATH];
    WCHAR odd_size_path[MAX_PATH];
    WCHAR other_path[MAX_PATH];
    swprintf(sample_path, MAX_PATH, L"%ls\\sample.bin", work_dir);
    swprintf(blocks_path, MAX_PATH, L"%ls\\blocks.dat", work_dir);
    swprintf(odd_size_path, MAX_PATH, L"%ls\\odd_size.dat", work_dir);
    swprintf(other_path, MAX_PATH, L"%ls\\other.dat", work_dir);

    const char kPayload[] = "GUEST-FILE-SCHEME-124-PAYLOAD!!";
    CHECK(write_host_file(sample_path, kPayload, (DWORD)(sizeof(kPayload) - 1u)));

    WCHAR sample_url[MAX_PATH + 16];
    swprintf(sample_url, MAX_PATH + 16, L"file:///%ls", sample_path);
    for (WCHAR *c = sample_url; *c; ++c) {
        if (*c == L'\\') *c = L'/';
    }

    // ========================================================================
    // 1. MFCreateFileSchemePlugin
    // ========================================================================
    CHECK(pMFCreateFileSchemePlugin(&kIidMfSchemeHandler, NULL) == HR_INVALIDARG);
    CHECK(pMFCreateFileSchemePlugin(&kIidMfSchemeHandler, (void **)noaccess) == HR_POINTER);
    CHECK(pMFCreateFileSchemePlugin(&kIidMfSchemeHandler, (void **)straddle4) == HR_POINTER);
    CHECK(pMFCreateFileSchemePlugin(&kIidMfSchemeHandler, (void **)ro_page) == HR_POINTER);
    CHECK(pMFCreateFileSchemePlugin(&kIidMfSchemeHandler, (void **)wrap_ptr) == HR_POINTER);

    void *tmp_out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateFileSchemePlugin(NULL, &tmp_out) == HR_POINTER);
    CHECK(tmp_out == NULL);
    tmp_out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateFileSchemePlugin((const GUID *)noaccess, &tmp_out) == HR_POINTER);
    CHECK(tmp_out == NULL);
    tmp_out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateFileSchemePlugin(&kIidMfAttributes, &tmp_out) == HR_NOINTERFACE);
    CHECK(tmp_out == NULL);

    // Odd-aligned (+1 byte) IID and output pointer with sentinel bytes.
    uint8_t odd_iid[18];
    memset(odd_iid, 0xCC, sizeof(odd_iid));
    memcpy(odd_iid + 1, &kIidMfSchemeHandler, sizeof(GUID));
    uint8_t odd_handler[10];
    memset(odd_handler, 0xDD, sizeof(odd_handler));
    CHECK(pMFCreateFileSchemePlugin((const GUID *)(odd_iid + 1), (void **)(odd_handler + 1)) == HR_OK);
    CHECK(odd_handler[0] == 0xDD && odd_handler[9] == 0xDD);
    SchemeHandlerObj *handler = (SchemeHandlerObj *)rd_ptr(odd_handler + 1);
    CHECK(handler != NULL);

    // QI identity & negative IID.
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

    // Non-local schemes, remote UNC authorities, device names, and Unix paths
    // must be rejected without network access.
    static const WCHAR *const kRemoteUrls[] = {
        L"http://example.invalid/a.bin",
        L"https://example.invalid/a.bin",
        L"rtsp://example.invalid/a.bin",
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
    for (size_t i = 0; i < sizeof(kRemoteUrls) / sizeof(kRemoteUrls[0]); ++i) {
        copy_wide_odd(odd_url, sizeof(odd_url), kRemoteUrls[i]);
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, (LPCWSTR)(odd_url + 1), 0u, NULL, NULL, &cap_cb, NULL)
            == HR_MF_UNSUPPORTED_SCHEME);
    }
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, L"file:///Q:/outside_vfs/a.bin", 0u, NULL, NULL, &cap_cb, NULL)
        == HR_PATH_NOT_FOUND);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)noaccess, 0u, NULL, NULL, &cap_cb, NULL) == HR_POINTER);
    copy_wide_odd(odd_url, sizeof(odd_url), sample_url);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)(odd_url + 1), 0u, NULL, (void **)ro_page, &cap_cb, NULL) == HR_POINTER);
    // Own non-callback COM object passed as pCallback must be rejected.
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)(odd_url + 1), 0u, NULL, NULL, handler, NULL) == HR_INVALIDARG);

    // Forged FileSchemePlugin COM header (copied vtable on stack) must be rejected.
    {
        ForgedComObj forged_scheme;
        forged_scheme.lpVtbl = handler->lpVtbl;
        forged_scheme.refs = 1u;
        forged_scheme.bogus = (uintptr_t)0xDEADBEEFu;
        SchemeHandlerObj *fs = (SchemeHandlerObj *)&forged_scheme;
        void *fout = (void *)(uintptr_t)0x1234u;
        DWORD fkind = 0u;
        CHECK(fs->lpVtbl->QueryInterface(fs, &kIidMfSchemeHandler, &fout) == HR_INVALIDARG);
        CHECK(fout == NULL);
        CHECK(fs->lpVtbl->AddRef(fs) == 0u);
        CHECK(fs->lpVtbl->Release(fs) == 0u);
        CHECK(fs->lpVtbl->BeginCreateObject(fs, sample_url, 0u, NULL, NULL, &cap_cb, NULL)
            == HR_INVALIDARG);
        CHECK(fs->lpVtbl->EndCreateObject(fs, NULL, &fkind, &fout) == HR_INVALIDARG);
        CHECK(fs->lpVtbl->CancelObjectCreation(fs, (void *)(uintptr_t)1u) == HR_INVALIDARG);
    }

    // Positive async open with odd-aligned URL + immediate mutation (ownership) + odd cookie.
    uint8_t odd_cookie[10];
    memset(odd_cookie, 0xEE, sizeof(odd_cookie));
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, (LPCWSTR)(odd_url + 1), 0u, NULL, (void **)(odd_cookie + 1), &cap_cb, NULL)
        == HR_OK);
    CHECK(odd_cookie[0] == 0xEE && odd_cookie[9] == 0xEE);
    memset(odd_url, 'X', sizeof(odd_url));
    void *cookie = rd_ptr(odd_cookie + 1);
    CHECK(cookie != NULL);

    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(cap_cb.result != NULL);

    // EndCreateObject guard pages & overlapping outputs must not consume result.
    DWORD kind_tmp = 0;
    void *obj_tmp = NULL;
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, cap_cb.result, (DWORD *)ro_page, &obj_tmp) == HR_POINTER);
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, cap_cb.result, &kind_tmp, (void **)straddle4) == HR_POINTER);
    {
        uint64_t overlap_slot = 0u;
        CHECK(handler->lpVtbl->EndCreateObject(
            handler, cap_cb.result, (DWORD *)&overlap_slot, (void **)&overlap_slot)
            == HR_INVALIDARG);
        ForgedComObj forged_ar;
        forged_ar.lpVtbl = ((UnkObj *)cap_cb.result)->lpVtbl;
        forged_ar.refs = 1u;
        forged_ar.bogus = 0u;
        CHECK(handler->lpVtbl->EndCreateObject(
            handler, &forged_ar, &kind_tmp, &obj_tmp) == HR_MF_UNEXPECTED);
        CHECK(handler->lpVtbl->CancelObjectCreation(handler, &forged_ar) == HR_MF_UNEXPECTED);
    }

    uint8_t odd_kind[6];
    uint8_t odd_bs[10];
    memset(odd_kind, 0x77, sizeof(odd_kind));
    memset(odd_bs, 0x88, sizeof(odd_bs));
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, cap_cb.result, (DWORD *)(odd_kind + 1), (void **)(odd_bs + 1)) == HR_OK);
    CHECK(odd_kind[0] == 0x77 && odd_kind[5] == 0x77);
    CHECK(odd_bs[0] == 0x88 && odd_bs[9] == 0x88);
    CHECK(rd_u32(odd_kind + 1) == MF_OBJECT_BYTESTREAM_VAL);
    ByteStreamObj *bs = (ByteStreamObj *)rd_ptr(odd_bs + 1);
    CHECK(bs != NULL);

    void *qi_bs = NULL;
    CHECK(bs->lpVtbl->QueryInterface(bs, &kIidMfByteStream, &qi_bs) == HR_OK);
    ((UnkObj *)qi_bs)->lpVtbl->Release(qi_bs);

    BYTE read_buf[64];
    memset(read_buf, 0, sizeof(read_buf));
    ULONG got = 0;
    CHECK(bs->lpVtbl->Read(bs, read_buf, (ULONG)sizeof(read_buf), &got) == HR_OK);
    CHECK(got == (ULONG)(sizeof(kPayload) - 1u));
    CHECK(memcmp(read_buf, kPayload, got) == 0);
    bs->lpVtbl->Release(bs);

    // Double EndCreateObject and post-completion CancelObjectCreation fail.
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, cap_cb.result, &kind_tmp, &obj_tmp) == HR_MF_UNEXPECTED);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, cookie) == HR_MF_UNEXPECTED);
    ((UnkObj *)cookie)->lpVtbl->Release(cookie);
    ((UnkObj *)cap_cb.result)->lpVtbl->Release(cap_cb.result);
    cap_cb.result = NULL;

    // Re-entrant EndCreateObject inside Invoke + MF_RESOLUTION_WRITE writable open.
    ReentrantSchemeCallback rscheme_cb;
    rscheme_cb.lpVtbl = &g_rscheme_cb_vtbl;
    rscheme_cb.refs = 1;
    rscheme_cb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    rscheme_cb.handler = handler;
    rscheme_cb.end_hr = HR_UNEXPECTED;
    rscheme_cb.obj_type = 0;
    rscheme_cb.obj = NULL;
    CHECK(rscheme_cb.event != NULL);

    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, sample_url, MF_RESOLUTION_WRITE_VAL, NULL, NULL, &rscheme_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(rscheme_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(rscheme_cb.end_hr == HR_OK);
    CHECK(rscheme_cb.obj_type == MF_OBJECT_BYTESTREAM_VAL);
    CHECK(rscheme_cb.obj != NULL);
    ByteStreamObj *rw_bs = (ByteStreamObj *)rscheme_cb.obj;
    const BYTE kPatch[] = { 'R', 'W', '1', '2', '4' };
    ULONG written = 0;
    CHECK(rw_bs->lpVtbl->Write(rw_bs, kPatch, (ULONG)sizeof(kPatch), &written) == HR_OK);
    CHECK(written == (ULONG)sizeof(kPatch));
    rw_bs->lpVtbl->Release(rw_bs);
    CloseHandle(rscheme_cb.event);

    // Reentrant callback making ppCancelCookie read-only during AddRef must fail with E_POINTER.
    {
        uint8_t *cookie_page = (uint8_t *)VirtualAlloc(
            NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(cookie_page != NULL);
        HostileCallback ro_cb;
        memset(&ro_cb, 0, sizeof(ro_cb));
        ro_cb.lpVtbl = &g_hostile_cb_vtbl;
        ro_cb.refs = 1;
        ro_cb.mode = HOSTILE_PROTECT_RO;
        ro_cb.target = cookie_page;
        ro_cb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
        CHECK(ro_cb.event != NULL);
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, sample_url, 0u, NULL, (void **)cookie_page, &ro_cb, NULL) == HR_POINTER);
        CHECK(WaitForSingleObject(ro_cb.event, 5000u) == WAIT_OBJECT_0);
        for (int spin = 0; spin < 5000 && InterlockedCompareExchange(&ro_cb.refs, 1, 1) > 1; ++spin) {
            Sleep(1u);
        }
        CHECK(InterlockedCompareExchange(&ro_cb.refs, 1, 1) == 1);
        CloseHandle(ro_cb.event);
        VirtualFree(cookie_page, 0u, MEM_RELEASE);
    }

    // Reentrant final Release of FileSchemePlugin during callback AddRef:
    // operation pin keeps outer BeginCreateObject safe; stale ref fails afterwards.
    {
        void *eph_raw = NULL;
        CHECK(pMFCreateFileSchemePlugin(&kIidMfSchemeHandler, &eph_raw) == HR_OK);
        CHECK(eph_raw != NULL);
        SchemeHandlerObj *eph = (SchemeHandlerObj *)eph_raw;
        const SchemeHandlerVtbl *saved_scheme_vtbl = eph->lpVtbl;
        HostileCallback rel_cb;
        memset(&rel_cb, 0, sizeof(rel_cb));
        rel_cb.lpVtbl = &g_hostile_cb_vtbl;
        rel_cb.refs = 1;
        rel_cb.mode = HOSTILE_RELEASE_OWNER;
        rel_cb.target = eph;
        rel_cb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
        CHECK(rel_cb.event != NULL);
        CHECK(eph->lpVtbl->BeginCreateObject(
            eph, sample_url, 0u, NULL, NULL, &rel_cb, NULL) == HR_OK);
        CHECK(WaitForSingleObject(rel_cb.event, 5000u) == WAIT_OBJECT_0);
        for (int spin = 0; spin < 5000 && InterlockedCompareExchange(&rel_cb.refs, 1, 1) > 1; ++spin) {
            Sleep(1u);
        }
        CHECK(InterlockedCompareExchange(&rel_cb.refs, 1, 1) == 1);
        CloseHandle(rel_cb.event);
        CHECK(saved_scheme_vtbl->AddRef(eph) == 0u);
        CHECK(saved_scheme_vtbl->Release(eph) == 0u);
        CHECK(saved_scheme_vtbl->CancelObjectCreation(eph, &cap_cb) == HR_INVALIDARG);
    }

    {
        const SchemeHandlerVtbl *saved_h_vtbl = handler->lpVtbl;
        CHECK(handler->lpVtbl->Release(handler) == 0u);
        CHECK(saved_h_vtbl->AddRef(handler) == 0u);
        CHECK(saved_h_vtbl->Release(handler) == 0u);
        CHECK(saved_h_vtbl->CancelObjectCreation(handler, &cap_cb) == HR_INVALIDARG);
    }

    BYTE verify_buf[64];
    DWORD verify_len = 0;
    CHECK(read_host_file(sample_path, verify_buf, (DWORD)sizeof(verify_buf), &verify_len));
    CHECK(verify_len >= (DWORD)sizeof(kPatch) && memcmp(verify_buf, kPatch, sizeof(kPatch)) == 0);

    // ========================================================================
    // 2. MFCreateFileBlockMap
    // ========================================================================
    uint8_t odd_path[1024];
    copy_wide_odd(odd_path, sizeof(odd_path), blocks_path);

    CHECK(pMFCreateFileBlockMap(
        4096u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL) == HR_POINTER);
    CHECK(pMFCreateFileBlockMap(
        4096u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, (void **)noaccess) == HR_POINTER);
    CHECK(pMFCreateFileBlockMap(
        4096u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, (void **)ro_page) == HR_POINTER);
    CHECK(pMFCreateFileBlockMap(
        4096u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, (void **)straddle4) == HR_POINTER);
    CHECK(pMFCreateFileBlockMap(
        4096u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, (void **)wrap_ptr) == HR_POINTER);

    tmp_out = (void *)(uintptr_t)0x9999u;
    CHECK(pMFCreateFileBlockMap(
        0u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out) == HR_INVALIDARG);
    CHECK(tmp_out == NULL);
    CHECK(pMFCreateFileBlockMap(
        4096u, NULL, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out) == HR_INVALIDARG);
    CHECK(pMFCreateFileBlockMap(
        4096u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out) == HR_INVALIDARG);
    CHECK(pMFCreateFileBlockMap(
        4096u, (LPCWSTR)noaccess, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out) == HR_POINTER);
    CHECK(pMFCreateFileBlockMap(
        4096u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        (LPSECURITY_ATTRIBUTES)noaccess, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out)
        == HR_POINTER);
    CHECK(pMFCreateFileBlockMap(
        MAX_BLOCK_SIZE_VAL + 1u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out)
        == HR_INVALIDARG);

    // Guest local VFS rejections for MFCreateFileBlockMap (UNC, devices, pipes,
    // NT namespaces, alternate streams, directories, and unmounted drives).
    {
        static const WCHAR *const kBadPaths[] = {
            L"\\\\server\\share\\a.dat",
            L"//server/share/a.dat",
            L"\\\\.\\PhysicalDrive0",
            L"\\\\.\\pipe\\plugin124",
            L"\\??\\C:\\a.dat",
            L"\\DosDevices\\C:\\a.dat",
            L"\\Device\\HarddiskVolume1\\a.dat",
        };
        for (size_t i = 0; i < sizeof(kBadPaths) / sizeof(kBadPaths[0]); ++i) {
            tmp_out = (void *)(uintptr_t)0x5555u;
            CHECK(pMFCreateFileBlockMap(
                4096u, kBadPaths[i], GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
                NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out) == HR_INVALIDARG);
            CHECK(tmp_out == NULL);
        }
        WCHAR nul_path[MAX_PATH];
        WCHAR ads_path[MAX_PATH];
        swprintf(nul_path, MAX_PATH, L"%ls\\NUL", work_dir);
        swprintf(ads_path, MAX_PATH, L"%ls\\file.dat:ads", work_dir);
        tmp_out = (void *)(uintptr_t)0x5555u;
        CHECK(pMFCreateFileBlockMap(
            4096u, nul_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out) == HR_INVALIDARG);
        CHECK(tmp_out == NULL);
        tmp_out = (void *)(uintptr_t)0x5555u;
        CHECK(pMFCreateFileBlockMap(
            4096u, ads_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out) == HR_INVALIDARG);
        CHECK(tmp_out == NULL);
        tmp_out = (void *)(uintptr_t)0x5555u;
        CHECK(pMFCreateFileBlockMap(
            4096u, work_dir, GENERIC_READ, FILE_SHARE_READ,
            NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS_VAL, &tmp_out) < 0);
        CHECK(tmp_out == NULL);
        tmp_out = (void *)(uintptr_t)0x5555u;
        CHECK(pMFCreateFileBlockMap(
            4096u, L"Q:\\unmounted\\blocks.dat", GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &tmp_out) == HR_PATH_NOT_FOUND);
        CHECK(tmp_out == NULL);
    }

    // Non-multiple existing file size must fail with E_UNEXPECTED.
    BYTE odd_bytes[77];
    memset(odd_bytes, 0x33, sizeof(odd_bytes));
    CHECK(write_host_file(odd_size_path, odd_bytes, (DWORD)sizeof(odd_bytes)));
    tmp_out = (void *)(uintptr_t)0x7777u;
    CHECK(pMFCreateFileBlockMap(
        4096u, odd_size_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, &tmp_out) == HR_UNEXPECTED);
    CHECK(tmp_out == NULL);

    // Create block map with non-sector-aligned block size (1000) and odd path/output.
    uint8_t odd_map[10];
    memset(odd_map, 0x44, sizeof(odd_map));
    CHECK(pMFCreateFileBlockMap(
        1000u, (LPCWSTR)(odd_path + 1), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, (void **)(odd_map + 1)) == HR_OK);
    CHECK(odd_map[0] == 0x44 && odd_map[9] == 0x44);
    memset(odd_path, 'Z', sizeof(odd_path));
    BlockMapObj *map1 = (BlockMapObj *)rd_ptr(odd_map + 1);
    CHECK(map1 != NULL);

    void *qi_map = NULL;
    CHECK(map1->lpVtbl->QueryInterface(map1, &kIidMfBlockMap, &qi_map) == HR_OK);
    CHECK(qi_map == (void *)map1);
    ((UnkObj *)qi_map)->lpVtbl->Release(qi_map);
    qi_bad = (void *)(uintptr_t)0x1111u;
    CHECK(map1->lpVtbl->QueryInterface(map1, &kIidMfAttributes, &qi_bad) == HR_NOINTERFACE);
    CHECK(qi_bad == NULL);

    // Odd-aligned GetBlockCount & GetBlockSize.
    uint8_t odd_cnt[6];
    uint8_t odd_bsz[6];
    memset(odd_cnt, 0x11, sizeof(odd_cnt));
    memset(odd_bsz, 0x22, sizeof(odd_bsz));
    CHECK(map1->lpVtbl->GetBlockCount(map1, (DWORD *)(odd_cnt + 1)) == HR_OK);
    CHECK(map1->lpVtbl->GetBlockSize(map1, (DWORD *)(odd_bsz + 1)) == HR_OK);
    CHECK(odd_cnt[0] == 0x11 && odd_cnt[5] == 0x11);
    CHECK(odd_bsz[0] == 0x22 && odd_bsz[5] == 0x22);
    CHECK(rd_u32(odd_cnt + 1) == 0u);
    DWORD block_size = rd_u32(odd_bsz + 1);
    {
        WCHAR vol_root[4];
        vol_root[0] = work_dir[0];
        vol_root[1] = L':';
        vol_root[2] = L'\\';
        vol_root[3] = 0;
        DWORD spc = 0u, bps = 0u, fc = 0u, tc = 0u;
        CHECK(GetDiskFreeSpaceW(vol_root, &spc, &bps, &fc, &tc));
        CHECK(bps > 0u);
        DWORD expected_bsz = ((1000u - 1u) / bps + 1u) * bps;
        CHECK(block_size == expected_bsz);
    }

    // Header-overlap output, overlapping CreateBlock outputs, tampered live header,
    // and forged BlockMap COM header rejections.
    CHECK(map1->lpVtbl->GetBlockCount(map1, (DWORD *)map1) == HR_POINTER);
    {
        uint64_t overlap_slot = 0u;
        CHECK(map1->lpVtbl->CreateBlock(
            map1, (DWORD *)&overlap_slot, (void **)&overlap_slot) == HR_INVALIDARG);
    }
    {
        const BlockMapVtbl *orig_vtbl = map1->lpVtbl;
        DWORD tcnt = 0u;
        map1->lpVtbl = (const BlockMapVtbl *)noaccess;
        CHECK(orig_vtbl->GetBlockCount(map1, &tcnt) == HR_INVALIDARG);
        CHECK(orig_vtbl->AddRef(map1) == 0u);
        CHECK(orig_vtbl->Release(map1) == 0u);
        map1->lpVtbl = orig_vtbl;
        CHECK(map1->lpVtbl->GetBlockCount(map1, &tcnt) == HR_OK && tcnt == 0u);
    }
    {
        ForgedComObj forged_map;
        forged_map.lpVtbl = map1->lpVtbl;
        forged_map.refs = 1u;
        forged_map.bogus = (uintptr_t)0xCAFEBABEu;
        BlockMapObj *fm = (BlockMapObj *)&forged_map;
        void *fout = (void *)(uintptr_t)0x1234u;
        DWORD fdw = 0u;
        CHECK(fm->lpVtbl->QueryInterface(fm, &kIidMfBlockMap, &fout) == HR_INVALIDARG);
        CHECK(fout == NULL);
        CHECK(fm->lpVtbl->AddRef(fm) == 0u);
        CHECK(fm->lpVtbl->Release(fm) == 0u);
        CHECK(fm->lpVtbl->GetBlockCount(fm, &fdw) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->GetBlockSize(fm, &fdw) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->CreateBlock(fm, &fdw, &fout) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->TrimEndingBlocks(fm, 1u) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->CommitBlock(fm, fm) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->GetBlock(fm, 0u, 0u, &fout) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->BeginGetBlock(fm, 0u, 0u, &cap_cb, NULL) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->EndGetBlock(fm, fm, &fout) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->BeginFlush(fm, &cap_cb, NULL) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->EndFlush(fm, fm) == HR_INVALIDARG);
        CHECK(fm->lpVtbl->Close(fm) == HR_INVALIDARG);
    }

    // CreateBlock -> IMFMediaBuffer Lock/Write/Unlock + SetCurrentLength(E_NOTIMPL).
    DWORD idx0 = 99u;
    void *buf0_raw = NULL;
    CHECK(map1->lpVtbl->CreateBlock(map1, &idx0, &buf0_raw) == HR_OK);
    CHECK(idx0 == 0u && buf0_raw != NULL);
    MediaBufferObj *buf0 = (MediaBufferObj *)buf0_raw;
    void *qi_buf = NULL;
    CHECK(buf0->lpVtbl->QueryInterface(buf0, &kIidMfMediaBuffer, &qi_buf) == HR_OK);
    ((UnkObj *)qi_buf)->lpVtbl->Release(qi_buf);
    CHECK(buf0->lpVtbl->SetCurrentLength(buf0, 16u) == HR_NOTIMPL);
    CHECK(buf0->lpVtbl->Lock(buf0, (BYTE **)ro_page, NULL, NULL) == HR_POINTER);

    BYTE *locked_ptr = NULL;
    DWORD max_len = 0, cur_len = 0;
    CHECK(buf0->lpVtbl->Lock(buf0, &locked_ptr, &max_len, &cur_len) == HR_OK);
    CHECK(locked_ptr != NULL && max_len == block_size && cur_len == block_size);
    const char kBlockPattern[] = "BLOCK0-PERSISTED-GUEST-124!";
    memcpy(locked_ptr, kBlockPattern, sizeof(kBlockPattern) - 1u);
    CHECK(buf0->lpVtbl->Unlock(buf0) == HR_OK);

    // CommitBlock + negative/guard/forged/non-callback/pinned-trim checks.
    CHECK(map1->lpVtbl->CommitBlock(map1, buf0) == HR_OK);
    CHECK(map1->lpVtbl->CommitBlock(map1, NULL) == HR_INVALIDARG);
    CHECK(map1->lpVtbl->CommitBlock(map1, noaccess) == HR_INVALIDARG);
    CHECK(map1->lpVtbl->CommitBlock(map1, map1) == HR_INVALIDARG);
    CHECK(map1->lpVtbl->BeginGetBlock(map1, 0u, 0u, map1, NULL) == HR_INVALIDARG);
    CHECK(map1->lpVtbl->BeginFlush(map1, buf0, NULL) == HR_INVALIDARG);
    CHECK(buf0->lpVtbl->GetCurrentLength(buf0, (DWORD *)buf0) == HR_POINTER);
    {
        ForgedComObj forged_buf;
        forged_buf.lpVtbl = buf0->lpVtbl;
        forged_buf.refs = 1u;
        forged_buf.bogus = (uintptr_t)0xFEEDFACEu;
        MediaBufferObj *fb = (MediaBufferObj *)&forged_buf;
        void *fout = (void *)(uintptr_t)0x1234u;
        BYTE *fp = NULL;
        DWORD fdw = 0u;
        CHECK(fb->lpVtbl->QueryInterface(fb, &kIidMfMediaBuffer, &fout) == HR_INVALIDARG);
        CHECK(fout == NULL);
        CHECK(fb->lpVtbl->AddRef(fb) == 0u);
        CHECK(fb->lpVtbl->Release(fb) == 0u);
        CHECK(fb->lpVtbl->Lock(fb, &fp, NULL, NULL) == HR_INVALIDARG);
        CHECK(fb->lpVtbl->Unlock(fb) == HR_INVALIDARG);
        CHECK(fb->lpVtbl->GetCurrentLength(fb, &fdw) == HR_INVALIDARG);
        CHECK(fb->lpVtbl->SetCurrentLength(fb, 16u) == HR_INVALIDARG);
        CHECK(fb->lpVtbl->GetMaxLength(fb, &fdw) == HR_INVALIDARG);
        CHECK(map1->lpVtbl->CommitBlock(map1, fb) == HR_INVALIDARG);
    }
    // Hostile callback mutating its own vtable during AddRef must be rejected
    // after reentry without jumping to corrupted Release/Invoke.
    {
        HostileCallback bad_cb;
        memset(&bad_cb, 0, sizeof(bad_cb));
        bad_cb.lpVtbl = &g_hostile_cb_vtbl;
        bad_cb.refs = 1;
        bad_cb.mode = HOSTILE_CORRUPT_VTBL;
        bad_cb.target = noaccess;
        CHECK(map1->lpVtbl->BeginGetBlock(map1, 0u, 0u, &bad_cb, NULL) == HR_POINTER);
        CHECK(bad_cb.release_calls == 0);
        bad_cb.lpVtbl = &g_hostile_cb_vtbl;
        bad_cb.fired = 0;
        CHECK(map1->lpVtbl->BeginFlush(map1, &bad_cb, NULL) == HR_POINTER);
        CHECK(bad_cb.release_calls == 0);
    }
    CHECK(map1->lpVtbl->TrimEndingBlocks(map1, 1u) == HR_UNEXPECTED);
    CHECK(map1->lpVtbl->TrimEndingBlocks(map1, 2u) == HR_MF_INVALIDINDEX);

    // BeginFlush / EndFlush + double EndFlush rejection.
    CHECK(map1->lpVtbl->BeginFlush(map1, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(cap_cb.result != NULL);
    void *flush_res = cap_cb.result;
    cap_cb.result = NULL;
    CHECK(map1->lpVtbl->EndFlush(map1, flush_res) == HR_OK);
    CHECK(map1->lpVtbl->EndFlush(map1, flush_res) == HR_INVALIDARG);
    {
        ForgedComObj forged_ar;
        forged_ar.lpVtbl = ((UnkObj *)flush_res)->lpVtbl;
        forged_ar.refs = 1u;
        forged_ar.bogus = 0u;
        void *fbuf = (void *)(uintptr_t)0x4444u;
        CHECK(map1->lpVtbl->EndGetBlock(map1, &forged_ar, &fbuf) == HR_INVALIDARG);
        CHECK(fbuf == NULL);
        CHECK(map1->lpVtbl->EndFlush(map1, &forged_ar) == HR_INVALIDARG);
    }

    // Release buf0, verify stale buffer ref is rejected, and test re-entrant
    // BeginGetBlock -> EndGetBlock + GetBlockCount inside Invoke.
    {
        const MediaBufferVtbl *saved_buf_vtbl = buf0->lpVtbl;
        CHECK(buf0->lpVtbl->Release(buf0) == 0u);
        CHECK(saved_buf_vtbl->AddRef(buf0) == 0u);
        CHECK(saved_buf_vtbl->Release(buf0) == 0u);
        CHECK(saved_buf_vtbl->Unlock(buf0) == HR_INVALIDARG);
        CHECK(map1->lpVtbl->CommitBlock(map1, buf0) == HR_INVALIDARG);
    }
    ReentrantBlockCallback rblock_cb;
    rblock_cb.lpVtbl = &g_rblock_cb_vtbl;
    rblock_cb.refs = 1;
    rblock_cb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    rblock_cb.map = map1;
    rblock_cb.end_hr = HR_UNEXPECTED;
    rblock_cb.count_seen = 0;
    CHECK(rblock_cb.event != NULL);

    CHECK(map1->lpVtbl->BeginGetBlock(map1, 0u, 1u, &rblock_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(rblock_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(rblock_cb.end_hr == HR_OK);
    CHECK(rblock_cb.count_seen == 1u);
    CloseHandle(rblock_cb.event);

    // Close map1 -> closed-state errors & stale ref rejection after final Release.
    CHECK(map1->lpVtbl->Close(map1) == HR_OK);
    void *closed_buf = NULL;
    CHECK(map1->lpVtbl->GetBlock(map1, 0u, 0u, &closed_buf) == HR_MF_SHUTDOWN);
    CHECK(map1->lpVtbl->CreateBlock(map1, &idx0, &closed_buf) == HR_MF_INVALIDREQUEST);
    CHECK(map1->lpVtbl->BeginFlush(map1, &cap_cb, NULL) == HR_MF_INVALIDREQUEST);
    {
        const BlockMapVtbl *saved_map_vtbl = map1->lpVtbl;
        DWORD stale_cnt = 0u;
        CHECK(map1->lpVtbl->Release(map1) == 0u);
        CHECK(saved_map_vtbl->AddRef(map1) == 0u);
        CHECK(saved_map_vtbl->Release(map1) == 0u);
        CHECK(saved_map_vtbl->GetBlockCount(map1, &stale_cnt) == HR_INVALIDARG);
    }

    // Reopen via OPEN_EXISTING and verify persistence + cross-instance rejections.
    void *map2_raw = NULL;
    CHECK(pMFCreateFileBlockMap(
        block_size, blocks_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, &map2_raw) == HR_OK);
    CHECK(map2_raw != NULL);
    BlockMapObj *map2 = (BlockMapObj *)map2_raw;
    DWORD cnt2 = 0;
    CHECK(map2->lpVtbl->GetBlockCount(map2, &cnt2) == HR_OK);
    CHECK(cnt2 == 1u);

    // Cache-only GetBlock(0, 1) misses before BeginGetBlock.
    void *miss_buf = (void *)(uintptr_t)0x3333u;
    CHECK(map2->lpVtbl->GetBlock(map2, 0u, 1u, &miss_buf) == HR_MF_INVALIDREQUEST);
    CHECK(miss_buf == NULL);

    CHECK(map2->lpVtbl->BeginGetBlock(map2, 0u, 1u, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(cap_cb.result != NULL);
    void *get_res = cap_cb.result;
    cap_cb.result = NULL;

    void *loaded_raw = NULL;
    CHECK(map2->lpVtbl->EndGetBlock(map2, get_res, &loaded_raw) == HR_OK);
    CHECK(loaded_raw != NULL);
    MediaBufferObj *loaded = (MediaBufferObj *)loaded_raw;
    BYTE *ptr2 = NULL;
    CHECK(loaded->lpVtbl->Lock(loaded, &ptr2, NULL, NULL) == HR_OK);
    CHECK(ptr2 != NULL && memcmp(ptr2, kBlockPattern, sizeof(kBlockPattern) - 1u) == 0);
    CHECK(loaded->lpVtbl->Unlock(loaded) == HR_OK);

    // Cross-instance CommitBlock / EndGetBlock / EndFlush must reject foreign objects.
    void *map_other_raw = NULL;
    CHECK(pMFCreateFileBlockMap(
        block_size, other_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &map_other_raw) == HR_OK);
    CHECK(map_other_raw != NULL);
    BlockMapObj *map_other = (BlockMapObj *)map_other_raw;
    CHECK(map_other->lpVtbl->CommitBlock(map_other, loaded) == HR_INVALIDARG);
    void *cross_buf = (void *)(uintptr_t)0x2222u;
    CHECK(map_other->lpVtbl->EndGetBlock(map_other, get_res, &cross_buf) == HR_INVALIDARG);
    CHECK(cross_buf == NULL);
    CHECK(map_other->lpVtbl->EndFlush(map_other, flush_res) == HR_INVALIDARG);
    CHECK(map_other->lpVtbl->Close(map_other) == HR_OK);
    map_other->lpVtbl->Release(map_other);

    // Resident cache-only GetBlock(0, 1) hits while loaded is alive.
    void *hit_buf = NULL;
    CHECK(map2->lpVtbl->GetBlock(map2, 0u, 1u, &hit_buf) == HR_OK);
    CHECK(hit_buf != NULL);
    ((UnkObj *)hit_buf)->lpVtbl->Release(hit_buf);
    loaded->lpVtbl->Release(loaded);
    ((UnkObj *)get_res)->lpVtbl->Release(get_res);
    ((UnkObj *)flush_res)->lpVtbl->Release(flush_res);

    // TrimEndingBlocks(1) truncates backing file to 0 bytes.
    CHECK(map2->lpVtbl->TrimEndingBlocks(map2, 1u) == HR_OK);
    CHECK(map2->lpVtbl->GetBlockCount(map2, &cnt2) == HR_OK);
    CHECK(cnt2 == 0u);
    CHECK(map2->lpVtbl->Close(map2) == HR_OK);
    map2->lpVtbl->Release(map2);

    HANDLE hf = CreateFileW(
        blocks_path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
        OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    LARGE_INTEGER fsz;
    fsz.QuadPart = -1;
    CHECK(GetFileSizeEx(hf, &fsz));
    CloseHandle(hf);
    CHECK(fsz.QuadPart == 0);

    // Verify dirty writeback on last CFileBuffer::Release (without explicit
    // BeginFlush), safe handle lifetime release, and read-only access checks.
    {
        WCHAR wb_path[MAX_PATH];
        swprintf(wb_path, MAX_PATH, L"%ls\\writeback.dat", work_dir);
        void *wb_raw = NULL;
        CHECK(pMFCreateFileBlockMap(
            block_size, wb_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &wb_raw) == HR_OK);
        CHECK(wb_raw != NULL);
        BlockMapObj *wb_map = (BlockMapObj *)wb_raw;
        DWORD wb_idx = 99u;
        void *wb_buf_raw = NULL;
        CHECK(wb_map->lpVtbl->CreateBlock(wb_map, &wb_idx, &wb_buf_raw) == HR_OK);
        CHECK(wb_idx == 0u && wb_buf_raw != NULL);
        MediaBufferObj *wb_buf = (MediaBufferObj *)wb_buf_raw;
        BYTE *wb_ptr = NULL;
        CHECK(wb_buf->lpVtbl->Lock(wb_buf, &wb_ptr, NULL, NULL) == HR_OK);
        const char kWbMsg[] = "RELEASE-WRITEBACK-124!";
        memcpy(wb_ptr, kWbMsg, sizeof(kWbMsg) - 1u);
        CHECK(wb_buf->lpVtbl->Unlock(wb_buf) == HR_OK);
        CHECK(wb_map->lpVtbl->CommitBlock(wb_map, wb_buf) == HR_OK);
        // Release buffer without BeginFlush -> serialized writeback must persist.
        wb_buf->lpVtbl->Release(wb_buf);
        CHECK(wb_map->lpVtbl->Close(wb_map) == HR_OK);
        wb_map->lpVtbl->Release(wb_map);

        // Exclusive open succeeds after Close+Release (handle & share lease freed).
        HANDLE excl = CreateFileW(
            wb_path, GENERIC_READ | GENERIC_WRITE, 0u, NULL,
            OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(excl != INVALID_HANDLE_VALUE);
        CloseHandle(excl);

        // Read-only reopen: reads persisted bytes, rejects mutating methods.
        void *ro_raw = NULL;
        CHECK(pMFCreateFileBlockMap(
            block_size, wb_path, GENERIC_READ, FILE_SHARE_READ,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, &ro_raw) == HR_OK);
        CHECK(ro_raw != NULL);
        BlockMapObj *ro_map = (BlockMapObj *)ro_raw;
        CHECK(ro_map->lpVtbl->CreateBlock(ro_map, &wb_idx, NULL) == HR_ACCESS_DENIED);
        CHECK(ro_map->lpVtbl->TrimEndingBlocks(ro_map, 1u) == HR_ACCESS_DENIED);
        CHECK(ro_map->lpVtbl->BeginFlush(ro_map, &cap_cb, NULL) == HR_ACCESS_DENIED);

        CHECK(ro_map->lpVtbl->BeginGetBlock(ro_map, 0u, 1u, &cap_cb, NULL) == HR_OK);
        CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
        CHECK(cap_cb.result != NULL);
        void *ro_res = cap_cb.result;
        cap_cb.result = NULL;
        void *ro_buf_raw = NULL;
        CHECK(ro_map->lpVtbl->EndGetBlock(ro_map, ro_res, &ro_buf_raw) == HR_OK);
        CHECK(ro_buf_raw != NULL);
        MediaBufferObj *ro_buf = (MediaBufferObj *)ro_buf_raw;
        BYTE *ro_ptr = NULL;
        CHECK(ro_buf->lpVtbl->Lock(ro_buf, &ro_ptr, NULL, NULL) == HR_OK);
        CHECK(ro_ptr != NULL && memcmp(ro_ptr, kWbMsg, sizeof(kWbMsg) - 1u) == 0);
        CHECK(ro_buf->lpVtbl->Unlock(ro_buf) == HR_OK);
        CHECK(ro_map->lpVtbl->CommitBlock(ro_map, ro_buf) == HR_ACCESS_DENIED);
        ro_buf->lpVtbl->Release(ro_buf);
        ((UnkObj *)ro_res)->lpVtbl->Release(ro_res);
        CHECK(ro_map->lpVtbl->Close(ro_map) == HR_OK);
        ro_map->lpVtbl->Release(ro_map);
        DeleteFileW(wb_path);
    }

    // Clean up isolated fixtures & platform.
    CloseHandle(cap_cb.event);
    DeleteFileW(sample_path);
    DeleteFileW(blocks_path);
    DeleteFileW(odd_size_path);
    DeleteFileW(other_path);
    RemoveDirectoryW(work_dir);
    VirtualFree(pair, 0u, MEM_RELEASE);
    VirtualFree(ro_page, 0u, MEM_RELEASE);
    CHECK(pMFShutdown() == HR_OK);
    puts("PASS zero_plugin124");
    return 0;
}
