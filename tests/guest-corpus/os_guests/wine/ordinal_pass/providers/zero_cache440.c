// Dynamic Win64 guest test for retail-verified local guest-backed
// mf.dll!MFCreateByteCacheFile (mfnetcore.dll RVA 0xab780, IMFByteCacheFile
// vtable 0xcc2f8, IMFByteCacheSegment vtable 0xcc350, 16-byte BeginWrite
// descriptors, 32-byte EndRead descriptors, IMFBlockMap backing).
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define PAGE_STRIDE 0x4000u
#define MF_VERSION_VAL 0x00020070u

#define HR_OK                    ((HRESULT)0x00000000L)
#define HR_FALSE                 ((HRESULT)0x00000001L)
#define HR_NOTIMPL               ((HRESULT)0x80004001L)
#define HR_NOINTERFACE           ((HRESULT)0x80004002L)
#define HR_POINTER               ((HRESULT)0x80004003L)
#define HR_UNEXPECTED            ((HRESULT)0x8000FFFFL)
#define HR_FILE_NOT_FOUND        ((HRESULT)0x80070002L)
#define HR_ACCESS_DENIED         ((HRESULT)0x80070005L)
#define HR_INVALIDARG            ((HRESULT)0x80070057L)
#define HR_ALREADY_EXISTS        ((HRESULT)0x800700B7L)
#define HR_MF_INVALIDREQUEST     ((HRESULT)0xC00D36B2L)
#define HR_MF_INVALID_FILE_FMT   ((HRESULT)0xC00D36BEL)

#define CACHE_OPEN_PERSISTENT    0x00000001u
#define SEG_ACCESS_READ          0x00000001u
#define SEG_ACCESS_READWRITE     0x00000003u
#define SEG_OPEN_FAIL_IF_EXIST   0x00000010u
#define SEG_OPEN_FAIL_IF_MISSING 0x00000040u
#define SEG_SEEK_BEGIN           0u
#define SEG_SEEK_CURRENT         1u
#define SEG_TRIM_BEGIN           0u
#define SEG_TRIM_END             1u

typedef HRESULT (WINAPI *PFN_MFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PFN_MFShutdown)(void);
typedef HRESULT (WINAPI *PFN_MFCreateFileBlockMap)(
    DWORD, LPCWSTR, DWORD, DWORD, LPSECURITY_ATTRIBUTES, DWORD, DWORD, void **);
typedef HRESULT (WINAPI *PFN_MFCreateByteCacheFile)(void *, void **);

static const GUID kIidUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIidMfAsyncCallback = {
    0xa27003cfu, 0x2354u, 0x4f2au,
    { 0x8du, 0x6au, 0xabu, 0x7cu, 0xffu, 0x15u, 0x43u, 0x7eu }
};
static const GUID kIidMfMediaBuffer = {
    0x045fa593u, 0x8799u, 0x42b8u,
    { 0xbcu, 0x8du, 0x89u, 0x68u, 0xc6u, 0x45u, 0x35u, 0x07u }
};
static const GUID kIidMfByteCacheFile = {
    0xb32f3956u, 0x5504u, 0x48a2u,
    { 0x80u, 0xc9u, 0xe8u, 0x37u, 0x3cu, 0x2au, 0x1au, 0x11u }
};
static const GUID kIidMfByteCacheSegment = {
    0xc4a0381du, 0xa1dau, 0x4e0fu,
    { 0xa8u, 0x36u, 0x8fu, 0x72u, 0xd0u, 0x43u, 0xe2u, 0xd1u }
};
static const GUID kIidBogus = {
    0x11111111u, 0x2222u, 0x3333u,
    { 0x44u, 0x44u, 0x55u, 0x55u, 0x55u, 0x55u, 0x55u, 0x55u }
};
static const GUID kSegIdPrimary = {
    0xaaaaaaaau, 0xbbbbu, 0x4cccu,
    { 0x8du, 0xddu, 0xeeu, 0xeeu, 0xeeu, 0xeeu, 0xeeu, 0xeeu }
};
static const GUID kSegIdSecond = {
    0x12345678u, 0x1234u, 0x4123u,
    { 0x81u, 0x23u, 0x12u, 0x34u, 0x56u, 0x78u, 0x9au, 0xbcu }
};
static const uint8_t kRetailBlock0Magic[16] = {
    0x4bu, 0x28u, 0x7au, 0xaau, 0x1eu, 0x42u, 0xa2u, 0x42u,
    0x9fu, 0x9bu, 0x16u, 0xfbu, 0x16u, 0x21u, 0xf1u, 0xbbu
};

// Verified Win64 BeginWrite (16-byte) and EndRead (32-byte) descriptors.
typedef struct WriteBufferDesc {
    const BYTE *pbData;
    DWORD cbData;
    DWORD dwPad;
} WriteBufferDesc;

typedef struct ReadBufferDesc {
    BYTE *pbData;
    DWORD cbData;
    DWORD dwPad0;
    void *pMediaBuffer;
    DWORD cbOffset;
    DWORD dwPad1;
} ReadBufferDesc;

typedef char assert_write_desc_16[(sizeof(WriteBufferDesc) == 16u) ? 1 : -1];
typedef char assert_read_desc_32[(sizeof(ReadBufferDesc) == 32u) ? 1 : -1];

typedef struct UnkVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} UnkVtbl;

typedef struct UnkObj {
    const UnkVtbl *lpVtbl;
} UnkObj;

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

typedef struct ByteCacheFileVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *CreateSegment)(void *, const GUID *, DWORD, DWORD, void **);
    HRESULT (STDMETHODCALLTYPE *RemoveSegment)(void *, const GUID *);
    HRESULT (STDMETHODCALLTYPE *BeginOpen)(void *, void *, DWORD, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndOpen)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *BeginFlush)(void *, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndFlush)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *Close)(void *);
} ByteCacheFileVtbl;

typedef struct ByteCacheFileObj {
    const ByteCacheFileVtbl *lpVtbl;
} ByteCacheFileObj;

typedef struct ByteCacheSegmentVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetLimits)(void *, uint64_t *, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *GetCurrentPosition)(void *, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *Seek)(void *, DWORD, int64_t, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *IsEndOfSegment)(void *, BOOL *);
    HRESULT (STDMETHODCALLTYPE *BeginWrite)(void *, const WriteBufferDesc *, DWORD, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndWrite)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *BeginRead)(void *, DWORD, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndRead)(void *, void *, ReadBufferDesc **, DWORD *);
    HRESULT (STDMETHODCALLTYPE *BeginTrim)(void *, uint64_t, DWORD, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndTrim)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *Close)(void *);
    HRESULT (STDMETHODCALLTYPE *Clone)(void *, DWORD, void **);
} ByteCacheSegmentVtbl;

typedef struct ByteCacheSegmentObj {
    const ByteCacheSegmentVtbl *lpVtbl;
} ByteCacheSegmentObj;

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
} CaptureCallback;

static HRESULT STDMETHODCALLTYPE cap_qi(void *self, const GUID *riid, void **ppv) {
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

static ULONG STDMETHODCALLTYPE cap_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((CaptureCallback *)self)->refs);
}

static ULONG STDMETHODCALLTYPE cap_release(void *self) {
    return (ULONG)InterlockedDecrement(&((CaptureCallback *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE cap_params(void *self, DWORD *flags, DWORD *queue) {
    (void)self;
    (void)flags;
    (void)queue;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE cap_invoke(void *self, void *pResult) {
    CaptureCallback *cb = (CaptureCallback *)self;
    if (pResult) {
        ((UnkObj *)pResult)->lpVtbl->AddRef(pResult);
    }
    cb->result = pResult;
    SetEvent(cb->event);
    return HR_OK;
}

static const AsyncCallbackVtbl g_cap_vtbl = {
    cap_qi, cap_addref, cap_release, cap_params, cap_invoke
};

typedef struct HostileCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    volatile LONG fired;
    volatile LONG releases;
    void *corrupt_vtbl;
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
        cb->lpVtbl = (const AsyncCallbackVtbl *)cb->corrupt_vtbl;
    }
    return r;
}

static ULONG STDMETHODCALLTYPE hostile_release(void *self) {
    HostileCallback *cb = (HostileCallback *)self;
    InterlockedIncrement(&cb->releases);
    return (ULONG)InterlockedDecrement(&cb->refs);
}

static HRESULT STDMETHODCALLTYPE hostile_invoke(void *self, void *pResult) {
    (void)self;
    (void)pResult;
    return HR_OK;
}

static const AsyncCallbackVtbl g_hostile_vtbl = {
    hostile_qi, hostile_addref, hostile_release, cap_params, hostile_invoke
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

static uint32_t rd_u32(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void init_cap(CaptureCallback *cb) {
    cb->lpVtbl = &g_cap_vtbl;
    cb->refs = 1;
    cb->event = CreateEventW(NULL, FALSE, FALSE, NULL);
    cb->result = NULL;
}

static void *wait_cap(CaptureCallback *cb) {
    if (WaitForSingleObject(cb->event, 5000u) != WAIT_OBJECT_0 || !cb->result) {
        puts("FAIL: missing byte-cache callback result");
        ExitProcess(1);
    }
    void *res = cb->result;
    cb->result = NULL;
    return res;
}

static HRESULT sync_open_file(ByteCacheFileObj *file, BlockMapObj *map, DWORD flags, CaptureCallback *cb) {
    HRESULT hr = file->lpVtbl->BeginOpen(file, map, flags, cb, NULL);
    if (hr < 0) return hr;
    void *res = wait_cap(cb);
    hr = file->lpVtbl->EndOpen(file, res);
    ((UnkObj *)res)->lpVtbl->Release(res);
    return hr;
}

static HRESULT sync_flush_file(ByteCacheFileObj *file, CaptureCallback *cb) {
    HRESULT hr = file->lpVtbl->BeginFlush(file, cb, NULL);
    if (hr < 0) return hr;
    void *res = wait_cap(cb);
    hr = file->lpVtbl->EndFlush(file, res);
    ((UnkObj *)res)->lpVtbl->Release(res);
    return hr;
}

static HRESULT sync_write_seg(
    ByteCacheSegmentObj *seg,
    const WriteBufferDesc *descs,
    DWORD count,
    CaptureCallback *cb
) {
    HRESULT hr = seg->lpVtbl->BeginWrite(seg, descs, count, cb, NULL);
    if (hr < 0) return hr;
    void *res = wait_cap(cb);
    hr = seg->lpVtbl->EndWrite(seg, res);
    ((UnkObj *)res)->lpVtbl->Release(res);
    return hr;
}

static int read_guest_file(const WCHAR *path, void *buf, DWORD cap, DWORD *out_len) {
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
    PFN_MFCreateFileBlockMap pMFCreateFileBlockMap =
        (PFN_MFCreateFileBlockMap)(void *)GetProcAddress(mf, "MFCreateFileBlockMap");
    PFN_MFCreateByteCacheFile pMFCreateByteCacheFile =
        (PFN_MFCreateByteCacheFile)(void *)GetProcAddress(mf, "MFCreateByteCacheFile");
    CHECK(pMFStartup != NULL && pMFShutdown != NULL);
    CHECK(pMFCreateFileBlockMap != NULL && pMFCreateByteCacheFile != NULL);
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
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    uint8_t *noaccess = pair + PAGE_STRIDE;
    uint8_t *straddle4 = pair + PAGE_STRIDE - 4u;
    void *wrap_ptr = (void *)(uintptr_t)0xFFFFFFFFFFFFFFFCULL;

    // Isolated per-run temporary directory.
    WCHAR temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96u);
    WCHAR work_dir[MAX_PATH];
    swprintf(
        work_dir, MAX_PATH, L"%lscache440_%lu_%lu",
        temp_root, (unsigned long)GetCurrentProcessId(), (unsigned long)GetTickCount());
    CHECK(CreateDirectoryW(work_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    WCHAR persist_path[MAX_PATH];
    WCHAR features_path[MAX_PATH];
    WCHAR transient_path[MAX_PATH];
    swprintf(persist_path, MAX_PATH, L"%ls\\persist.bin", work_dir);
    swprintf(features_path, MAX_PATH, L"%ls\\features.bin", work_dir);
    swprintf(transient_path, MAX_PATH, L"%ls\\transient.bin", work_dir);

    CaptureCallback cb;
    CaptureCallback cb2;
    init_cap(&cb);
    init_cap(&cb2);
    CHECK(cb.event && cb2.event);

    // 1. Factory guard-page, odd-alignment, QI, forged-header, and unopened checks.
    CHECK(pMFCreateByteCacheFile(NULL, NULL) == HR_POINTER);
    CHECK(pMFCreateByteCacheFile(NULL, (void **)noaccess) == HR_POINTER);
    CHECK(pMFCreateByteCacheFile(NULL, (void **)ro_page) == HR_POINTER);
    CHECK(pMFCreateByteCacheFile(NULL, (void **)straddle4) == HR_POINTER);
    CHECK(pMFCreateByteCacheFile(NULL, (void **)wrap_ptr) == HR_POINTER);

    uint8_t odd_file[10];
    memset(odd_file, 0xCC, sizeof(odd_file));
    CHECK(pMFCreateByteCacheFile(NULL, (void **)(odd_file + 1)) == HR_OK);
    CHECK(odd_file[0] == 0xCC && odd_file[9] == 0xCC);
    ByteCacheFileObj *file1 = (ByteCacheFileObj *)rd_ptr(odd_file + 1);
    CHECK(file1 != NULL);

    void *qi_out = NULL;
    CHECK(file1->lpVtbl->QueryInterface(file1, &kIidUnknown, &qi_out) == HR_OK);
    CHECK(qi_out == (void *)file1);
    ((UnkObj *)qi_out)->lpVtbl->Release(qi_out);
    CHECK(file1->lpVtbl->QueryInterface(file1, &kIidMfByteCacheFile, &qi_out) == HR_OK);
    CHECK(qi_out == (void *)file1);
    ((UnkObj *)qi_out)->lpVtbl->Release(qi_out);
    qi_out = (void *)(uintptr_t)0x5555u;
    CHECK(file1->lpVtbl->QueryInterface(file1, &kIidBogus, &qi_out) == HR_NOINTERFACE);
    CHECK(qi_out == NULL);

    {
        ForgedComObj forged;
        forged.lpVtbl = file1->lpVtbl;
        forged.refs = 1u;
        forged.bogus = (uintptr_t)0xDEADBEEFu;
        ByteCacheFileObj *ff = (ByteCacheFileObj *)&forged;
        void *fout = (void *)(uintptr_t)0x1234u;
        CHECK(ff->lpVtbl->QueryInterface(ff, &kIidMfByteCacheFile, &fout) == HR_INVALIDARG);
        CHECK(fout == NULL);
        CHECK(ff->lpVtbl->AddRef(ff) == 0u);
        CHECK(ff->lpVtbl->Release(ff) == 0u);
        CHECK(ff->lpVtbl->RemoveSegment(ff, &kSegIdPrimary) == HR_INVALIDARG);
        CHECK(ff->lpVtbl->Close(ff) == HR_INVALIDARG);
    }

    void *tmp_seg = (void *)(uintptr_t)0x7777u;
    CHECK(file1->lpVtbl->CreateSegment(
        file1, &kSegIdPrimary, SEG_ACCESS_READWRITE, 0u, &tmp_seg) == HR_MF_INVALIDREQUEST);
    CHECK(tmp_seg == NULL);
    CHECK(file1->lpVtbl->RemoveSegment(file1, &kSegIdPrimary) == HR_MF_INVALIDREQUEST);

    // 2. Persistent roundtrip over MFCreateFileBlockMap (4096-byte blocks).
    static uint8_t expected[10000];
    for (size_t i = 0; i < sizeof(expected); ++i) {
        expected[i] = (uint8_t)((i * 31u + 17u) & 0xFFu);
    }

    void *map1_raw = NULL;
    CHECK(pMFCreateFileBlockMap(
        4096u, persist_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &map1_raw) == HR_OK);
    BlockMapObj *map1 = (BlockMapObj *)map1_raw;

    CHECK(file1->lpVtbl->BeginOpen(file1, map1, CACHE_OPEN_PERSISTENT, &cb, NULL) == HR_OK);
    void *open_res = wait_cap(&cb);
    CHECK(file1->lpVtbl->EndOpen(file1, open_res) == HR_OK);
    CHECK(file1->lpVtbl->EndOpen(file1, open_res) == HR_INVALIDARG);
    ((UnkObj *)open_res)->lpVtbl->Release(open_res);

    // Odd-aligned GUID & output pointer for CreateSegment.
    uint8_t odd_guid[18];
    uint8_t odd_seg[10];
    memset(odd_guid, 0xAA, sizeof(odd_guid));
    memset(odd_seg, 0xBB, sizeof(odd_seg));
    memcpy(odd_guid + 1, &kSegIdPrimary, sizeof(GUID));
    CHECK(file1->lpVtbl->CreateSegment(
        file1, (const GUID *)(odd_guid + 1), SEG_ACCESS_READWRITE, 0u, (void **)(odd_seg + 1)) == HR_OK);
    CHECK(odd_seg[0] == 0xBB && odd_seg[9] == 0xBB);
    ByteCacheSegmentObj *seg1 = (ByteCacheSegmentObj *)rd_ptr(odd_seg + 1);
    CHECK(seg1 != NULL);

    CHECK(seg1->lpVtbl->QueryInterface(seg1, &kIidMfByteCacheSegment, &qi_out) == HR_OK);
    CHECK(qi_out == (void *)seg1);
    ((UnkObj *)qi_out)->lpVtbl->Release(qi_out);

    // Scatter-gather 16-byte WriteBufferDesc array at odd (+1) alignment.
    uint8_t odd_wdescs[sizeof(WriteBufferDesc) * 3u + 2u];
    memset(odd_wdescs, 0xEE, sizeof(odd_wdescs));
    WriteBufferDesc wdescs[3] = {
        { expected,        1500u, 0u },
        { expected + 1500, 5000u, 0u },
        { expected + 6500, 3500u, 0u },
    };
    memcpy(odd_wdescs + 1, wdescs, sizeof(wdescs));
    CHECK(sync_write_seg(seg1, (const WriteBufferDesc *)(odd_wdescs + 1), 3u, &cb) == HR_OK);

    uint64_t lim_start = 99u, lim_len = 99u, cur_pos = 0u, new_pos = 99u;
    BOOL is_end = 0;
    CHECK(seg1->lpVtbl->GetLimits(seg1, &lim_start, &lim_len) == HR_OK);
    CHECK(lim_start == 0u && lim_len == 10000u);
    CHECK(seg1->lpVtbl->GetCurrentPosition(seg1, &cur_pos) == HR_OK);
    CHECK(cur_pos == 10000u);
    CHECK(seg1->lpVtbl->IsEndOfSegment(seg1, &is_end) == HR_OK && is_end == 1);

    CHECK(seg1->lpVtbl->Seek(seg1, SEG_SEEK_CURRENT, -10000LL, &new_pos) == HR_OK);
    CHECK(new_pos == 0u);
    CHECK(seg1->lpVtbl->Seek(seg1, 99u, 0LL, NULL) == HR_INVALIDARG);

    // BeginRead + EndRead (32-byte ReadBufferDesc) + IMFMediaBuffer survival past Result Release.
    CHECK(seg1->lpVtbl->BeginRead(seg1, 10000u, &cb, NULL) == HR_OK);
    void *read_res = wait_cap(&cb);
    ReadBufferDesc *rbufs = NULL;
    DWORD rcnt = 0u;
    CHECK(seg1->lpVtbl->EndRead(seg1, read_res, &rbufs, &rcnt) == HR_OK);
    CHECK(rbufs != NULL && rcnt >= 2u);

    static uint8_t read_back[10000];
    size_t got_total = 0u;
    for (DWORD i = 0; i < rcnt; ++i) {
        CHECK(rbufs[i].cbOffset == 0u);
        CHECK(rbufs[i].pMediaBuffer != NULL);
        CHECK(got_total + rbufs[i].cbData <= sizeof(read_back));
        memcpy(read_back + got_total, rbufs[i].pbData, rbufs[i].cbData);
        got_total += rbufs[i].cbData;
    }
    CHECK(got_total == sizeof(expected));
    CHECK(memcmp(read_back, expected, sizeof(expected)) == 0);

    MediaBufferObj *mb0 = (MediaBufferObj *)rbufs[0].pMediaBuffer;
    DWORD mb0_len = rbufs[0].cbData;
    mb0->lpVtbl->AddRef(mb0);
    ((UnkObj *)read_res)->lpVtbl->Release(read_res);

    CHECK(mb0->lpVtbl->QueryInterface(mb0, &kIidMfMediaBuffer, &qi_out) == HR_OK);
    CHECK(qi_out == (void *)mb0);
    ((UnkObj *)qi_out)->lpVtbl->Release(qi_out);

    BYTE *locked = NULL;
    DWORD max_l = 0u, cur_l = 0u;
    CHECK(mb0->lpVtbl->Lock(mb0, &locked, &max_l, &cur_l) == HR_OK);
    CHECK(locked != NULL && max_l == mb0_len && cur_l == mb0_len);
    CHECK(memcmp(locked, expected, cur_l) == 0);
    CHECK(mb0->lpVtbl->Unlock(mb0) == HR_OK);
    CHECK(mb0->lpVtbl->SetCurrentLength(mb0, mb0_len) == HR_OK);
    CHECK(mb0->lpVtbl->SetCurrentLength(mb0, mb0_len - 1u) == HR_INVALIDARG);
    mb0->lpVtbl->Release(mb0);

    // Guard-page, overlapping-output, and hostile callback tests.
    CHECK(seg1->lpVtbl->BeginWrite(seg1, (const WriteBufferDesc *)noaccess, 1u, &cb, NULL) == HR_POINTER);
    {
        WriteBufferDesc bad_w = { (const BYTE *)noaccess, 16u, 0u };
        CHECK(seg1->lpVtbl->BeginWrite(seg1, &bad_w, 1u, &cb, NULL) == HR_POINTER);
        uint64_t overlap = 0u;
        CHECK(seg1->lpVtbl->EndRead(seg1, NULL, (ReadBufferDesc **)&overlap, (DWORD *)&overlap) == HR_INVALIDARG);
        CHECK(seg1->lpVtbl->EndRead(seg1, NULL, (ReadBufferDesc **)ro_page, &rcnt) == HR_POINTER);
        CHECK(seg1->lpVtbl->Clone(seg1, SEG_ACCESS_READ, (void **)ro_page) == HR_POINTER);
        HostileCallback hcb;
        memset(&hcb, 0, sizeof(hcb));
        hcb.lpVtbl = &g_hostile_vtbl;
        hcb.refs = 1;
        hcb.corrupt_vtbl = noaccess;
        CHECK(seg1->lpVtbl->BeginRead(seg1, 16u, &hcb, NULL) == HR_POINTER);
        CHECK(hcb.releases == 0);
    }

    CHECK(seg1->lpVtbl->Close(seg1) == HR_OK);
    seg1->lpVtbl->Release(seg1);
    CHECK(sync_flush_file(file1, &cb) == HR_OK);
    CHECK(file1->lpVtbl->Close(file1) == HR_OK);
    file1->lpVtbl->Release(file1);
    map1->lpVtbl->Release(map1);

    // 3. Verify backing file on guest disk has retail Block 0 magic and clean flags (0).
    {
        uint8_t disk_hdr[64];
        DWORD disk_got = 0u;
        CHECK(read_guest_file(persist_path, disk_hdr, (DWORD)sizeof(disk_hdr), &disk_got));
        CHECK(disk_got == sizeof(disk_hdr));
        CHECK(memcmp(disk_hdr, kRetailBlock0Magic, 16u) == 0);
        CHECK(rd_u32(disk_hdr + 16) == 0u);
    }

    // 4. Reopen persisted cache file and verify data, open modes, EOF S_FALSE, and RemoveSegment.
    {
        void *map2_raw = NULL;
        CHECK(pMFCreateFileBlockMap(
            4096u, persist_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, &map2_raw) == HR_OK);
        BlockMapObj *map2 = (BlockMapObj *)map2_raw;

        void *file2_raw = NULL;
        CHECK(pMFCreateByteCacheFile(NULL, &file2_raw) == HR_OK);
        ByteCacheFileObj *file2 = (ByteCacheFileObj *)file2_raw;
        CHECK(sync_open_file(file2, map2, CACHE_OPEN_PERSISTENT, &cb) == HR_OK);

        void *fail_seg = NULL;
        CHECK(file2->lpVtbl->CreateSegment(
            file2, &kSegIdPrimary, SEG_ACCESS_READ, SEG_OPEN_FAIL_IF_EXIST, &fail_seg) == HR_ALREADY_EXISTS);
        CHECK(file2->lpVtbl->CreateSegment(
            file2, &kSegIdSecond, SEG_ACCESS_READ, SEG_OPEN_FAIL_IF_MISSING, &fail_seg) == HR_FILE_NOT_FOUND);

        void *seg2_raw = NULL;
        CHECK(file2->lpVtbl->CreateSegment(
            file2, &kSegIdPrimary, SEG_ACCESS_READ, SEG_OPEN_FAIL_IF_MISSING, &seg2_raw) == HR_OK);
        ByteCacheSegmentObj *seg2 = (ByteCacheSegmentObj *)seg2_raw;

        CHECK(seg2->lpVtbl->BeginRead(seg2, 20000u, &cb, NULL) == HR_OK);
        void *rr = wait_cap(&cb);
        ReadBufferDesc *rb2 = NULL;
        DWORD rc2 = 0u;
        CHECK(seg2->lpVtbl->EndRead(seg2, rr, &rb2, &rc2) == HR_OK);
        got_total = 0u;
        for (DWORD i = 0; i < rc2; ++i) {
            CHECK(got_total + rb2[i].cbData <= sizeof(read_back));
            memcpy(read_back + got_total, rb2[i].pbData, rb2[i].cbData);
            got_total += rb2[i].cbData;
        }
        ((UnkObj *)rr)->lpVtbl->Release(rr);
        CHECK(got_total == sizeof(expected));
        CHECK(memcmp(read_back, expected, sizeof(expected)) == 0);

        // EOF read returns S_FALSE with NULL/0.
        CHECK(seg2->lpVtbl->BeginRead(seg2, 64u, &cb, NULL) == HR_OK);
        rr = wait_cap(&cb);
        rb2 = (ReadBufferDesc *)(uintptr_t)0x1234u;
        rc2 = 99u;
        CHECK(seg2->lpVtbl->EndRead(seg2, rr, &rb2, &rc2) == HR_FALSE);
        CHECK(rb2 == NULL && rc2 == 0u);
        ((UnkObj *)rr)->lpVtbl->Release(rr);

        // Read-only segment rejects BeginWrite with E_ACCESSDENIED.
        CHECK(sync_write_seg(seg2, wdescs, 1u, &cb) == HR_ACCESS_DENIED);

        CHECK(seg2->lpVtbl->Close(seg2) == HR_OK);
        seg2->lpVtbl->Release(seg2);
        CHECK(file2->lpVtbl->RemoveSegment(file2, &kSegIdPrimary) == HR_OK);
        CHECK(file2->lpVtbl->RemoveSegment(file2, &kSegIdPrimary) == HR_FALSE);
        CHECK(file2->lpVtbl->Close(file2) == HR_OK);
        file2->lpVtbl->Release(file2);
        map2->lpVtbl->Release(map2);
    }

    // 5. Clone, pending reader wakeup (write + writer close), BeginTrim/EndTrim, unclean reopen.
    {
        void *map3_raw = NULL;
        CHECK(pMFCreateFileBlockMap(
            4096u, features_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &map3_raw) == HR_OK);
        BlockMapObj *map3 = (BlockMapObj *)map3_raw;

        void *file3_raw = NULL;
        CHECK(pMFCreateByteCacheFile(NULL, &file3_raw) == HR_OK);
        ByteCacheFileObj *file3 = (ByteCacheFileObj *)file3_raw;
        CHECK(sync_open_file(file3, map3, CACHE_OPEN_PERSISTENT, &cb) == HR_OK);

        void *w_raw = NULL;
        CHECK(file3->lpVtbl->CreateSegment(
            file3, &kSegIdSecond, SEG_ACCESS_READWRITE, 0u, &w_raw) == HR_OK);
        ByteCacheSegmentObj *writer = (ByteCacheSegmentObj *)w_raw;

        void *r_raw = NULL;
        CHECK(writer->lpVtbl->Clone(writer, SEG_ACCESS_READ, &r_raw) == HR_OK);
        ByteCacheSegmentObj *reader = (ByteCacheSegmentObj *)r_raw;

        // Pending read blocks until writer supplies bytes.
        CHECK(reader->lpVtbl->BeginRead(reader, 5000u, &cb2, NULL) == HR_OK);
        CHECK(WaitForSingleObject(cb2.event, 40u) == WAIT_TIMEOUT);

        static uint8_t fill_buf[6000];
        memset(fill_buf, 0x5A, sizeof(fill_buf));
        WriteBufferDesc wd = { fill_buf, (DWORD)sizeof(fill_buf), 0u };
        CHECK(sync_write_seg(writer, &wd, 1u, &cb) == HR_OK);

        void *pr = wait_cap(&cb2);
        ReadBufferDesc *prb = NULL;
        DWORD prc = 0u;
        CHECK(reader->lpVtbl->EndRead(reader, pr, &prb, &prc) == HR_OK);
        size_t total_got = 0u;
        for (DWORD i = 0; i < prc; ++i) {
            for (DWORD j = 0; j < prb[i].cbData; ++j) {
                CHECK(prb[i].pbData[j] == 0x5Au);
            }
            total_got += prb[i].cbData;
        }
        ((UnkObj *)pr)->lpVtbl->Release(pr);
        CHECK(total_got == 5000u);

        // Trim [0..4500) and [5500..6000) -> [4500..5500), length 1000.
        CHECK(writer->lpVtbl->BeginTrim(writer, 4500u, SEG_TRIM_BEGIN, &cb, NULL) == HR_OK);
        void *tr1 = wait_cap(&cb);
        CHECK(writer->lpVtbl->EndTrim(writer, tr1) == HR_OK);
        ((UnkObj *)tr1)->lpVtbl->Release(tr1);

        CHECK(writer->lpVtbl->BeginTrim(writer, 500u, SEG_TRIM_END, &cb, NULL) == HR_OK);
        void *tr2 = wait_cap(&cb);
        CHECK(writer->lpVtbl->EndTrim(writer, tr2) == HR_OK);
        ((UnkObj *)tr2)->lpVtbl->Release(tr2);

        CHECK(writer->lpVtbl->GetLimits(writer, &lim_start, &lim_len) == HR_OK);
        CHECK(lim_start == 4500u && lim_len == 1000u);

        // Closing writer wakes pending reader clamped to 5500 (500 bytes from 5000).
        CHECK(reader->lpVtbl->Seek(reader, SEG_SEEK_BEGIN, 5000LL, NULL) == HR_OK);
        CHECK(reader->lpVtbl->BeginRead(reader, 2000u, &cb2, NULL) == HR_OK);
        CHECK(writer->lpVtbl->Close(writer) == HR_OK);
        void *pr2 = wait_cap(&cb2);
        CHECK(reader->lpVtbl->EndRead(reader, pr2, &prb, &prc) == HR_OK);
        CHECK(prc == 1u && prb[0].cbData == 500u);
        ((UnkObj *)pr2)->lpVtbl->Release(pr2);

        writer->lpVtbl->Release(writer);
        CHECK(reader->lpVtbl->Close(reader) == HR_OK);
        reader->lpVtbl->Release(reader);

        // Flush block map directly WITHOUT calling file3->BeginFlush -> dirty bit remains set.
        CHECK(map3->lpVtbl->BeginFlush(map3, &cb, NULL) == HR_OK);
        void *mf_res = wait_cap(&cb);
        CHECK(map3->lpVtbl->EndFlush(map3, mf_res) == HR_OK);
        ((UnkObj *)mf_res)->lpVtbl->Release(mf_res);
        CHECK(file3->lpVtbl->Close(file3) == HR_OK);
        file3->lpVtbl->Release(file3);
        map3->lpVtbl->Release(map3);
    }

    // Reopening unclean persistent file must return MF_E_INVALID_FILE_FORMAT.
    {
        void *map4_raw = NULL;
        CHECK(pMFCreateFileBlockMap(
            4096u, features_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, &map4_raw) == HR_OK);
        BlockMapObj *map4 = (BlockMapObj *)map4_raw;
        void *file4_raw = NULL;
        CHECK(pMFCreateByteCacheFile(NULL, &file4_raw) == HR_OK);
        ByteCacheFileObj *file4 = (ByteCacheFileObj *)file4_raw;
        CHECK(sync_open_file(file4, map4, CACHE_OPEN_PERSISTENT, &cb) == HR_MF_INVALID_FILE_FMT);
        CHECK(file4->lpVtbl->Close(file4) == HR_OK);
        file4->lpVtbl->Release(file4);
        map4->lpVtbl->Release(map4);
    }

    // 6. Transient mode (dwFlags == 0): backed in IMFBlockMap starting at block 0.
    {
        void *map5_raw = NULL;
        CHECK(pMFCreateFileBlockMap(
            4096u, transient_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, &map5_raw) == HR_OK);
        BlockMapObj *map5 = (BlockMapObj *)map5_raw;
        void *file5_raw = NULL;
        CHECK(pMFCreateByteCacheFile(NULL, &file5_raw) == HR_OK);
        ByteCacheFileObj *file5 = (ByteCacheFileObj *)file5_raw;
        CHECK(sync_open_file(file5, map5, 0u, &cb) == HR_OK);

        void *seg5_raw = NULL;
        CHECK(file5->lpVtbl->CreateSegment(
            file5, &kSegIdPrimary, SEG_ACCESS_READWRITE, 0u, &seg5_raw) == HR_OK);
        ByteCacheSegmentObj *seg5 = (ByteCacheSegmentObj *)seg5_raw;

        const char kMsg[] = "transient-guest-block-map-440!";
        WriteBufferDesc wd = { (const BYTE *)kMsg, (DWORD)(sizeof(kMsg) - 1u), 0u };
        CHECK(sync_write_seg(seg5, &wd, 1u, &cb) == HR_OK);
        CHECK(seg5->lpVtbl->Seek(seg5, SEG_SEEK_BEGIN, 0LL, NULL) == HR_OK);
        CHECK(seg5->lpVtbl->BeginRead(seg5, (DWORD)(sizeof(kMsg) - 1u), &cb, NULL) == HR_OK);
        void *tr = wait_cap(&cb);
        ReadBufferDesc *trb = NULL;
        DWORD trc = 0u;
        CHECK(seg5->lpVtbl->EndRead(seg5, tr, &trb, &trc) == HR_OK);
        CHECK(trc == 1u && trb[0].cbData == (DWORD)(sizeof(kMsg) - 1u));
        CHECK(memcmp(trb[0].pbData, kMsg, sizeof(kMsg) - 1u) == 0);
        ((UnkObj *)tr)->lpVtbl->Release(tr);

        // After an end trim, extending into a different page must expose
        // zeros in the hole, not the discarded suffix of the old block.
        CHECK(seg5->lpVtbl->BeginTrim(seg5, sizeof(kMsg) - 5u, SEG_TRIM_END, &cb, NULL) == HR_OK);
        tr = wait_cap(&cb);
        CHECK(seg5->lpVtbl->EndTrim(seg5, tr) == HR_OK);
        ((UnkObj *)tr)->lpVtbl->Release(tr);
        CHECK(seg5->lpVtbl->Seek(seg5, SEG_SEEK_BEGIN, 8192LL, NULL) == HR_OK);
        CHECK(sync_write_seg(seg5, &wd, 1u, &cb) == HR_OK);
        CHECK(seg5->lpVtbl->Seek(seg5, SEG_SEEK_BEGIN, 0LL, NULL) == HR_OK);
        CHECK(seg5->lpVtbl->BeginRead(seg5, 4096, &cb, NULL) == HR_OK);
        tr = wait_cap(&cb);
        CHECK(seg5->lpVtbl->EndRead(seg5, tr, &trb, &trc) == HR_OK);
        CHECK(trc == 1 && trb[0].cbData == 4096);
        CHECK(memcmp(trb[0].pbData, kMsg, 4) == 0);
        for (DWORD i = 4; i < 4096; ++i) CHECK(trb[0].pbData[i] == 0);
        ((UnkObj *)tr)->lpVtbl->Release(tr);

        CHECK(seg5->lpVtbl->Close(seg5) == HR_OK);
        seg5->lpVtbl->Release(seg5);
        CHECK(file5->lpVtbl->Close(file5) == HR_OK);
        file5->lpVtbl->Release(file5);
        map5->lpVtbl->Release(map5);
    }

    CloseHandle(cb.event);
    CloseHandle(cb2.event);
    DeleteFileW(persist_path);
    DeleteFileW(features_path);
    DeleteFileW(transient_path);
    RemoveDirectoryW(work_dir);
    VirtualFree(pair, 0u, MEM_RELEASE);
    VirtualFree(ro_page, 0u, MEM_RELEASE);
    CHECK(pMFShutdown() == HR_OK);
    puts("PASS zero_cache440");
    return 0;
}
