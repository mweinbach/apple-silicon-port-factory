// Dynamic Win64 guest test for SHCore ordinal-only stream and managed file
// helpers: #1, #100, #101, #105, #111, #115, #116, #270.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define HR_OK              ((HRESULT)0x00000000L)
#define HR_FALSE           ((HRESULT)0x00000001L)
#define HR_RO_CLOSED       ((HRESULT)0x80000013L)
#define HR_NOINTERFACE     ((HRESULT)0x80004002L)
#define HR_POINTER         ((HRESULT)0x80004003L)
#define HR_OUTOFMEMORY     ((HRESULT)0x8007000EL)
#define HR_INVALIDARG      ((HRESULT)0x80070057L)
#define HR_INSUFF_BUF      ((HRESULT)0x8007007AL)
#define HR_STG_ACCESS      ((HRESULT)0x80030005L)
#define HR_STG_MEDIUMFULL  ((HRESULT)0x80030070L)

#define LOCAL_STGM_READ            0x00000000u
#define LOCAL_STGM_READWRITE       0x00000002u
#define LOCAL_STGM_SHARE_EXCLUSIVE 0x00000010u
#define LOCAL_STGM_SHARE_DENY_NONE 0x00000040u
#define LOCAL_STGM_CREATE          0x00001000u

typedef struct {
    LPWSTR pwcsName;
    DWORD type;
    DWORD _pad0;
    uint64_t cbSize;
    FILETIME mtime;
    FILETIME ctime;
    FILETIME atime;
    DWORD grfMode;
    DWORD grfLocksSupported;
    GUID clsid;
    DWORD grfStateBits;
    DWORD reserved;
} LOCAL_STATSTG;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *Read)(void *self, void *pv, ULONG cb, ULONG *pcbRead);
    HRESULT (WINAPI *Write)(void *self, const void *pv, ULONG cb, ULONG *pcbWritten);
    HRESULT (WINAPI *Seek)(void *self, int64_t move, DWORD origin, uint64_t *newPos);
    HRESULT (WINAPI *SetSize)(void *self, uint64_t newSize);
    HRESULT (WINAPI *CopyTo)(void *self, void *pstm, uint64_t cb, uint64_t *pcbRead, uint64_t *pcbWritten);
    HRESULT (WINAPI *Commit)(void *self, DWORD flags);
    HRESULT (WINAPI *Revert)(void *self);
    HRESULT (WINAPI *LockRegion)(void *self, uint64_t off, uint64_t cb, DWORD kind);
    HRESULT (WINAPI *UnlockRegion)(void *self, uint64_t off, uint64_t cb, DWORD kind);
    HRESULT (WINAPI *Stat)(void *self, LOCAL_STATSTG *st, DWORD flags);
    HRESULT (WINAPI *Clone)(void *self, void **ppstm);
} LOCAL_ISTREAM_VTBL;

typedef struct {
    const LOCAL_ISTREAM_VTBL *vtbl;
} LOCAL_ISTREAM;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *Lock)(void *self, HANDLE *phFile);
    HRESULT (WINAPI *Unlock)(void *self);
    HRESULT (WINAPI *Duplicate)(void *self, void **ppDup);
} LOCAL_IFILEHANDLE_VTBL;

typedef struct {
    const LOCAL_IFILEHANDLE_VTBL *vtbl;
} LOCAL_IFILEHANDLE;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetIids)(void *self, ULONG *count, GUID **iids);
    HRESULT (WINAPI *GetRuntimeClassName)(void *self, void **name);
    HRESULT (WINAPI *GetTrustLevel)(void *self, int32_t *level);
    HRESULT (WINAPI *Close)(void *self);
} LOCAL_ICLOSABLE_VTBL;

typedef struct {
    const LOCAL_ICLOSABLE_VTBL *vtbl;
} LOCAL_ICLOSABLE;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetIids)(void *self, ULONG *count, GUID **iids);
    HRESULT (WINAPI *GetRuntimeClassName)(void *self, void **name);
    HRESULT (WINAPI *GetTrustLevel)(void *self, int32_t *level);
    HRESULT (WINAPI *put_Progress)(void *self, void *handler);
    HRESULT (WINAPI *get_Progress)(void *self, void **handler);
    HRESULT (WINAPI *put_Completed)(void *self, void *handler);
    HRESULT (WINAPI *get_Completed)(void *self, void **handler);
    HRESULT (WINAPI *GetResults)(void *self, uint64_t *result);
} LOCAL_ASYNC_U64_VTBL;

typedef struct {
    const LOCAL_ASYNC_U64_VTBL *vtbl;
} LOCAL_ASYNC_U64;

typedef struct {
    DWORD accessMode;
    DWORD openOptions;
    DWORD openFlags;
    DWORD reserved0;
    LPCWSTR contentType;
    DWORD shareMode;
    DWORD reserved1;
    HANDLE userToken;
} LOCAL_CREATE_RAS_OPTIONS;

// Guest-side IBufferByteAccess implementation for #270 callback verification.
typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *Buffer)(void *self, BYTE **value);
} LOCAL_BBA_VTBL;

typedef struct {
    const LOCAL_BBA_VTBL *vtbl;
    LONG refs;
    BYTE *data;
    LONG buffer_calls;
} GUEST_SHARED_BUFFER;

static const GUID LOCAL_IID_IUnknown = {
    0x00000000, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID LOCAL_IID_IStream = {
    0x0000000C, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID LOCAL_IID_IBufferByteAccess = {
    0x905A0FEF, 0xBC53, 0x11DF, {0x8C, 0x49, 0x00, 0x1E, 0x4F, 0xC6, 0x86, 0xDA}
};
static const GUID LOCAL_IID_IRandomAccessStream = {
    0x905A0FE1, 0xBC53, 0x11DF, {0x8C, 0x49, 0x00, 0x1E, 0x4F, 0xC6, 0x86, 0xDA}
};
static const GUID LOCAL_IID_IClosable = {
    0x30D5A829, 0x7FA4, 0x4026, {0x83, 0xBB, 0xD7, 0x5B, 0xAE, 0x4E, 0xA9, 0x9E}
};
static const GUID LOCAL_IID_IAsyncOpProgU64 = {
    0x8F1DB6E3, 0x6556, 0x5516, {0x82, 0x5C, 0x10, 0x21, 0xEE, 0x27, 0xCD, 0x0C}
};

static HRESULT WINAPI guest_bba_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (!memcmp(riid, &LOCAL_IID_IUnknown, sizeof(GUID)) ||
        !memcmp(riid, &LOCAL_IID_IBufferByteAccess, sizeof(GUID))) {
        GUEST_SHARED_BUFFER *b = (GUEST_SHARED_BUFFER *)self;
        InterlockedIncrement(&b->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI guest_bba_addref(void *self) {
    GUEST_SHARED_BUFFER *b = (GUEST_SHARED_BUFFER *)self;
    return (ULONG)InterlockedIncrement(&b->refs);
}

static ULONG WINAPI guest_bba_release(void *self) {
    GUEST_SHARED_BUFFER *b = (GUEST_SHARED_BUFFER *)self;
    return (ULONG)InterlockedDecrement(&b->refs);
}

static HRESULT WINAPI guest_bba_buffer(void *self, BYTE **value) {
    if (!value) return HR_POINTER;
    GUEST_SHARED_BUFFER *b = (GUEST_SHARED_BUFFER *)self;
    InterlockedIncrement(&b->buffer_calls);
    *value = b->data;
    return HR_OK;
}

static const LOCAL_BBA_VTBL g_guest_bba_vtbl = {
    guest_bba_qi,
    guest_bba_addref,
    guest_bba_release,
    guest_bba_buffer,
};

typedef LOCAL_ISTREAM *(WINAPI *fn_SHCreateMemStream)(const BYTE *init, UINT cb);
typedef HRESULT (WINAPI *fn_SHCreateReadOnlySharedMemoryStream)(
    void *source, DWORD cbSize, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *fn_SHManagedCreateStreamOnFile)(
    LPCWSTR path, DWORD grfMode, DWORD dwAttrs, BOOL fCreate,
    void *pstmTemplate, DWORD dwManagedFlags, void **ppstm);
typedef HRESULT (WINAPI *fn_SHManagedCreateFile)(
    LPCWSTR path, DWORD access, DWORD share, DWORD disp,
    DWORD attrs, DWORD managedFlags, void **ppFileHandle);
typedef HRESULT (WINAPI *fn_CreateTempStreamName)(
    LPCWSTR src, BOOL appendTildeTmp, LPWSTR dst, DWORD cchDst);
typedef HRESULT (WINAPI *fn_CreateWritableSharedMemoryStream)(
    DWORD cbSize, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *fn_CreateRandomAccessStreamOnFileWithOptions)(
    LPCWSTR path, const LOCAL_CREATE_RAS_OPTIONS *opts, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *fn_RandomAccessStreamCopyAsync)(
    void *source, void *dest, uint64_t bytesToCopy, DWORD flags, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *fn_SHCreateMemoryStreamOnSharedBuffer)(
    void *buffer, UINT cbSize, void **ppstm);

int main(void) {
    CHECK(sizeof(LOCAL_STATSTG) == 80);
    CHECK(sizeof(LOCAL_CREATE_RAS_OPTIONS) == 40);

    HMODULE shcore = LoadLibraryA("shcore.dll");
    CHECK(shcore != NULL && is_port_builtin(shcore));

    fn_SHCreateMemStream pSHCreateMemStream =
        (fn_SHCreateMemStream)(void *)GetProcAddress(shcore, "SHCreateMemStream");
    fn_SHCreateReadOnlySharedMemoryStream pOrd1 =
        (fn_SHCreateReadOnlySharedMemoryStream)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(1));
    fn_SHManagedCreateStreamOnFile pOrd100 =
        (fn_SHManagedCreateStreamOnFile)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(100));
    fn_SHManagedCreateFile pOrd101 =
        (fn_SHManagedCreateFile)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(101));
    fn_CreateTempStreamName pOrd105 =
        (fn_CreateTempStreamName)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(105));
    fn_CreateWritableSharedMemoryStream pOrd111 =
        (fn_CreateWritableSharedMemoryStream)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(111));
    fn_CreateRandomAccessStreamOnFileWithOptions pOrd115 =
        (fn_CreateRandomAccessStreamOnFileWithOptions)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(115));
    fn_RandomAccessStreamCopyAsync pOrd116 =
        (fn_RandomAccessStreamCopyAsync)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(116));
    fn_SHCreateMemoryStreamOnSharedBuffer pOrd270 =
        (fn_SHCreateMemoryStreamOnSharedBuffer)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(270));

    CHECK(pSHCreateMemStream != NULL);
    CHECK(pOrd1 != NULL && !GetProcAddress(shcore, "SHCreateReadOnlySharedMemoryStream"));
    CHECK(pOrd100 != NULL && !GetProcAddress(shcore, "SHManagedCreateStreamOnFile"));
    CHECK(pOrd101 != NULL && !GetProcAddress(shcore, "SHManagedCreateFile"));
    CHECK(pOrd105 != NULL && !GetProcAddress(shcore, "CreateTempStreamName"));
    CHECK(pOrd111 != NULL && !GetProcAddress(shcore, "CreateWritableSharedMemoryStream"));
    CHECK(pOrd115 != NULL && !GetProcAddress(shcore, "CreateRandomAccessStreamOnFileWithOptions"));
    CHECK(pOrd116 != NULL && !GetProcAddress(shcore, "RandomAccessStreamCopyAsync"));
    CHECK(pOrd270 != NULL && !GetProcAddress(shcore, "SHCreateMemoryStreamOnSharedBuffer"));

    // 1. #1 SHCreateReadOnlySharedMemoryStream
    {
        const char payload[] = "readonly-shared-54";
        const DWORD len = (DWORD)(sizeof(payload) - 1);
        LOCAL_ISTREAM *src = pSHCreateMemStream((const BYTE *)payload, len);
        CHECK(src != NULL);

        void *ro_raw = NULL;
        CHECK(pOrd1(src, 0, &LOCAL_IID_IStream, &ro_raw) == HR_OUTOFMEMORY);
        CHECK(pOrd1(NULL, 4, &LOCAL_IID_IStream, &ro_raw) == HR_POINTER);
        CHECK(pOrd1(src, len, &LOCAL_IID_IStream, &ro_raw) == HR_OK && ro_raw != NULL);
        LOCAL_ISTREAM *ro = (LOCAL_ISTREAM *)ro_raw;

        BYTE unaligned_buf[32];
        memset(unaligned_buf, 0xA5, sizeof(unaligned_buf));
        ULONG got = 0;
        CHECK(ro->vtbl->Read(ro, unaligned_buf + 1, len, &got) == HR_OK);
        CHECK(got == len && memcmp(unaligned_buf + 1, payload, len) == 0);
        CHECK(unaligned_buf[0] == 0xA5 && unaligned_buf[1 + len] == 0xA5);

        ULONG wrote = 77;
        CHECK(ro->vtbl->Write(ro, "x", 1, &wrote) == HR_STG_ACCESS && wrote == 0);
        CHECK(ro->vtbl->SetSize(ro, 4) == HR_STG_ACCESS);

        LOCAL_STATSTG st;
        memset(&st, 0xCC, sizeof(st));
        CHECK(ro->vtbl->Stat(ro, &st, 1) == HR_OK);
        CHECK(st.type == 2 && st.cbSize == len && st.grfMode == LOCAL_STGM_READ);

        void *clone_raw = NULL;
        CHECK(ro->vtbl->Clone(ro, &clone_raw) == HR_OK && clone_raw != NULL);
        LOCAL_ISTREAM *clone = (LOCAL_ISTREAM *)clone_raw;
        uint64_t new_pos = 99;
        CHECK(clone->vtbl->Seek(clone, 9, 0, &new_pos) == HR_OK && new_pos == 9);
        char tail[10] = {0};
        CHECK(clone->vtbl->Read(clone, tail, 9, &got) == HR_OK && got == 9);
        CHECK(memcmp(tail, "shared-54", 9) == 0);

        CHECK(clone->vtbl->Release(clone) == 0);
        CHECK(ro->vtbl->Release(ro) == 0);
        CHECK(src->vtbl->Release(src) == 0);
    }

    // 2. #111 CreateWritableSharedMemoryStream
    {
        void *wr_raw = NULL;
        CHECK(pOrd111(0, &LOCAL_IID_IStream, &wr_raw) == HR_INVALIDARG);
        CHECK(pOrd111(16, &LOCAL_IID_IStream, &wr_raw) == HR_OK && wr_raw != NULL);
        LOCAL_ISTREAM *wr = (LOCAL_ISTREAM *)wr_raw;

        LOCAL_STATSTG st;
        CHECK(wr->vtbl->Stat(wr, &st, 1) == HR_OK);
        CHECK(st.cbSize == 0 && st.grfMode == LOCAL_STGM_READWRITE);

        ULONG wrote = 0;
        CHECK(wr->vtbl->Write(wr, "writable-54", 11, &wrote) == HR_OK && wrote == 11);
        CHECK(wr->vtbl->Write(wr, "123456", 6, &wrote) == HR_STG_MEDIUMFULL && wrote == 0);
        CHECK(wr->vtbl->SetSize(wr, 17) == HR_STG_MEDIUMFULL);
        CHECK(wr->vtbl->SetSize(wr, 14) == HR_OK);

        void *clone_raw = NULL;
        CHECK(wr->vtbl->Clone(wr, &clone_raw) == HR_OK && clone_raw != NULL);
        LOCAL_ISTREAM *clone = (LOCAL_ISTREAM *)clone_raw;
        CHECK(clone->vtbl->Seek(clone, 0, 0, NULL) == HR_OK);
        BYTE back[14];
        ULONG got = 0;
        CHECK(clone->vtbl->Read(clone, back, 14, &got) == HR_OK && got == 14);
        CHECK(memcmp(back, "writable-54\0\0\0", 14) == 0);

        CHECK(clone->vtbl->Release(clone) == 0);
        CHECK(wr->vtbl->Release(wr) == 0);
    }

    // 3. #270 SHCreateMemoryStreamOnSharedBuffer with guest COM callback object
    {
        BYTE raw_data[32];
        memset(raw_data, 0x5A, sizeof(raw_data));
        memcpy(raw_data + 1, "guest-shared-buf", 16);
        GUEST_SHARED_BUFFER gbuf = { &g_guest_bba_vtbl, 1, raw_data + 1, 0 };

        void *sbs_raw = NULL;
        CHECK(pOrd270(NULL, 4, &sbs_raw) == HR_POINTER);
        CHECK(pOrd270(&gbuf, 16, &sbs_raw) == HR_OK && sbs_raw != NULL);
        CHECK(gbuf.buffer_calls == 1 && gbuf.refs == 2);
        LOCAL_ISTREAM *sbs = (LOCAL_ISTREAM *)sbs_raw;

        BYTE dst_bytes[24];
        memset(dst_bytes, 0xEE, sizeof(dst_bytes));
        ULONG got = 0;
        CHECK(sbs->vtbl->Read(sbs, dst_bytes + 1, 16, &got) == HR_OK && got == 16);
        CHECK(memcmp(dst_bytes + 1, "guest-shared-buf", 16) == 0);
        CHECK(dst_bytes[0] == 0xEE && dst_bytes[17] == 0xEE);

        ULONG wrote = 12;
        CHECK(sbs->vtbl->Write(sbs, "x", 1, &wrote) == HR_STG_ACCESS && wrote == 0);
        CHECK(sbs->vtbl->SetSize(sbs, 4) == HR_STG_ACCESS);

        LOCAL_STATSTG st;
        CHECK(sbs->vtbl->Stat(sbs, &st, 1) == HR_OK);
        CHECK(st.type == 2 && st.cbSize == 16 && st.grfMode == LOCAL_STGM_READ);

        void *clone_raw = NULL;
        CHECK(sbs->vtbl->Clone(sbs, &clone_raw) == HR_OK && clone_raw != NULL);
        CHECK(gbuf.refs == 3);
        LOCAL_ISTREAM *clone = (LOCAL_ISTREAM *)clone_raw;
        CHECK(clone->vtbl->Release(clone) == 0);
        CHECK(gbuf.refs == 2);
        CHECK(sbs->vtbl->Release(sbs) == 0);
        CHECK(gbuf.refs == 1);
    }

    // 4. #105 CreateTempStreamName
    {
        WCHAR dst[320];
        CHECK(pOrd105(L"C:\\dir\\report.docx", TRUE, dst, 0) == HR_INVALIDARG);
        CHECK(pOrd105(L"C:\\dir\\report.docx", TRUE, dst, 8) == HR_INSUFF_BUF);
        CHECK(pOrd105(L"C:\\dir\\report.docx", TRUE, dst, 64) == HR_OK);
        CHECK(wcscmp(dst, L"C:\\dir\\report.docx.~tmp") == 0);

        CHECK(pOrd105(L"C:\\dir\\report.docx", FALSE, dst, 64) == HR_OK);
        CHECK(wcscmp(dst, L"C:\\dir\\~eport.tmp") == 0);

        CHECK(pOrd105(L"C:\\dir.v1\\file", FALSE, dst, 64) == HR_OK);
        CHECK(wcscmp(dst, L"C:\\dir.v1\\~ile.tmp") == 0);

        WCHAR long_src[280];
        long_src[0] = L'C'; long_src[1] = L':'; long_src[2] = L'\\';
        for (int i = 0; i < 252; ++i) long_src[3 + i] = L'a';
        wcscpy(long_src + 255, L"\\f.txt");
        CHECK(pOrd105(long_src, TRUE, dst, 320) == HR_OK);
        CHECK(wcsncmp(dst, L"\\\\?\\C:\\", 7) == 0);
        CHECK(wcsstr(dst, L"\\f.txt.~tmp") != NULL);
    }

    // 5. #101 SHManagedCreateFile, #100 SHManagedCreateStreamOnFile,
    //    #115 CreateRandomAccessStreamOnFileWithOptions, #116 RandomAccessStreamCopyAsync
    {
        WCHAR tmp_dir[MAX_PATH];
        DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
        CHECK(tlen > 0 && tlen < MAX_PATH - 48);

        WCHAR f_managed[MAX_PATH], f_src[MAX_PATH], f_dst[MAX_PATH];
        wcscpy(f_managed, tmp_dir); wcscat(f_managed, L"s54_managed.bin");
        wcscpy(f_src, tmp_dir);     wcscat(f_src, L"s54_src.bin");
        wcscpy(f_dst, tmp_dir);     wcscat(f_dst, L"s54_dst.bin");
        DeleteFileW(f_managed);
        DeleteFileW(f_src);
        DeleteFileW(f_dst);

        // #101 SHManagedCreateFile
        void *fh_raw = NULL;
        CHECK(pOrd101(f_managed, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                      CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0x10, &fh_raw) == HR_INVALIDARG);
        CHECK(pOrd101(f_managed, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                      CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0, &fh_raw) == HR_OK && fh_raw != NULL);
        LOCAL_IFILEHANDLE *fh = (LOCAL_IFILEHANDLE *)fh_raw;

        HANDLE h = INVALID_HANDLE_VALUE;
        CHECK(fh->vtbl->Lock(fh, &h) == HR_OK && h != INVALID_HANDLE_VALUE);
        DWORD written = 0;
        CHECK(WriteFile(h, "managed-54", 10, &written, NULL) && written == 10);
        CHECK(fh->vtbl->Unlock(fh) == HR_OK);

        void *dup_raw = NULL;
        CHECK(fh->vtbl->Duplicate(fh, &dup_raw) == HR_OK && dup_raw != NULL);
        LOCAL_IFILEHANDLE *dup = (LOCAL_IFILEHANDLE *)dup_raw;

        void *closable_raw = NULL;
        CHECK(fh->vtbl->QueryInterface(fh, &LOCAL_IID_IClosable, &closable_raw) == HR_OK);
        LOCAL_ICLOSABLE *closable = (LOCAL_ICLOSABLE *)closable_raw;
        CHECK(closable->vtbl->Close(closable) == HR_OK);
        CHECK(fh->vtbl->Lock(fh, &h) == HR_RO_CLOSED);
        CHECK(fh->vtbl->Unlock(fh) == HR_RO_CLOSED);
        CHECK(closable->vtbl->Release(closable) == 1);
        CHECK(fh->vtbl->Release(fh) == 0);

        HANDLE h2 = INVALID_HANDLE_VALUE;
        CHECK(dup->vtbl->Lock(dup, &h2) == HR_OK && h2 != INVALID_HANDLE_VALUE);
        LARGE_INTEGER zero = {0};
        CHECK(SetFilePointerEx(h2, zero, NULL, FILE_BEGIN));
        char read_back[16] = {0};
        DWORD nread = 0;
        CHECK(ReadFile(h2, read_back, 10, &nread, NULL) && nread == 10);
        CHECK(memcmp(read_back, "managed-54", 10) == 0);
        CHECK(dup->vtbl->Unlock(dup) == HR_OK);
        CHECK(dup->vtbl->Release(dup) == 0);

        // #100 SHManagedCreateStreamOnFile
        void *stm_raw = NULL;
        CHECK(pOrd100(f_managed, LOCAL_STGM_READ | LOCAL_STGM_SHARE_EXCLUSIVE, 0, FALSE,
                      NULL, 1, &stm_raw) == HR_INVALIDARG);
        CHECK(pOrd100(f_managed, LOCAL_STGM_READ | LOCAL_STGM_SHARE_DENY_NONE, 0, FALSE,
                      NULL, 0, &stm_raw) == HR_OK && stm_raw != NULL);
        LOCAL_ISTREAM *stm = (LOCAL_ISTREAM *)stm_raw;
        ULONG got = 0;
        memset(read_back, 0, sizeof(read_back));
        CHECK(stm->vtbl->Read(stm, read_back, 10, &got) == HR_OK && got == 10);
        CHECK(memcmp(read_back, "managed-54", 10) == 0);
        CHECK(stm->vtbl->Release(stm) == 0);

        // Create f_src via #100 for #115/#116
        CHECK(pOrd100(f_src, LOCAL_STGM_CREATE | LOCAL_STGM_READWRITE | LOCAL_STGM_SHARE_DENY_NONE,
                      FILE_ATTRIBUTE_NORMAL, FALSE, NULL, 0, &stm_raw) == HR_OK && stm_raw != NULL);
        stm = (LOCAL_ISTREAM *)stm_raw;
        ULONG w2 = 0;
        CHECK(stm->vtbl->Write(stm, "from-100-to-116", 15, &w2) == HR_OK && w2 == 15);
        CHECK(stm->vtbl->Release(stm) == 0);

        // #115 CreateRandomAccessStreamOnFileWithOptions (unaligned options struct)
        BYTE opts_buf[sizeof(LOCAL_CREATE_RAS_OPTIONS) + 4];
        memset(opts_buf, 0, sizeof(opts_buf));
        LOCAL_CREATE_RAS_OPTIONS src_opts = { 0, 1, 0, 0, NULL, 1, 0, NULL };
        memcpy(opts_buf + 1, &src_opts, sizeof(src_opts));
        void *src_ras = NULL;
        CHECK(pOrd115(f_src, (const LOCAL_CREATE_RAS_OPTIONS *)(opts_buf + 1),
                      &LOCAL_IID_IRandomAccessStream, &src_ras) == HR_OK && src_ras != NULL);

        LOCAL_CREATE_RAS_OPTIONS dst_opts = { 1, 2, 2u << 8, 0, NULL, 2, 0, NULL };
        void *dst_ras = NULL;
        CHECK(pOrd115(f_dst, &dst_opts, &LOCAL_IID_IRandomAccessStream, &dst_ras) == HR_OK && dst_ras != NULL);

        // #116 RandomAccessStreamCopyAsync (limit 8 bytes, flags=3 flush+close)
        void *op_raw = NULL;
        CHECK(pOrd116(src_ras, dst_ras, 8, 3, &LOCAL_IID_IAsyncOpProgU64, &op_raw) == HR_OK && op_raw != NULL);
        LOCAL_ASYNC_U64 *op = (LOCAL_ASYNC_U64 *)op_raw;
        uint64_t copied = 0;
        CHECK(op->vtbl->GetResults(op, &copied) == HR_OK && copied == 8);
        CHECK(op->vtbl->Release(op) == 0);

        LOCAL_ICLOSABLE *s_unk = (LOCAL_ICLOSABLE *)src_ras;
        LOCAL_ICLOSABLE *d_unk = (LOCAL_ICLOSABLE *)dst_ras;
        CHECK(s_unk->vtbl->Release(s_unk) == 0);
        CHECK(d_unk->vtbl->Release(d_unk) == 0);

        HANDLE verify = CreateFileW(f_dst, GENERIC_READ, FILE_SHARE_READ, NULL,
                                    OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(verify != INVALID_HANDLE_VALUE);
        char verify_buf[16] = {0};
        DWORD verify_read = 0;
        CHECK(ReadFile(verify, verify_buf, 16, &verify_read, NULL));
        CHECK(CloseHandle(verify));
        CHECK(verify_read == 8 && memcmp(verify_buf, "from-100", 8) == 0);

        DeleteFileW(f_managed);
        DeleteFileW(f_src);
        DeleteFileW(f_dst);
    }

    puts("PASS zero_streams54");
    return 0;
}
