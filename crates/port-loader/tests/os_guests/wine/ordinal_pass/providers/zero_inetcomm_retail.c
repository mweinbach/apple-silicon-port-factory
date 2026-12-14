// Dynamic Win64 guest test for verified guest-local inetcomm.dll retail exports:
//   MIME S/MIME capabilities (11):
//     MimeOleAlgNameFromSMimeCap, MimeOleAlgStrengthFromSMimeCap,
//     MimeOleSMimeCapAddCert, MimeOleSMimeCapAddSMimeCap,
//     MimeOleSMimeCapGetEncAlg, MimeOleSMimeCapGetHashAlg,
//     MimeOleSMimeCapInit, MimeOleSMimeCapRelease,
//     MimeOleSMimeCapsFromDlg, MimeOleSMimeCapsFull, MimeOleSMimeCapsToDlg
//   File metadata & attachment helpers (9):
//     HrGetDisplayNameWithSizeForFile, HrGetAttachIconByFile, HrGetAttachIcon,
//     HrAttachDataFromFile, HrAttachDataFromBodyPart, HrFreeAttachData,
//     HrGetLastOpenFileDirectory, HrGetLastOpenFileDirectoryW, HrSaveAttachToFile
// Strictly guest-local: no network, shell execution, or host credential access.
#undef _WIN32_WINNT
#include "check.h"

#define HR_OK                  ((HRESULT)0x00000000L)
#define HR_FALSE               ((HRESULT)0x00000001L)
#define HR_TRUNCATED           ((HRESULT)0x000401A0L)
#define HR_INVALIDARG          ((HRESULT)0x80070057L)
#define HR_OUTOFMEMORY         ((HRESULT)0x8007000EL)
#define HR_FAIL                ((HRESULT)0x80004005L)
#define HR_NOINTERFACE         ((HRESULT)0x80004002L)
#define HR_POINTER             ((HRESULT)0x80004003L)
#define HR_NOTIMPL             ((HRESULT)0x80004001L)
#define MY_VT_LPWSTR           31U

#define MY_WS_CHILD            0x40000000UL
#define MY_CBS_DROPDOWNLIST    0x0003UL
#define MY_BS_AUTOCHECKBOX     0x0003UL
#define MY_BM_GETCHECK         0x00F0U
#define MY_CB_GETCOUNT         0x0146U
#define MY_CB_GETCURSEL        0x0147U
#define MY_CB_GETITEMDATA      0x0150U

static const GUID MY_IID_IStream =
    { 0x0000000c, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID MY_IID_IMimeBodyW =
    { 0x2f38042b, 0xd02f, 0x11d2, { 0xa0, 0x04, 0x00, 0xa0, 0xc9, 0x0c, 0x9b, 0xb6 } };

typedef struct MyPropVariant {
    WORD      vt;
    WORD      r1;
    WORD      r2;
    WORD      r3;
    ULONGLONG val_lo;
    ULONGLONG val_hi;
} MyPropVariant;

typedef char check_propvariant_size[sizeof(MyPropVariant) == 24 ? 1 : -1];

// Retail ATTACHDATA layout (0x640 = 1600 bytes)
typedef struct MyAttachData {
    WCHAR  szTempFile[260]; // +0x000
    WCHAR  szDisplay[260];  // +0x208
    WCHAR  szFileName[260]; // +0x410
    HANDLE hIcon;           // +0x618
    HANDLE hProcess;        // +0x620
    void  *pstm;            // +0x628
    HANDLE hAttach;         // +0x630
    BOOL   fSafe;           // +0x638
    DWORD  dwPad;           // +0x63c
} MyAttachData;

typedef char check_attachdata_size[sizeof(MyAttachData) == 0x640 ? 1 : -1];

// Dynamic function pointer typedefs for inetcomm.dll
typedef HRESULT (WINAPI *alg_name_fn)(const BYTE *, DWORD, LPCSTR *);
typedef HRESULT (WINAPI *alg_strength_fn)(const BYTE *, DWORD, BOOL, DWORD *);
typedef HRESULT (WINAPI *cap_add_cert_fn)(const BYTE *, DWORD, BOOL, LPVOID);
typedef HRESULT (WINAPI *cap_add_smime_fn)(const BYTE *, DWORD, LPVOID);
typedef HRESULT (WINAPI *cap_get_alg_fn)(LPVOID, BYTE *, DWORD *, DWORD *);
typedef HRESULT (WINAPI *cap_init_fn)(const BYTE *, DWORD, LPVOID *);
typedef HRESULT (WINAPI *cap_release_fn)(LPVOID);
typedef HRESULT (WINAPI *caps_from_dlg_fn)(HWND, DWORD, DWORD, DWORD, BYTE *, DWORD *);
typedef HRESULT (WINAPI *caps_full_fn)(LPVOID, BOOL, BOOL, BYTE *, DWORD *);
typedef HRESULT (WINAPI *caps_to_dlg_fn)(const BYTE *, DWORD, DWORD, const LPVOID *, HWND, DWORD, DWORD, DWORD);

typedef HRESULT (WINAPI *hr_disp_size_fn)(LPCWSTR, LPWSTR, SIZE_T);
typedef HRESULT (WINAPI *hr_icon_by_file_fn)(LPCWSTR, BOOL, HANDLE *);
typedef HRESULT (WINAPI *hr_icon_fn)(LPVOID, HANDLE, BOOL, HANDLE *);
typedef HRESULT (WINAPI *hr_attach_file_fn)(LPVOID, LPCWSTR, LPVOID *);
typedef HRESULT (WINAPI *hr_attach_body_fn)(LPVOID, HANDLE, LPVOID *, BOOL);
typedef HRESULT (WINAPI *hr_free_attach_fn)(LPVOID);
typedef HRESULT (WINAPI *hr_last_dir_a_fn)(int, LPSTR);
typedef HRESULT (WINAPI *hr_last_dir_w_fn)(int, LPWSTR);
typedef HRESULT (WINAPI *hr_save_attach_fn)(LPVOID, HANDLE, LPCWSTR);

typedef HRESULT (WINAPI *create_msg_fn)(LPVOID, LPVOID *);
typedef HRESULT (WINAPI *create_vstream_fn)(LPVOID *);

// Dynamic user32 / ole32 typedefs (avoids extra link library requirements)
typedef HWND    (WINAPI *create_wnd_a_fn)(DWORD, LPCSTR, LPCSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *destroy_wnd_fn)(HWND);
typedef LRESULT (WINAPI *send_dlg_a_fn)(HWND, int, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *destroy_icon_fn)(HANDLE);
typedef LPVOID  (WINAPI *cotask_alloc_fn)(SIZE_T);

static cotask_alloc_fn g_co_alloc = NULL;

// Minimal IMimeMessage vtable (slots 0..19)
typedef struct MyMimeMsgVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetClassID)(void *, GUID *);
    HRESULT (WINAPI *IsDirty)(void *);
    HRESULT (WINAPI *Load)(void *, void *);
    HRESULT (WINAPI *Save)(void *, void *, BOOL);
    HRESULT (WINAPI *GetSizeMax)(void *, ULARGE_INTEGER *);
    HRESULT (WINAPI *InitNew)(void *);
    void   *slot9;
    void   *slot10;
    void   *slot11;
    void   *slot12;
    void   *slot13;
    void   *slot14;
    void   *slot15;
    HRESULT (WINAPI *BindToObject)(void *, HANDLE, const GUID *, void **);
    void   *slot17;
    void   *slot18;
    HRESULT (WINAPI *GetBody)(void *, DWORD, HANDLE, HANDLE *);
} MyMimeMsgVtbl;

typedef struct MyMimeMsg {
    const MyMimeMsgVtbl *lpVtbl;
} MyMimeMsg;

// Minimal IStream vtable (slots 0..5)
typedef struct MyStreamVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Read)(void *, void *, ULONG, ULONG *);
    HRESULT (WINAPI *Write)(void *, const void *, ULONG, ULONG *);
    HRESULT (WINAPI *Seek)(void *, LARGE_INTEGER, DWORD, ULARGE_INTEGER *);
} MyStreamVtbl;

typedef struct MyStream {
    const MyStreamVtbl *lpVtbl;
} MyStream;

// Mock guest IStream tracking AddRef / Release / Read / Seek callbacks
typedef struct MockStream {
    const MyStreamVtbl *lpVtbl;
    LONG refs;
    int addref_calls;
    int release_calls;
    int read_calls;
    int seek_calls;
    const BYTE *data;
    ULONG len;
    ULONG pos;
} MockStream;

static HRESULT WINAPI mock_stm_qi(void *self, const GUID *riid, void **ppv) {
    MockStream *s = (MockStream *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (riid && memcmp(riid, &MY_IID_IStream, sizeof(GUID)) == 0) {
        s->refs++;
        *ppv = s;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI mock_stm_addref(void *self) {
    MockStream *s = (MockStream *)self;
    s->addref_calls++;
    return (ULONG)(++s->refs);
}

static ULONG WINAPI mock_stm_release(void *self) {
    MockStream *s = (MockStream *)self;
    s->release_calls++;
    return (ULONG)(--s->refs);
}

static HRESULT WINAPI mock_stm_read(void *self, void *pv, ULONG cb, ULONG *pcbRead) {
    MockStream *s = (MockStream *)self;
    s->read_calls++;
    ULONG avail = (s->pos < s->len) ? (s->len - s->pos) : 0;
    ULONG take = (cb < avail) ? cb : avail;
    if (take > 0 && pv) {
        memcpy(pv, s->data + s->pos, take);
        s->pos += take;
    }
    if (pcbRead) *pcbRead = take;
    return (take < cb) ? HR_FALSE : HR_OK;
}

static HRESULT WINAPI mock_stm_write(void *self, const void *pv, ULONG cb, ULONG *pcbWritten) {
    (void)self; (void)pv; (void)cb;
    if (pcbWritten) *pcbWritten = 0;
    return HR_NOTIMPL;
}

static HRESULT WINAPI mock_stm_seek(void *self, LARGE_INTEGER move, DWORD origin, ULARGE_INTEGER *newPos) {
    MockStream *s = (MockStream *)self;
    s->seek_calls++;
    LONGLONG base = 0;
    if (origin == 1) base = (LONGLONG)s->pos;
    else if (origin == 2) base = (LONGLONG)s->len;
    LONGLONG target = base + move.QuadPart;
    if (target < 0) target = 0;
    if (target > (LONGLONG)s->len) target = (LONGLONG)s->len;
    s->pos = (ULONG)target;
    if (newPos) newPos->QuadPart = (ULONGLONG)s->pos;
    return HR_OK;
}

static const MyStreamVtbl g_mock_stm_vtbl = {
    mock_stm_qi,
    mock_stm_addref,
    mock_stm_release,
    mock_stm_read,
    mock_stm_write,
    mock_stm_seek
};

// Mock IMimeBodyW (slots 0..44) verifying slot 44 GetDisplayNameW callback
typedef struct MockBodyWVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    void   *pad[41];
    HRESULT (WINAPI *GetDisplayNameW)(void *, LPWSTR *);
} MockBodyWVtbl;

typedef struct MockBodyW {
    const MockBodyWVtbl *lpVtbl;
    LONG refs;
    int disp_calls;
    int release_calls;
    const WCHAR *display_name;
} MockBodyW;

static HRESULT WINAPI mock_bw_qi(void *self, const GUID *riid, void **ppv) {
    (void)self; (void)riid;
    if (ppv) *ppv = NULL;
    return HR_NOINTERFACE;
}

static ULONG WINAPI mock_bw_addref(void *self) {
    MockBodyW *b = (MockBodyW *)self;
    return (ULONG)(++b->refs);
}

static ULONG WINAPI mock_bw_release(void *self) {
    MockBodyW *b = (MockBodyW *)self;
    b->release_calls++;
    return (ULONG)(--b->refs);
}

static HRESULT WINAPI mock_bw_get_display_w(void *self, LPWSTR *ppwsz) {
    MockBodyW *b = (MockBodyW *)self;
    b->disp_calls++;
    if (!ppwsz || !g_co_alloc) return HR_INVALIDARG;
    size_t len = wcslen(b->display_name) + 1;
    LPWSTR copy = (LPWSTR)g_co_alloc(len * sizeof(WCHAR));
    if (!copy) return HR_OUTOFMEMORY;
    memcpy(copy, b->display_name, len * sizeof(WCHAR));
    *ppwsz = copy;
    return HR_OK;
}

static const MockBodyWVtbl g_mock_bw_vtbl = {
    mock_bw_qi,
    mock_bw_addref,
    mock_bw_release,
    { NULL },
    mock_bw_get_display_w
};

// Mock IMimeMessageTree (slots 0..33) supporting BindToObject (16) and GetBodyProp (33)
typedef struct MockTreeVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    void   *pad_3_15[13];
    HRESULT (WINAPI *BindToObject)(void *, HANDLE, const GUID *, void **);
    void   *pad_17_32[16];
    HRESULT (WINAPI *GetBodyProp)(void *, HANDLE, LPCSTR, DWORD, MyPropVariant *);
} MockTreeVtbl;

typedef struct MockTree {
    const MockTreeVtbl *lpVtbl;
    LONG refs;
    int bind_calls;
    int prop_calls;
    MockBodyW *body_w;
    MockStream *stream;
    const WCHAR *file_name;
} MockTree;

static HRESULT WINAPI mock_tree_qi(void *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (!ppv) return HR_POINTER;
    *ppv = self;
    ((MockTree *)self)->refs++;
    return HR_OK;
}

static ULONG WINAPI mock_tree_addref(void *self) {
    return (ULONG)(++((MockTree *)self)->refs);
}

static ULONG WINAPI mock_tree_release(void *self) {
    return (ULONG)(--((MockTree *)self)->refs);
}

static HRESULT WINAPI mock_tree_bind(void *self, HANDLE hBody, const GUID *riid, void **ppv) {
    MockTree *t = (MockTree *)self;
    t->bind_calls++;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!hBody || !riid) return HR_INVALIDARG;
    if (memcmp(riid, &MY_IID_IMimeBodyW, sizeof(GUID)) == 0 && t->body_w) {
        t->body_w->refs++;
        *ppv = t->body_w;
        return HR_OK;
    }
    if (memcmp(riid, &MY_IID_IStream, sizeof(GUID)) == 0 && t->stream) {
        t->stream->refs++;
        *ppv = t->stream;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static HRESULT WINAPI mock_tree_get_body_prop(
    void *self,
    HANDLE hBody,
    LPCSTR pszName,
    DWORD dwFlags,
    MyPropVariant *pValue
) {
    MockTree *t = (MockTree *)self;
    (void)dwFlags;
    t->prop_calls++;
    if (!hBody || !pValue || !g_co_alloc) return HR_INVALIDARG;
    if ((uintptr_t)pszName == 0x2Eu && t->file_name) {
        size_t len = wcslen(t->file_name) + 1;
        LPWSTR copy = (LPWSTR)g_co_alloc(len * sizeof(WCHAR));
        if (!copy) return HR_OUTOFMEMORY;
        memcpy(copy, t->file_name, len * sizeof(WCHAR));
        pValue->vt = MY_VT_LPWSTR;
        pValue->val_lo = (ULONGLONG)(uintptr_t)copy;
        return HR_OK;
    }
    return (HRESULT)0x800CCE05L; // MIME_E_NOT_FOUND
}

static const MockTreeVtbl g_mock_tree_vtbl = {
    mock_tree_qi,
    mock_tree_addref,
    mock_tree_release,
    { NULL },
    mock_tree_bind,
    { NULL },
    mock_tree_get_body_prop
};

static BOOL write_guest_file(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static DWORD read_guest_file(LPCWSTR path, BYTE *buf, DWORD cap) {
    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0xFFFFFFFFu;
    DWORD total = 0;
    while (total < cap) {
        DWORD got = 0;
        if (!ReadFile(h, buf + total, cap - total, &got, NULL)) {
            CloseHandle(h);
            return 0xFFFFFFFFu;
        }
        if (got == 0) break;
        total += got;
    }
    CloseHandle(h);
    return total;
}

static MyMimeMsg *load_mime_msg_bytes(
    create_msg_fn pCreateMsg,
    create_vstream_fn pCreateVStream,
    const BYTE *raw,
    ULONG raw_len
) {
    MyMimeMsg *msg = NULL;
    MyStream *stm = NULL;
    ULONG bw = 0;
    LARGE_INTEGER zero;
    zero.QuadPart = 0;

    if (pCreateMsg(NULL, (LPVOID *)&msg) != HR_OK || !msg) return NULL;
    if (pCreateVStream((LPVOID *)&stm) != HR_OK || !stm) {
        msg->lpVtbl->Release(msg);
        return NULL;
    }
    if (stm->lpVtbl->Write(stm, raw, raw_len, &bw) != HR_OK || bw != raw_len ||
        stm->lpVtbl->Seek(stm, zero, 0, NULL) != HR_OK ||
        msg->lpVtbl->Load(msg, stm) != HR_OK) {
        stm->lpVtbl->Release(stm);
        msg->lpVtbl->Release(msg);
        return NULL;
    }
    stm->lpVtbl->Release(stm);
    return msg;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE inetcomm = LoadLibraryW(L"inetcomm.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(k32 && inetcomm && user32 && ole32);
    CHECK(is_port_builtin(k32) && is_port_builtin(inetcomm));

    g_co_alloc = (cotask_alloc_fn)(void *)GetProcAddress(ole32, "CoTaskMemAlloc");
    create_wnd_a_fn pCreateWndA = (create_wnd_a_fn)(void *)GetProcAddress(user32, "CreateWindowExA");
    destroy_wnd_fn pDestroyWnd = (destroy_wnd_fn)(void *)GetProcAddress(user32, "DestroyWindow");
    send_dlg_a_fn pSendDlgA = (send_dlg_a_fn)(void *)GetProcAddress(user32, "SendDlgItemMessageA");
    destroy_icon_fn pDestroyIcon = (destroy_icon_fn)(void *)GetProcAddress(user32, "DestroyIcon");
    CHECK(g_co_alloc && pCreateWndA && pDestroyWnd && pSendDlgA && pDestroyIcon);

    // Resolve all 20 newly implemented inetcomm.dll exports
    alg_name_fn      pAlgName      = (alg_name_fn)(void *)GetProcAddress(inetcomm, "MimeOleAlgNameFromSMimeCap");
    alg_strength_fn  pAlgStrength  = (alg_strength_fn)(void *)GetProcAddress(inetcomm, "MimeOleAlgStrengthFromSMimeCap");
    cap_add_cert_fn  pCapAddCert   = (cap_add_cert_fn)(void *)GetProcAddress(inetcomm, "MimeOleSMimeCapAddCert");
    cap_add_smime_fn pCapAddSMime  = (cap_add_smime_fn)(void *)GetProcAddress(inetcomm, "MimeOleSMimeCapAddSMimeCap");
    cap_get_alg_fn   pCapGetEnc    = (cap_get_alg_fn)(void *)GetProcAddress(inetcomm, "MimeOleSMimeCapGetEncAlg");
    cap_get_alg_fn   pCapGetHash   = (cap_get_alg_fn)(void *)GetProcAddress(inetcomm, "MimeOleSMimeCapGetHashAlg");
    cap_init_fn      pCapInit      = (cap_init_fn)(void *)GetProcAddress(inetcomm, "MimeOleSMimeCapInit");
    cap_release_fn   pCapRelease   = (cap_release_fn)(void *)GetProcAddress(inetcomm, "MimeOleSMimeCapRelease");
    caps_from_dlg_fn pCapsFromDlg  = (caps_from_dlg_fn)(void *)GetProcAddress(inetcomm, "MimeOleSMimeCapsFromDlg");
    caps_full_fn     pCapsFull     = (caps_full_fn)(void *)GetProcAddress(inetcomm, "MimeOleSMimeCapsFull");
    caps_to_dlg_fn   pCapsToDlg    = (caps_to_dlg_fn)(void *)GetProcAddress(inetcomm, "MimeOleSMimeCapsToDlg");

    hr_disp_size_fn    pDispSize    = (hr_disp_size_fn)(void *)GetProcAddress(inetcomm, "HrGetDisplayNameWithSizeForFile");
    hr_icon_by_file_fn pIconByFile  = (hr_icon_by_file_fn)(void *)GetProcAddress(inetcomm, "HrGetAttachIconByFile");
    hr_icon_fn         pAttachIcon  = (hr_icon_fn)(void *)GetProcAddress(inetcomm, "HrGetAttachIcon");
    hr_attach_file_fn  pAttachFile  = (hr_attach_file_fn)(void *)GetProcAddress(inetcomm, "HrAttachDataFromFile");
    hr_attach_body_fn  pAttachBody  = (hr_attach_body_fn)(void *)GetProcAddress(inetcomm, "HrAttachDataFromBodyPart");
    hr_free_attach_fn  pFreeAttach  = (hr_free_attach_fn)(void *)GetProcAddress(inetcomm, "HrFreeAttachData");
    hr_last_dir_a_fn   pLastDirA    = (hr_last_dir_a_fn)(void *)GetProcAddress(inetcomm, "HrGetLastOpenFileDirectory");
    hr_last_dir_w_fn   pLastDirW    = (hr_last_dir_w_fn)(void *)GetProcAddress(inetcomm, "HrGetLastOpenFileDirectoryW");
    hr_save_attach_fn  pSaveAttach  = (hr_save_attach_fn)(void *)GetProcAddress(inetcomm, "HrSaveAttachToFile");

    create_msg_fn     pCreateMsg     = (create_msg_fn)(void *)GetProcAddress(inetcomm, "MimeOleCreateMessage");
    create_vstream_fn pCreateVStream = (create_vstream_fn)(void *)GetProcAddress(inetcomm, "MimeOleCreateVirtualStream");

    CHECK(pAlgName && pAlgStrength && pCapAddCert && pCapAddSMime && pCapGetEnc && pCapGetHash);
    CHECK(pCapInit && pCapRelease && pCapsFromDlg && pCapsFull && pCapsToDlg);
    CHECK(pDispSize && pIconByFile && pAttachIcon && pAttachFile && pAttachBody && pFreeAttach);
    CHECK(pLastDirA && pLastDirW && pSaveAttach && pCreateMsg && pCreateVStream);

    // -----------------------------------------------------------------------
    // 1. S/MIME Capabilities: positive, negative, and unaligned memory tests
    // -----------------------------------------------------------------------
    CHECK(pCapInit(NULL, 0, NULL) == HR_INVALIDARG);
    CHECK(pCapAddSMime(NULL, 0, NULL) == HR_INVALIDARG);
    CHECK(pCapAddCert(NULL, 0, TRUE, NULL) == HR_INVALIDARG);
    CHECK(pCapGetEnc(NULL, NULL, NULL, NULL) == HR_INVALIDARG);
    CHECK(pCapGetHash(NULL, NULL, NULL, NULL) == HR_INVALIDARG);
    CHECK(pCapsFull(NULL, TRUE, TRUE, NULL, NULL) == HR_INVALIDARG);
    CHECK(pAlgName(NULL, 0, NULL) == HR_INVALIDARG);
    CHECK(pAlgStrength(NULL, 0, FALSE, NULL) == HR_INVALIDARG);
    CHECK(pCapInit((const BYTE *)(uintptr_t)0x1234, 8, (LPVOID *)(uintptr_t)0x1234) == HR_INVALIDARG);

    LPVOID pv = NULL;
    CHECK(pCapInit(NULL, 0, &pv) == HR_OK && pv != NULL);

    // Size query + undersized buffer (returns S_FALSE with required size, guard bytes intact)
    DWORD cbEnc = 0, bits = 0;
    CHECK(pCapGetEnc(pv, NULL, &cbEnc, &bits) == HR_OK);
    CHECK(cbEnc > 0 && cbEnc < 64 && bits == 168);

    BYTE tiny[8];
    memset(tiny, 0xCC, sizeof(tiny));
    DWORD tinyCb = 2;
    CHECK(pCapGetEnc(pv, tiny, &tinyCb, &bits) == HR_FALSE);
    CHECK(tinyCb == cbEnc && tiny[0] == 0xCC && tiny[1] == 0xCC);

    // Write into unaligned odd-offset buffer and verify guard bytes
    BYTE encBuf[68];
    memset(encBuf, 0x5A, sizeof(encBuf));
    DWORD gotEnc = cbEnc;
    CHECK(pCapGetEnc(pv, encBuf + 1, &gotEnc, &bits) == HR_OK);
    CHECK(gotEnc == cbEnc && bits == 168);
    CHECK(encBuf[0] == 0x5A && encBuf[1 + cbEnc] == 0x5A);

    LPCSTR algName = NULL;
    CHECK(pAlgName(encBuf + 1, gotEnc, &algName) == HR_OK && algName != NULL);
    CHECK(strcmp(algName, "3DES") == 0);

    DWORD strength = 0;
    CHECK(pAlgStrength(encBuf + 1, gotEnc, FALSE, &strength) == HR_OK && strength == 168);

    // Local CSP max strengths when blob is NULL
    DWORD maxEnc = 0, maxHash = 0;
    CHECK(pAlgStrength(NULL, 0, FALSE, &maxEnc) == HR_OK && maxEnc == 168);
    CHECK(pAlgStrength(NULL, 0, TRUE, &maxHash) == HR_OK && maxHash == 160);

    // Hash alg from default CSP init: SHA1, opaque flag = 0
    DWORD cbHash = 0, opaqueFlag = 99;
    CHECK(pCapGetHash(pv, NULL, &cbHash, &opaqueFlag) == HR_OK);
    CHECK(cbHash > 0 && cbHash < 64 && opaqueFlag == 0);
    BYTE hashBuf[68];
    memset(hashBuf, 0xA5, sizeof(hashBuf));
    DWORD gotHash = cbHash;
    CHECK(pCapGetHash(pv, hashBuf + 1, &gotHash, &opaqueFlag) == HR_OK);
    CHECK(hashBuf[0] == 0xA5 && hashBuf[1 + gotHash] == 0xA5);
    CHECK(pAlgName(hashBuf + 1, gotHash, &algName) == HR_OK && strcmp(algName, "SHA1") == 0);

    // MimeOleSMimeCapAddCert(fParanoid = FALSE) -> narrows encryption to RC2 (40-bit)
    CHECK(pCapAddCert(NULL, 0, FALSE, pv) == HR_FALSE);
    DWORD cbRc2 = 0;
    CHECK(pCapGetEnc(pv, NULL, &cbRc2, &bits) == HR_OK && bits == 40);
    BYTE rc2Buf[64];
    CHECK(pCapGetEnc(pv, rc2Buf, &cbRc2, &bits) == HR_OK && bits == 40);
    CHECK(pAlgName(rc2Buf, cbRc2, &algName) == HR_OK && strcmp(algName, "RC2 (40-bit)") == 0);
    CHECK(pAlgStrength(rc2Buf, cbRc2, FALSE, &strength) == HR_OK && strength == 40);

    // MimeOleSMimeCapsFull: non-full mode produces RC2-40 + sha1RSA; tiny buffer -> E_FAIL
    DWORD cbFull = 0;
    CHECK(pCapsFull(NULL, FALSE, FALSE, NULL, &cbFull) == HR_OK && cbFull > 0 && cbFull < 128);
    DWORD shortFull = 2;
    CHECK(pCapsFull(NULL, FALSE, FALSE, tiny, &shortFull) == HR_FAIL && shortFull == cbFull);
    BYTE fullBuf[128];
    CHECK(pCapsFull(NULL, FALSE, FALSE, fullBuf, &cbFull) == HR_OK);
    CHECK(pAlgName(fullBuf, cbFull, &algName) == HR_OK && strcmp(algName, "RC2 (40-bit)") == 0);

    // Exact DER for DES (1.3.14.3.2.7), MD5 (1.2.840.113549.2.5), PREFER_SIGNED_DATA (1.2.840.113549.1.9.15.1):
    // OID 1.2.840.113549.1.9.15.1 = 2A 86 48 86 F7 0D 01 09 0F 01 (10 bytes -> 06 0A ...)
    // Inner SEQ = 30 0C 06 0A 2A 86 48 86 F7 0D 01 09 0F 01 (14 bytes)
    // Total inner = 9 + 12 + 14 = 35 (0x23)
    static const BYTE kSeedDer[] = {
        0x30, 0x23,
          0x30, 0x07, 0x06, 0x05, 0x2B, 0x0E, 0x03, 0x02, 0x07,
          0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x02, 0x05,
          0x30, 0x0C, 0x06, 0x0A, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x0F, 0x01
    };
    LPVOID pv2 = NULL;
    CHECK(pCapInit(kSeedDer, (DWORD)sizeof(kSeedDer), &pv2) == HR_FALSE && pv2 != NULL);
    DWORD cbDes = sizeof(rc2Buf);
    CHECK(pCapGetEnc(pv2, rc2Buf, &cbDes, &bits) == HR_OK && bits == 56);
    CHECK(pAlgName(rc2Buf, cbDes, &algName) == HR_OK && strcmp(algName, "DES") == 0);
    DWORD cbMd5 = sizeof(hashBuf);
    opaqueFlag = 0;
    CHECK(pCapGetHash(pv2, hashBuf, &cbMd5, &opaqueFlag) == HR_OK && opaqueFlag == 1);
    CHECK(pAlgName(hashBuf, cbMd5, &algName) == HR_OK && strcmp(algName, "MD5") == 0);

    // Intersect pv2 with MD5-only cap -> encryption becomes empty (GetEncAlg returns S_FALSE + 0/0)
    CHECK(pCapAddSMime(hashBuf, cbMd5, pv2) == HR_FALSE);
    DWORD noneCb = 77, noneBits = 77;
    CHECK(pCapGetEnc(pv2, NULL, &noneCb, &noneBits) == HR_FALSE);
    CHECK(noneCb == 0 && noneBits == 0);

    // RC2-CBC-Parameters DER fallback in MimeOleAlgStrengthFromSMimeCap (version 0x3A -> 128-bit, S_FALSE)
    static const BYTE kRc2Cbc128[] = {
        0x30, 0x1B,
          0x30, 0x19,
            0x06, 0x08, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x03, 0x02,
            0x30, 0x0D,
              0x02, 0x01, 0x3A,
              0x04, 0x08, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88
    };
    CHECK(pAlgStrength(kRc2Cbc128, (DWORD)sizeof(kRc2Cbc128), FALSE, &strength) == HR_FALSE);
    CHECK(strength == 128);

    // Corrupt DER input negative checks
    static const BYTE kCorruptDer[] = { 0x30, 0xFF, 0x06, 0x01 };
    CHECK(pAlgName(kCorruptDer, (DWORD)sizeof(kCorruptDer), &algName) == HR_FALSE);
    CHECK(algName != NULL && strcmp(algName, "Unknown") == 0);
    CHECK(pAlgStrength(kCorruptDer, (DWORD)sizeof(kCorruptDer), FALSE, &strength) < 0);
    CHECK(pCapAddSMime(kCorruptDer, (DWORD)sizeof(kCorruptDer), pv) < 0);

    // MimeOleSMimeCapsToDlg <-> MimeOleSMimeCapsFromDlg round-trip on live guest controls
    HWND dlg = pCreateWndA(0, "STATIC", "smime_dlg", 0, 0, 0, 200, 200, NULL, NULL, NULL, NULL);
    CHECK(dlg != NULL);
    HWND cbEncWnd = pCreateWndA(0, "COMBOBOX", "", MY_WS_CHILD | MY_CBS_DROPDOWNLIST,
                                0, 0, 100, 100, dlg, (HMENU)(uintptr_t)201, NULL, NULL);
    HWND cbHashWnd = pCreateWndA(0, "COMBOBOX", "", MY_WS_CHILD | MY_CBS_DROPDOWNLIST,
                                 0, 0, 100, 100, dlg, (HMENU)(uintptr_t)202, NULL, NULL);
    HWND chkWnd = pCreateWndA(0, "BUTTON", "Opaque", MY_WS_CHILD | MY_BS_AUTOCHECKBOX,
                              0, 0, 100, 20, dlg, (HMENU)(uintptr_t)203, NULL, NULL);
    CHECK(cbEncWnd && cbHashWnd && chkWnd);

    CHECK(pCapsToDlg(kSeedDer, (DWORD)sizeof(kSeedDer), 0, NULL, dlg, 201, 202, 203) == HR_OK);
    CHECK(pSendDlgA(dlg, 201, MY_CB_GETCOUNT, 0, 0) >= 5);
    CHECK(pSendDlgA(dlg, 202, MY_CB_GETCOUNT, 0, 0) >= 2);
    CHECK(pSendDlgA(dlg, 203, MY_BM_GETCHECK, 0, 0) == 1);
    LRESULT curEnc = pSendDlgA(dlg, 201, MY_CB_GETCURSEL, 0, 0);
    CHECK(curEnc >= 0 && pSendDlgA(dlg, 201, MY_CB_GETITEMDATA, (WPARAM)curEnc, 0) == 3); // DES = index 3

    DWORD cbDlgOut = 0;
    CHECK(pCapsFromDlg(dlg, 201, 202, 203, NULL, &cbDlgOut) == HR_OK && cbDlgOut > 0 && cbDlgOut < 256);
    BYTE dlgOut[256];
    CHECK(pCapsFromDlg(dlg, 201, 202, 203, dlgOut, &cbDlgOut) == HR_OK);
    CHECK(pAlgName(dlgOut, cbDlgOut, &algName) == HR_OK && strcmp(algName, "DES") == 0);
    CHECK(pCapsFromDlg(dlg, 201, 202, 203, NULL, NULL) == HR_INVALIDARG);
    CHECK(pCapsToDlg(kCorruptDer, (DWORD)sizeof(kCorruptDer), 0, NULL, dlg, 201, 202, 203) < 0);
    CHECK(pDestroyWnd(dlg));

    CHECK(pCapRelease(pv) == HR_OK);
    CHECK(pCapRelease(pv) == HR_INVALIDARG);
    CHECK(pCapRelease(pv2) == HR_OK);
    CHECK(pCapRelease(NULL) == HR_OK);

    // -----------------------------------------------------------------------
    // 2. Guest-local file metadata & attachment helpers
    // -----------------------------------------------------------------------
    WCHAR tempDir[MAX_PATH];
    WCHAR seedPath[MAX_PATH];
    WCHAR txtPath[MAX_PATH];
    WCHAR tempKillPath[MAX_PATH];
    WCHAR outHtmlPath[MAX_PATH];
    WCHAR outUtf8Path[MAX_PATH];
    WCHAR outUtf16Path[MAX_PATH];
    WCHAR outTxtPath[MAX_PATH];
    WCHAR outMockPath[MAX_PATH];

    DWORD tlen = GetTempPathW(MAX_PATH, tempDir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);
    CHECK(GetTempFileNameW(tempDir, L"icr", 0, seedPath));
    CHECK(DeleteFileW(seedPath));

    wcscpy(txtPath, seedPath);      wcscat(txtPath, L"_sample.txt");
    wcscpy(tempKillPath, seedPath); wcscat(tempKillPath, L"_tmpdel.tmp");
    wcscpy(outHtmlPath, seedPath);  wcscat(outHtmlPath, L"_out.html");
    wcscpy(outUtf8Path, seedPath);  wcscat(outUtf8Path, L"_u8.html");
    wcscpy(outUtf16Path, seedPath); wcscat(outUtf16Path, L"_u16.html");
    wcscpy(outTxtPath, seedPath);   wcscat(outTxtPath, L"_out.txt");
    wcscpy(outMockPath, seedPath);  wcscat(outMockPath, L"_mock.txt");

    BYTE sampleData[2048];
    memset(sampleData, 'A', sizeof(sampleData));
    CHECK(write_guest_file(txtPath, sampleData, sizeof(sampleData)));
    CHECK(write_guest_file(tempKillPath, (const BYTE *)"tmp", 3));

    // 2a. HrGetDisplayNameWithSizeForFile via unaligned odd-offset wide input & output
    BYTE unalignedIn[MAX_PATH * sizeof(WCHAR) + 4];
    BYTE unalignedOut[MAX_PATH * sizeof(WCHAR) + 4];
    memset(unalignedIn, 0x5A, sizeof(unalignedIn));
    memset(unalignedOut, 0x6B, sizeof(unalignedOut));
    size_t txtBytes = (wcslen(txtPath) + 1) * sizeof(WCHAR);
    memcpy(unalignedIn + 1, txtPath, txtBytes);

    CHECK(pDispSize((LPCWSTR)(const void *)(unalignedIn + 1),
                    (LPWSTR)(void *)(unalignedOut + 1), MAX_PATH) == HR_OK);
    CHECK(unalignedIn[0] == 0x5A && unalignedOut[0] == 0x6B);
    WCHAR dispAligned[MAX_PATH];
    memcpy(dispAligned, unalignedOut + 1, sizeof(dispAligned));
    CHECK(wcsstr(dispAligned, L"_sample.txt") != NULL);
    CHECK(wcsstr(dispAligned, L"KB") != NULL);

    // Missing file omits size and ellipsizes on tight buffer with HR_TRUNCATED
    WCHAR tightDisp[16];
    CHECK(pDispSize(L"C:\\absent\\extremely_long_report_name.txt", tightDisp, 16) == HR_TRUNCATED);
    CHECK(wcsstr(tightDisp, L"...") != NULL);
    CHECK(wcsstr(tightDisp, L".txt") != NULL);

    // Negative checks clear output buffer
    dispAligned[0] = L'Z';
    CHECK(pDispSize(NULL, dispAligned, MAX_PATH) == HR_INVALIDARG && dispAligned[0] == 0);
    CHECK(pDispSize(txtPath, NULL, 32) == HR_INVALIDARG);
    CHECK(pDispSize(txtPath, dispAligned, 0) == HR_INVALIDARG);

    // 2b. HrGetAttachIconByFile (existing, missing ext, NULL fallback, negative)
    HANDLE hIcon = NULL;
    CHECK(pIconByFile(txtPath, FALSE, &hIcon) == HR_OK && hIcon != NULL);
    CHECK(pDestroyIcon(hIcon));
    hIcon = NULL;
    CHECK(pIconByFile(L"C:\\missing\\note.txt", TRUE, &hIcon) == HR_OK && hIcon != NULL);
    CHECK(pDestroyIcon(hIcon));
    hIcon = NULL;
    CHECK(pIconByFile(NULL, FALSE, &hIcon) == HR_OK && hIcon != NULL);
    CHECK(pDestroyIcon(hIcon));
    CHECK(pIconByFile(txtPath, FALSE, NULL) == HR_INVALIDARG);
    CHECK(pIconByFile((LPCWSTR)(uintptr_t)0x1234, FALSE, &hIcon) == HR_INVALIDARG);

    // 2c. HrAttachDataFromFile + HrFreeAttachData (checked IStream AddRef/Release + temp cleanup)
    MockStream mstm;
    memset(&mstm, 0, sizeof(mstm));
    mstm.lpVtbl = &g_mock_stm_vtbl;
    mstm.refs = 1;
    mstm.data = (const BYTE *)"mock_stream_payload";
    mstm.len = 19;

    LPVOID pAttachRaw = NULL;
    CHECK(pAttachFile(&mstm, txtPath, &pAttachRaw) == HR_OK && pAttachRaw != NULL);
    CHECK(mstm.addref_calls == 1 && mstm.refs == 2);
    MyAttachData *att = (MyAttachData *)pAttachRaw;
    CHECK(att->pstm == &mstm && att->hIcon != NULL && att->szTempFile[0] == 0);
    CHECK(wcsstr(att->szDisplay, L"_sample.txt") != NULL);
    CHECK(wcscmp(att->szFileName, txtPath) == 0);

    // The guest descriptor cannot transfer ownership of an arbitrary file or stream.
    wcscpy(att->szTempFile, tempKillPath);
    CHECK(pAttachFile(&mstm, txtPath, NULL) == HR_INVALIDARG);
    CHECK(pFreeAttach(pAttachRaw) == HR_OK);
    CHECK(pFreeAttach(pAttachRaw) == HR_INVALIDARG);
    CHECK(mstm.release_calls == 1 && mstm.refs == 1);
    CHECK(GetFileAttributesW(tempKillPath) != INVALID_FILE_ATTRIBUTES);
    CHECK(DeleteFileW(tempKillPath));

    // When pstm == NULL, HrFreeAttachData MUST preserve the original file on disk
    pAttachRaw = NULL;
    CHECK(pAttachFile(NULL, txtPath, &pAttachRaw) == HR_OK && pAttachRaw != NULL);
    att = (MyAttachData *)pAttachRaw;
    CHECK(wcscmp(att->szTempFile, txtPath) == 0);
    CHECK(pFreeAttach(pAttachRaw) == HR_OK);
    CHECK(GetFileAttributesW(txtPath) != INVALID_FILE_ATTRIBUTES);
    CHECK(pFreeAttach(NULL) == HR_OK);
    CHECK(pAttachFile((LPVOID)(uintptr_t)0x1234, txtPath, &pAttachRaw) == HR_INVALIDARG);

    // 2d. HrGetLastOpenFileDirectoryW & HrGetLastOpenFileDirectory (unaligned + negative)
    BYTE dirWBuf[MAX_PATH * sizeof(WCHAR) + 4];
    BYTE dirABuf[MAX_PATH + 4];
    memset(dirWBuf, 0x33, sizeof(dirWBuf));
    memset(dirABuf, 0x44, sizeof(dirABuf));
    CHECK(pLastDirW(MAX_PATH, (LPWSTR)(void *)(dirWBuf + 1)) == HR_OK);
    CHECK(pLastDirA(MAX_PATH, (LPSTR)(void *)(dirABuf + 1)) == HR_OK);
    CHECK(dirWBuf[0] == 0x33 && dirABuf[0] == 0x44);
    WCHAR dirWAligned[MAX_PATH];
    memcpy(dirWAligned, dirWBuf + 1, sizeof(dirWAligned));
    CHECK(wcslen(dirWAligned) > 0 && strlen((const char *)(dirABuf + 1)) == wcslen(dirWAligned));
    CHECK(pLastDirW(0, dirWAligned) == HR_INVALIDARG);
    CHECK(pLastDirW(-1, dirWAligned) == HR_INVALIDARG);
    CHECK(pLastDirA(0, (LPSTR)(void *)(dirABuf + 1)) == HR_INVALIDARG);
    CHECK(pLastDirA(MAX_PATH, NULL) == HR_INVALIDARG);

    // 2e. Real IMimeMessage: HrGetAttachIcon, HrAttachDataFromBodyPart, HrSaveAttachToFile
    static const char kHtmlMime[] =
        "MIME-Version: 1.0\r\n"
        "Content-Type: text/html; name=\"hello.html\"\r\n"
        "Content-Disposition: attachment; filename=\"hello.html\"\r\n"
        "\r\n"
        "<html><body>world</body></html>";
    MyMimeMsg *msgHtml = load_mime_msg_bytes(
        pCreateMsg, pCreateVStream, (const BYTE *)kHtmlMime, (ULONG)strlen(kHtmlMime));
    CHECK(msgHtml != NULL);
    HANDLE hRoot = NULL;
    CHECK(msgHtml->lpVtbl->GetBody(msgHtml, 0, NULL, &hRoot) == HR_OK && hRoot != NULL);

    HANDLE bodyIcon = NULL;
    CHECK(pAttachIcon(msgHtml, hRoot, FALSE, &bodyIcon) == HR_OK && bodyIcon != NULL);
    CHECK(pDestroyIcon(bodyIcon));
    CHECK(pAttachIcon(NULL, hRoot, FALSE, &bodyIcon) == HR_INVALIDARG);
    CHECK(pAttachIcon(msgHtml, NULL, FALSE, &bodyIcon) == HR_INVALIDARG);
    CHECK(pAttachIcon(msgHtml, hRoot, FALSE, NULL) == HR_INVALIDARG);

    LPVOID pBodyAttach = NULL;
    CHECK(pAttachBody(msgHtml, hRoot, &pBodyAttach, TRUE) == HR_OK && pBodyAttach != NULL);
    att = (MyAttachData *)pBodyAttach;
    CHECK(att->hAttach == hRoot && att->fSafe == TRUE && att->hIcon != NULL);
    CHECK(wcscmp(att->szFileName, L"hello.html") == 0);
    CHECK(pFreeAttach(pBodyAttach) == HR_OK);

    // Save HTML -> ASCII MOTW prefix + payload; Save TXT -> raw payload
    static const char kMotw[] = "<!-- saved from url=(0022)http://internet.e-mail -->\r\n";
    CHECK(pSaveAttach(msgHtml, hRoot, outHtmlPath) == HR_OK);
    BYTE saved[512];
    DWORD nSaved = read_guest_file(outHtmlPath, saved, sizeof(saved));
    CHECK(nSaved == strlen(kMotw) + 31);
    CHECK(memcmp(saved, kMotw, strlen(kMotw)) == 0);
    CHECK(memcmp(saved + strlen(kMotw), "<html><body>world</body></html>", 31) == 0);

    CHECK(pSaveAttach(msgHtml, hRoot, outTxtPath) == HR_OK);
    nSaved = read_guest_file(outTxtPath, saved, sizeof(saved));
    CHECK(nSaved == 31 && memcmp(saved, "<html><body>world</body></html>", 31) == 0);
    msgHtml->lpVtbl->Release(msgHtml);

    // UTF-8 BOM HTML save -> UTF-8 BOM + ASCII MOTW + body
    BYTE u8Mime[128];
    const char *hdr = "MIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n";
    size_t hlen = strlen(hdr);
    memcpy(u8Mime, hdr, hlen);
    u8Mime[hlen + 0] = 0xEF; u8Mime[hlen + 1] = 0xBB; u8Mime[hlen + 2] = 0xBF;
    memcpy(u8Mime + hlen + 3, "<p>u8</p>", 9);
    MyMimeMsg *msgU8 = load_mime_msg_bytes(pCreateMsg, pCreateVStream, u8Mime, (ULONG)(hlen + 12));
    CHECK(msgU8 != NULL);
    HANDLE hU8 = NULL;
    CHECK(msgU8->lpVtbl->GetBody(msgU8, 0, NULL, &hU8) == HR_OK && hU8 != NULL);
    CHECK(pSaveAttach(msgU8, hU8, outUtf8Path) == HR_OK);
    nSaved = read_guest_file(outUtf8Path, saved, sizeof(saved));
    CHECK(nSaved == 3 + strlen(kMotw) + 9);
    CHECK(saved[0] == 0xEF && saved[1] == 0xBB && saved[2] == 0xBF);
    CHECK(memcmp(saved + 3, kMotw, strlen(kMotw)) == 0);
    CHECK(memcmp(saved + 3 + strlen(kMotw), "<p>u8</p>", 9) == 0);
    msgU8->lpVtbl->Release(msgU8);

    // UTF-16 LE BOM HTML save -> UTF-16 LE BOM + UTF-16 LE MOTW + UTF-16 LE body
    BYTE u16Mime[128];
    memcpy(u16Mime, hdr, hlen);
    u16Mime[hlen + 0] = 0xFF; u16Mime[hlen + 1] = 0xFE;
    u16Mime[hlen + 2] = '<';  u16Mime[hlen + 3] = 0x00;
    u16Mime[hlen + 4] = 'b';  u16Mime[hlen + 5] = 0x00;
    u16Mime[hlen + 6] = '>';  u16Mime[hlen + 7] = 0x00;
    MyMimeMsg *msgU16 = load_mime_msg_bytes(pCreateMsg, pCreateVStream, u16Mime, (ULONG)(hlen + 8));
    CHECK(msgU16 != NULL);
    HANDLE hU16 = NULL;
    CHECK(msgU16->lpVtbl->GetBody(msgU16, 0, NULL, &hU16) == HR_OK && hU16 != NULL);
    CHECK(pSaveAttach(msgU16, hU16, outUtf16Path) == HR_OK);
    nSaved = read_guest_file(outUtf16Path, saved, sizeof(saved));
    CHECK(nSaved == 2 + strlen(kMotw) * 2 + 6);
    CHECK(saved[0] == 0xFF && saved[1] == 0xFE);
    CHECK(saved[2] == '<' && saved[3] == 0 && saved[4] == '!' && saved[5] == 0);
    CHECK(saved[2 + strlen(kMotw) * 2] == '<' && saved[3 + strlen(kMotw) * 2] == 0);
    msgU16->lpVtbl->Release(msgU16);

    // 2f. Custom guest COM mock IMimeMessageTree + IMimeBodyW + IStream callback verification
    MockBodyW mbw;
    memset(&mbw, 0, sizeof(mbw));
    mbw.lpVtbl = &g_mock_bw_vtbl;
    mbw.refs = 1;
    mbw.display_name = L"Payload (19 bytes)";

    MockStream mstm2;
    memset(&mstm2, 0, sizeof(mstm2));
    mstm2.lpVtbl = &g_mock_stm_vtbl;
    mstm2.refs = 1;
    mstm2.data = (const BYTE *)"direct_bind_payload";
    mstm2.len = 19;

    MockTree mtree;
    memset(&mtree, 0, sizeof(mtree));
    mtree.lpVtbl = &g_mock_tree_vtbl;
    mtree.refs = 1;
    mtree.body_w = &mbw;
    mtree.stream = &mstm2;
    mtree.file_name = L"danger.exe";

    LPVOID pMockAttach = NULL;
    CHECK(pAttachBody(&mtree, (HANDLE)(uintptr_t)0x55, &pMockAttach, TRUE) == HR_OK && pMockAttach != NULL);
    CHECK(mtree.bind_calls == 1 && mbw.disp_calls == 1 && mbw.release_calls == 1 && mbw.refs == 1);
    CHECK(mtree.prop_calls >= 1);
    att = (MyAttachData *)pMockAttach;
    CHECK(wcscmp(att->szDisplay, L"Payload (19 bytes)") == 0);
    CHECK(wcscmp(att->szFileName, L"danger.exe") == 0);
    CHECK(att->hAttach == (HANDLE)(uintptr_t)0x55);
    CHECK(att->fSafe == FALSE);
    CHECK(pFreeAttach(pMockAttach) == HR_OK);

    CHECK(pSaveAttach(&mtree, (HANDLE)(uintptr_t)0x55, outMockPath) == HR_OK);
    CHECK(mtree.bind_calls == 2 && mstm2.read_calls >= 1 && mstm2.release_calls == 1 && mstm2.refs == 1);
    nSaved = read_guest_file(outMockPath, saved, sizeof(saved));
    CHECK(nSaved == 19 && memcmp(saved, "direct_bind_payload", 19) == 0);

    // Negative COM callback / pointer validation checks
    CHECK(pAttachBody(NULL, (HANDLE)(uintptr_t)1, &pMockAttach, FALSE) == HR_INVALIDARG);
    CHECK(pAttachBody((LPVOID)(uintptr_t)0x1234, (HANDLE)(uintptr_t)1, &pMockAttach, FALSE) == HR_INVALIDARG);
    CHECK(pSaveAttach(NULL, (HANDLE)(uintptr_t)1, outMockPath) == HR_INVALIDARG);
    CHECK(pSaveAttach((LPVOID)(uintptr_t)0x1234, (HANDLE)(uintptr_t)1, outMockPath) == HR_INVALIDARG);
    CHECK(pSaveAttach(&mtree, NULL, outMockPath) == HR_INVALIDARG);
    CHECK(pSaveAttach(&mtree, (HANDLE)(uintptr_t)1, NULL) == HR_INVALIDARG);
    CHECK(pSaveAttach(&mtree, (HANDLE)(uintptr_t)1, L"") == HR_INVALIDARG);

    DeleteFileW(txtPath);
    DeleteFileW(outHtmlPath);
    DeleteFileW(outUtf8Path);
    DeleteFileW(outUtf16Path);
    DeleteFileW(outTxtPath);
    DeleteFileW(outMockPath);

    puts("PASS zero_inetcomm_retail");
    return 0;
}
