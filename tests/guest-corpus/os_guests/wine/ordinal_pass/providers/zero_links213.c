// Dynamic Win64 guest test for windows.storage.dll ordinal #898 (SHCreateLinksEx).
//
// Exercises:
//   - Strict ordinal-only resolution (#898 present, named "SHCreateLinksEx" absent)
//   - Verified 7-argument Win64 ABI with unaligned pszDir and unaligned ppidl buffers
//   - Multi-item CIDA (CFSTR_SHELLIDLIST) creation via built-in CLSID_ShellLink
//     (file + directory targets, WorkingDirectory semantics, MS-SHLLINK reload check)
//   - Flag matrix: default (SLDF_ENABLE_TARGET_METADATA), SHCLF_PREFIXNAME (0x01),
//     SHCLF_CREATEONDESKTOP (0x02), SHCLF_USETARGETDIR (0x04), SHCLF_NOUNIQUE (0x10),
//     SHCLF_NOTARGETMETADATA (0x20), SHCLF_NOLOCNAME (0x40),
//     SHCLF_DISABLEKNOWNFOLDERTRACKING (0x80), and unknown flag rejection (0x0200)
//   - Non-destructive writes: SHCLF_NOUNIQUE refuses overwrite (ERROR_ALREADY_EXISTS);
//     unique naming creates distinct sibling .lnk without touching existing files;
//     existing .lnk target copies non-destructively (fMustCopy)
//   - Guest-registered CLSID_ShellLink via CoRegisterClassObject: full IShellLinkW +
//     IShellLinkDataList + IPersistFile dispatch, multi-item transactional rollback on
//     2nd-item Save failure, and hostile GetCurFile path-escape rejection
//   - Custom guest IDataObject: malformed/OOB CIDA, empty cidl=0, bad TYMED,
//     overlong >=260-WCHAR pszDir, NULL pDataObj, and 0x4000-stride PAGE_NOACCESS guards
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

#define SHCLF_PREFIXNAME                  0x0001u
#define SHCLF_CREATEONDESKTOP             0x0002u
#define SHCLF_USETARGETDIR                0x0004u
#define SHCLF_NOUNIQUE                    0x0010u
#define SHCLF_NOTARGETMETADATA            0x0020u
#define SHCLF_NOLOCNAME                   0x0040u
#define SHCLF_DISABLEKNOWNFOLDERTRACKING  0x0080u

#define SLDF_ENABLE_TARGET_METADATA                0x00080000u
#define SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING 0x00200000u

#define HR_ALREADY_EXISTS       ((HRESULT)0x800700B7L)
#define HR_PATH_NOT_FOUND       ((HRESULT)0x80070003L)
#define HR_ACCESS_DENIED        ((HRESULT)0x80070005L)
#define HR_INSUFFICIENT_BUFFER  ((HRESULT)0x8007007AL)
#define HR_DV_E_TYMED           ((HRESULT)0x80040069L)

typedef struct _TEST_GUID {
    uint32_t Data1;
    uint16_t Data2;
    uint16_t Data3;
    uint8_t  Data4[8];
} TEST_GUID;

typedef struct _TEST_FORMATETC {
    uint16_t cfFormat;
    uint16_t pad0;
    uint32_t pad1;
    void    *ptd;
    uint32_t dwAspect;
    int32_t  lindex;
    uint32_t tymed;
    uint32_t pad2;
} TEST_FORMATETC;

typedef struct _TEST_STGMEDIUM {
    uint32_t tymed;
    uint32_t pad0;
    void    *data;
    void    *pUnkForRelease;
} TEST_STGMEDIUM;

_Static_assert(sizeof(TEST_GUID) == 16, "GUID size");
_Static_assert(sizeof(TEST_FORMATETC) == 32, "Win64 FORMATETC size");
_Static_assert(offsetof(TEST_FORMATETC, dwAspect) == 16, "FORMATETC.dwAspect");
_Static_assert(offsetof(TEST_FORMATETC, lindex) == 20, "FORMATETC.lindex");
_Static_assert(offsetof(TEST_FORMATETC, tymed) == 24, "FORMATETC.tymed");
_Static_assert(sizeof(TEST_STGMEDIUM) == 24, "Win64 STGMEDIUM size");

static const TEST_GUID G_IID_IUNKNOWN =
    { 0x00000000u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const TEST_GUID G_IID_ICLASSFACTORY =
    { 0x00000001u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const TEST_GUID G_IID_IDATAOBJECT =
    { 0x0000010Eu, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const TEST_GUID G_IID_IPERSISTFILE =
    { 0x0000010Bu, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const TEST_GUID G_CLSID_SHELLLINK =
    { 0x00021401u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const TEST_GUID G_IID_ISHELLLINKW =
    { 0x000214F9u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const TEST_GUID G_IID_ISHELLLINKDATALIST =
    { 0x45E2B4AEu, 0xB1C3u, 0x11D0u, { 0xB9, 0x2F, 0x00, 0xA0, 0xC9, 0x03, 0x12, 0xE1 } };
static const TEST_GUID G_FOLDERID_DESKTOP =
    { 0xB4BFCC3Au, 0xDB2Cu, 0x424Cu, { 0xB0, 0x29, 0x7F, 0xE9, 0x9A, 0x87, 0xC6, 0x41 } };

typedef HRESULT (WINAPI *fn_SHCreateLinksEx)(
    HWND        hwnd,
    void       *punkSite,
    LPCWSTR     pszDir,
    void       *pDataObj,
    UINT        fFlags,
    void      **ppidl,
    UINT        cLinks
);

typedef void *(WINAPI *fn_SHSimpleIDListFromPath)(LPCWSTR);
typedef void *(WINAPI *fn_ILFindChild)(const void *, const void *);
typedef void  (WINAPI *fn_ILFree)(void *);
typedef BOOL  (WINAPI *fn_SHGetPathFromIDListW)(const void *, LPWSTR);
typedef HRESULT (WINAPI *fn_SHCreateDataObject)(
    const void *pidlFolder, UINT cidl, const void *const *apidl,
    void *pdtInner, const TEST_GUID *riid, void **ppv
);
typedef HRESULT (WINAPI *fn_SHGetKnownFolderPath)(
    const TEST_GUID *rfid, DWORD dwFlags, HANDLE hToken, LPWSTR *ppszPath
);

typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoCreateInstance)(
    const TEST_GUID *, void *, DWORD, const TEST_GUID *, void **
);
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(
    const TEST_GUID *, void *, DWORD, DWORD, DWORD *
);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);
typedef void   *(WINAPI *fn_CoTaskMemAlloc)(SIZE_T);
typedef void    (WINAPI *fn_CoTaskMemFree)(void *);

/* Minimal COM interface vtables for inspecting persisted .lnk via built-in CLSID_ShellLink. */
typedef struct IUnkVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const TEST_GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
} IUnkVtbl;

typedef struct IPersistFileVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const TEST_GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetClassID)(void *, TEST_GUID *);
    HRESULT (WINAPI *IsDirty)(void *);
    HRESULT (WINAPI *Load)(void *, LPCWSTR, DWORD);
    HRESULT (WINAPI *Save)(void *, LPCWSTR, BOOL);
    HRESULT (WINAPI *SaveCompleted)(void *, LPCWSTR);
    HRESULT (WINAPI *GetCurFile)(void *, LPWSTR *);
} IPersistFileVtbl;

typedef struct IShellLinkWVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const TEST_GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetPath)(void *, LPWSTR, int, void *, DWORD);
    HRESULT (WINAPI *GetIDList)(void *, void **);
    HRESULT (WINAPI *SetIDList)(void *, const void *);
    HRESULT (WINAPI *GetDescription)(void *, LPWSTR, int);
    HRESULT (WINAPI *SetDescription)(void *, LPCWSTR);
    HRESULT (WINAPI *GetWorkingDirectory)(void *, LPWSTR, int);
    HRESULT (WINAPI *SetWorkingDirectory)(void *, LPCWSTR);
    HRESULT (WINAPI *GetArguments)(void *, LPWSTR, int);
    HRESULT (WINAPI *SetArguments)(void *, LPCWSTR);
    HRESULT (WINAPI *GetHotkey)(void *, WORD *);
    HRESULT (WINAPI *SetHotkey)(void *, WORD);
    HRESULT (WINAPI *GetShowCmd)(void *, int *);
    HRESULT (WINAPI *SetShowCmd)(void *, int);
    HRESULT (WINAPI *GetIconLocation)(void *, LPWSTR, int, int *);
    HRESULT (WINAPI *SetIconLocation)(void *, LPCWSTR, int);
    HRESULT (WINAPI *SetRelativePath)(void *, LPCWSTR, DWORD);
    HRESULT (WINAPI *Resolve)(void *, HWND, DWORD);
    HRESULT (WINAPI *SetPath)(void *, LPCWSTR);
} IShellLinkWVtbl;

typedef struct IShellLinkDataListVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const TEST_GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *AddDataBlock)(void *, void *);
    HRESULT (WINAPI *CopyDataBlock)(void *, DWORD, void **);
    HRESULT (WINAPI *RemoveDataBlock)(void *, DWORD);
    HRESULT (WINAPI *GetFlags)(void *, DWORD *);
    HRESULT (WINAPI *SetFlags)(void *, DWORD);
} IShellLinkDataListVtbl;

typedef struct IClassFactoryVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const TEST_GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *CreateInstance)(void *, void *, const TEST_GUID *, void **);
    HRESULT (WINAPI *LockServer)(void *, BOOL);
} IClassFactoryVtbl;

typedef struct IDataObjectVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const TEST_GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetData)(void *, const TEST_FORMATETC *, TEST_STGMEDIUM *);
} IDataObjectVtbl;

static int guid_eq(const TEST_GUID *a, const TEST_GUID *b) {
    return a && b && memcmp(a, b, sizeof(TEST_GUID)) == 0;
}

static fn_CoTaskMemAlloc g_CoTaskMemAlloc = NULL;

/* ------------------------------------------------------------------------- */
/* Custom guest IDataObject for malformed CIDA, empty cidl=0, and bad TYMED  */
/* ------------------------------------------------------------------------- */
typedef struct RawDataObj {
    const IDataObjectVtbl *vtbl;
    LONG     refs;
    uint32_t tymed;
    BYTE     bytes[64];
    size_t   len;
} RawDataObj;

static HRESULT WINAPI rdo_qi(void *iface, const TEST_GUID *riid, void **ppv) {
    RawDataObj *self = (RawDataObj *)iface;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &G_IID_IUNKNOWN) || guid_eq(riid, &G_IID_IDATAOBJECT)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI rdo_addref(void *iface) {
    return (ULONG)InterlockedIncrement(&((RawDataObj *)iface)->refs);
}

static ULONG WINAPI rdo_release(void *iface) {
    return (ULONG)InterlockedDecrement(&((RawDataObj *)iface)->refs);
}

static HRESULT WINAPI rdo_get_data(
    void *iface, const TEST_FORMATETC *fe, TEST_STGMEDIUM *med
) {
    RawDataObj *self = (RawDataObj *)iface;
    (void)fe;
    if (!med) return E_POINTER;
    med->tymed = self->tymed;
    med->data = NULL;
    med->pUnkForRelease = NULL;
    if (self->tymed != 1u) {
        return S_OK;
    }
    HGLOBAL hg = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, self->len ? self->len : 1u);
    if (!hg) return E_OUTOFMEMORY;
    void *p = GlobalLock(hg);
    if (!p) {
        GlobalFree(hg);
        return E_OUTOFMEMORY;
    }
    if (self->len) memcpy(p, self->bytes, self->len);
    GlobalUnlock(hg);
    med->data = hg;
    return S_OK;
}

static const IDataObjectVtbl g_rdo_vtbl = { rdo_qi, rdo_addref, rdo_release, rdo_get_data };

/* ------------------------------------------------------------------------- */
/* Custom guest CLSID_ShellLink server registered via CoRegisterClassObject  */
/* ------------------------------------------------------------------------- */
static const char GUEST_PAYLOAD[] = "GUEST_CLSID_SHELLLINK_PAYLOAD_213";

typedef struct GuestLinkStats {
    LONG  set_idlist_calls;
    LONG  set_workdir_calls;
    LONG  set_flags_calls;
    LONG  save_calls;
    LONG  get_cur_calls;
    DWORD last_flags;
    LONG  fail_on_save_n;
    int   bad_cur_file;
    WCHAR last_workdir[MAX_PATH];
} GuestLinkStats;

typedef struct GuestLinkObj {
    const IShellLinkWVtbl        *sl_vtbl;
    const IShellLinkDataListVtbl *dl_vtbl;
    const IPersistFileVtbl       *pf_vtbl;
    LONG            refs;
    GuestLinkStats *stats;
    WCHAR           cur_file[MAX_PATH];
} GuestLinkObj;

typedef struct GuestLinkFactory {
    const IClassFactoryVtbl *vtbl;
    LONG            refs;
    GuestLinkStats *stats;
} GuestLinkFactory;

static GuestLinkObj *gl_from_sl(void *p) { return (GuestLinkObj *)p; }
static GuestLinkObj *gl_from_dl(void *p) {
    return (GuestLinkObj *)((BYTE *)p - offsetof(GuestLinkObj, dl_vtbl));
}
static GuestLinkObj *gl_from_pf(void *p) {
    return (GuestLinkObj *)((BYTE *)p - offsetof(GuestLinkObj, pf_vtbl));
}

static HRESULT gl_qi_common(GuestLinkObj *obj, const TEST_GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &G_IID_IUNKNOWN) || guid_eq(riid, &G_IID_ISHELLLINKW)) {
        *ppv = &obj->sl_vtbl;
    } else if (guid_eq(riid, &G_IID_ISHELLLINKDATALIST)) {
        *ppv = &obj->dl_vtbl;
    } else if (guid_eq(riid, &G_IID_IPERSISTFILE)) {
        *ppv = &obj->pf_vtbl;
    } else {
        return E_NOINTERFACE;
    }
    InterlockedIncrement(&obj->refs);
    return S_OK;
}

static ULONG gl_rel_common(GuestLinkObj *obj) {
    LONG n = InterlockedDecrement(&obj->refs);
    if (n == 0) {
        HeapFree(GetProcessHeap(), 0, obj);
    }
    return (ULONG)n;
}

static HRESULT WINAPI gl_sl_qi(void *p, const TEST_GUID *r, void **o) { return gl_qi_common(gl_from_sl(p), r, o); }
static ULONG   WINAPI gl_sl_add(void *p) { return (ULONG)InterlockedIncrement(&gl_from_sl(p)->refs); }
static ULONG   WINAPI gl_sl_rel(void *p) { return gl_rel_common(gl_from_sl(p)); }
static HRESULT WINAPI gl_sl_unimpl(void *p) { (void)p; return E_NOTIMPL; }
static HRESULT WINAPI gl_sl_set_idlist(void *p, const void *pidl) {
    if (!pidl) return E_INVALIDARG;
    InterlockedIncrement(&gl_from_sl(p)->stats->set_idlist_calls);
    return S_OK;
}
static HRESULT WINAPI gl_sl_set_workdir(void *p, LPCWSTR dir) {
    GuestLinkObj *obj = gl_from_sl(p);
    InterlockedIncrement(&obj->stats->set_workdir_calls);
    if (dir) {
        wcsncpy(obj->stats->last_workdir, dir, MAX_PATH - 1);
        obj->stats->last_workdir[MAX_PATH - 1] = 0;
    }
    return S_OK;
}

static HRESULT WINAPI gl_dl_qi(void *p, const TEST_GUID *r, void **o) { return gl_qi_common(gl_from_dl(p), r, o); }
static ULONG   WINAPI gl_dl_add(void *p) { return (ULONG)InterlockedIncrement(&gl_from_dl(p)->refs); }
static ULONG   WINAPI gl_dl_rel(void *p) { return gl_rel_common(gl_from_dl(p)); }
static HRESULT WINAPI gl_dl_get_flags(void *p, DWORD *out) {
    if (!out) return E_POINTER;
    *out = gl_from_dl(p)->stats->last_flags;
    return S_OK;
}
static HRESULT WINAPI gl_dl_set_flags(void *p, DWORD flags) {
    GuestLinkObj *obj = gl_from_dl(p);
    InterlockedIncrement(&obj->stats->set_flags_calls);
    obj->stats->last_flags = flags;
    return S_OK;
}

static HRESULT WINAPI gl_pf_qi(void *p, const TEST_GUID *r, void **o) { return gl_qi_common(gl_from_pf(p), r, o); }
static ULONG   WINAPI gl_pf_add(void *p) { return (ULONG)InterlockedIncrement(&gl_from_pf(p)->refs); }
static ULONG   WINAPI gl_pf_rel(void *p) { return gl_rel_common(gl_from_pf(p)); }
static HRESULT WINAPI gl_pf_save(void *p, LPCWSTR path, BOOL fRemember) {
    (void)fRemember;
    GuestLinkObj *obj = gl_from_pf(p);
    LONG call_n = InterlockedIncrement(&obj->stats->save_calls);
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) return E_FAIL;
    DWORD written = 0;
    BOOL ok = WriteFile(h, GUEST_PAYLOAD, (DWORD)(sizeof(GUEST_PAYLOAD) - 1), &written, NULL);
    CloseHandle(h);
    if (!ok || written != (DWORD)(sizeof(GUEST_PAYLOAD) - 1)) return E_FAIL;
    /* Fail after creating the file to exercise cleanup of partially saved links. */
    if (call_n == obj->stats->fail_on_save_n) return E_FAIL;
    wcsncpy(obj->cur_file, path, MAX_PATH - 1);
    obj->cur_file[MAX_PATH - 1] = 0;
    return S_OK;
}
static HRESULT WINAPI gl_pf_get_cur(void *p, LPWSTR *out) {
    GuestLinkObj *obj = gl_from_pf(p);
    if (!out) return E_POINTER;
    InterlockedIncrement(&obj->stats->get_cur_calls);
    if (obj->stats->bad_cur_file == 2) {
        *out = NULL;
        return S_OK;
    }
    const WCHAR *src = obj->stats->bad_cur_file
        ? L"C:\\Windows\\System32\\escaped.lnk"
        : obj->cur_file;
    size_t cch = wcslen(src) + 1u;
    WCHAR *buf = (WCHAR *)g_CoTaskMemAlloc(cch * sizeof(WCHAR));
    if (!buf) return E_OUTOFMEMORY;
    memcpy(buf, src, cch * sizeof(WCHAR));
    *out = buf;
    return S_OK;
}

static const IShellLinkWVtbl g_gl_sl_vtbl = {
    gl_sl_qi, gl_sl_add, gl_sl_rel,
    (HRESULT (WINAPI *)(void *, LPWSTR, int, void *, DWORD))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, void **))(void *)gl_sl_unimpl,
    gl_sl_set_idlist,
    (HRESULT (WINAPI *)(void *, LPWSTR, int))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, LPCWSTR))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, LPWSTR, int))(void *)gl_sl_unimpl,
    gl_sl_set_workdir,
    (HRESULT (WINAPI *)(void *, LPWSTR, int))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, LPCWSTR))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, WORD *))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, WORD))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, int *))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, int))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, LPWSTR, int, int *))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, LPCWSTR, int))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, LPCWSTR, DWORD))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, HWND, DWORD))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, LPCWSTR))(void *)gl_sl_unimpl,
};

static const IShellLinkDataListVtbl g_gl_dl_vtbl = {
    gl_dl_qi, gl_dl_add, gl_dl_rel,
    (HRESULT (WINAPI *)(void *, void *))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, DWORD, void **))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, DWORD))(void *)gl_sl_unimpl,
    gl_dl_get_flags,
    gl_dl_set_flags,
};

static const IPersistFileVtbl g_gl_pf_vtbl = {
    gl_pf_qi, gl_pf_add, gl_pf_rel,
    (HRESULT (WINAPI *)(void *, TEST_GUID *))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *))(void *)gl_sl_unimpl,
    (HRESULT (WINAPI *)(void *, LPCWSTR, DWORD))(void *)gl_sl_unimpl,
    gl_pf_save,
    (HRESULT (WINAPI *)(void *, LPCWSTR))(void *)gl_sl_unimpl,
    gl_pf_get_cur,
};

static HRESULT WINAPI gl_cf_qi(void *p, const TEST_GUID *r, void **o) {
    GuestLinkFactory *f = (GuestLinkFactory *)p;
    if (!o) return E_POINTER;
    *o = NULL;
    if (guid_eq(r, &G_IID_IUNKNOWN) || guid_eq(r, &G_IID_ICLASSFACTORY)) {
        InterlockedIncrement(&f->refs);
        *o = f;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gl_cf_add(void *p) { return (ULONG)InterlockedIncrement(&((GuestLinkFactory *)p)->refs); }
static ULONG WINAPI gl_cf_rel(void *p) { return (ULONG)InterlockedDecrement(&((GuestLinkFactory *)p)->refs); }
static HRESULT WINAPI gl_cf_create(void *p, void *outer, const TEST_GUID *riid, void **ppv) {
    if (outer) return (HRESULT)0x80040110L;
    GuestLinkFactory *f = (GuestLinkFactory *)p;
    GuestLinkObj *obj = (GuestLinkObj *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(GuestLinkObj));
    if (!obj) return E_OUTOFMEMORY;
    obj->sl_vtbl = &g_gl_sl_vtbl;
    obj->dl_vtbl = &g_gl_dl_vtbl;
    obj->pf_vtbl = &g_gl_pf_vtbl;
    obj->refs = 1;
    obj->stats = f->stats;
    HRESULT hr = gl_qi_common(obj, riid, ppv);
    gl_rel_common(obj);
    return hr;
}
static HRESULT WINAPI gl_cf_lock(void *p, BOOL fLock) { (void)p; (void)fLock; return S_OK; }

static const IClassFactoryVtbl g_gl_cf_vtbl = {
    gl_cf_qi, gl_cf_add, gl_cf_rel, gl_cf_create, gl_cf_lock
};

/* ------------------------------------------------------------------------- */
/* File & directory helpers                                                  */
/* ------------------------------------------------------------------------- */
static int write_text_file(LPCWSTR path, const char *text) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    DWORD len = (DWORD)strlen(text);
    BOOL ok = WriteFile(h, text, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

static DWORD read_file_bytes(LPCWSTR path, BYTE *buf, DWORD cap) {
    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD got = 0;
    BOOL ok = ReadFile(h, buf, cap, &got, NULL);
    CloseHandle(h);
    return ok ? got : 0;
}

static int count_dir_entries(LPCWSTR dir) {
    WCHAR pat[MAX_PATH];
    swprintf(pat, MAX_PATH, L"%ls\\*", dir);
    pat[MAX_PATH - 1] = 0;
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(pat, &fd);
    if (h == INVALID_HANDLE_VALUE) return 0;
    int count = 0;
    do {
        if (wcscmp(fd.cFileName, L".") != 0 && wcscmp(fd.cFileName, L"..") != 0) {
            count++;
        }
    } while (FindNextFileW(h, &fd));
    FindClose(h);
    return count;
}

static void delete_dir_files(LPCWSTR dir) {
    WCHAR pat[MAX_PATH];
    swprintf(pat, MAX_PATH, L"%ls\\*", dir);
    pat[MAX_PATH - 1] = 0;
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(pat, &fd);
    if (h == INVALID_HANDLE_VALUE) return;
    do {
        if (wcscmp(fd.cFileName, L".") != 0 && wcscmp(fd.cFileName, L"..") != 0) {
            WCHAR item[MAX_PATH];
            swprintf(item, MAX_PATH, L"%ls\\%ls", dir, fd.cFileName);
            item[MAX_PATH - 1] = 0;
            if (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) {
                RemoveDirectoryW(item);
            } else {
                DeleteFileW(item);
            }
        }
    } while (FindNextFileW(h, &fd));
    FindClose(h);
}

static int inspect_lnk(
    fn_CoCreateInstance pCoCreateInstance,
    fn_SHGetPathFromIDListW pSHGetPathFromIDListW,
    fn_ILFree pILFree,
    LPCWSTR lnk_path,
    WCHAR *out_target,
    WCHAR *out_workdir,
    DWORD *out_flags
) {
    void *pf_raw = NULL;
    if (pCoCreateInstance(&G_CLSID_SHELLLINK, NULL, 1u, &G_IID_IPERSISTFILE, &pf_raw) != S_OK || !pf_raw) {
        return 0;
    }
    const IPersistFileVtbl *pfv = *(const IPersistFileVtbl *const *)pf_raw;
    if (pfv->Load(pf_raw, lnk_path, 0) != S_OK) {
        pfv->Release(pf_raw);
        return 0;
    }

    void *sl_raw = NULL;
    if (pfv->QueryInterface(pf_raw, &G_IID_ISHELLLINKW, &sl_raw) != S_OK || !sl_raw) {
        pfv->Release(pf_raw);
        return 0;
    }
    const IShellLinkWVtbl *slv = *(const IShellLinkWVtbl *const *)sl_raw;
    void *pidl = NULL;
    if (slv->GetIDList(sl_raw, &pidl) != S_OK || !pidl) {
        slv->Release(sl_raw);
        pfv->Release(pf_raw);
        return 0;
    }
    out_target[0] = 0;
    BOOL got_path = pSHGetPathFromIDListW(pidl, out_target);
    pILFree(pidl);
    if (!got_path) {
        slv->Release(sl_raw);
        pfv->Release(pf_raw);
        return 0;
    }
    out_workdir[0] = 0;
    if (slv->GetWorkingDirectory(sl_raw, out_workdir, MAX_PATH) != S_OK) {
        slv->Release(sl_raw);
        pfv->Release(pf_raw);
        return 0;
    }

    void *dl_raw = NULL;
    if (pfv->QueryInterface(pf_raw, &G_IID_ISHELLLINKDATALIST, &dl_raw) != S_OK || !dl_raw) {
        slv->Release(sl_raw);
        pfv->Release(pf_raw);
        return 0;
    }
    const IShellLinkDataListVtbl *dlv = *(const IShellLinkDataListVtbl *const *)dl_raw;
    DWORD flags = 0;
    if (dlv->GetFlags(dl_raw, &flags) != S_OK) {
        dlv->Release(dl_raw);
        slv->Release(sl_raw);
        pfv->Release(pf_raw);
        return 0;
    }
    *out_flags = flags;
    dlv->Release(dl_raw);
    slv->Release(sl_raw);
    pfv->Release(pf_raw);
    return 1;
}

static void *make_selection(
    fn_SHSimpleIDListFromPath pSimple,
    fn_ILFindChild pFindChild,
    fn_ILFree pILFree,
    fn_SHCreateDataObject pCreateDO,
    LPCWSTR parent_path,
    const LPCWSTR *items,
    UINT count
) {
    void *parent = pSimple(parent_path);
    if (!parent) return NULL;
    void *fulls[4] = {0};
    const void *children[4] = {0};
    for (UINT i = 0; i < count; i++) {
        fulls[i] = pSimple(items[i]);
        if (!fulls[i]) return NULL;
        children[i] = pFindChild(parent, fulls[i]);
        if (!children[i]) return NULL;
    }
    void *dobj = NULL;
    HRESULT hr = pCreateDO(parent, count, children, NULL, &G_IID_IDATAOBJECT, &dobj);
    for (UINT i = 0; i < count; i++) pILFree(fulls[i]);
    pILFree(parent);
    return (hr == S_OK) ? dobj : NULL;
}

int main(void) {
    HMODULE ws    = LoadLibraryW(L"windows.storage.dll");
    HMODULE sh32  = LoadLibraryW(L"shell32.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(ws && sh32 && ole32);

    /* Strict ordinal-only export verification (#898 present, named absent). */
    fn_SHCreateLinksEx pSHCreateLinksEx =
        (fn_SHCreateLinksEx)(void *)GetProcAddress(ws, (LPCSTR)(ULONG_PTR)898);
    CHECK(pSHCreateLinksEx != NULL);
    CHECK(GetProcAddress(ws, "SHCreateLinksEx") == NULL);

    BIND(sh32,  fn_SHSimpleIDListFromPath, SHSimpleIDListFromPath);
    BIND(sh32,  fn_ILFindChild,            ILFindChild);
    BIND(sh32,  fn_ILFree,                 ILFree);
    BIND(sh32,  fn_SHGetPathFromIDListW,   SHGetPathFromIDListW);
    BIND(sh32,  fn_SHCreateDataObject,     SHCreateDataObject);
    BIND(sh32,  fn_SHGetKnownFolderPath,   SHGetKnownFolderPath);

    BIND(ole32, fn_CoInitializeEx,         CoInitializeEx);
    BIND(ole32, fn_CoUninitialize,         CoUninitialize);
    BIND(ole32, fn_CoCreateInstance,       CoCreateInstance);
    BIND(ole32, fn_CoRegisterClassObject,  CoRegisterClassObject);
    BIND(ole32, fn_CoRevokeClassObject,    CoRevokeClassObject);
    BIND(ole32, fn_CoTaskMemAlloc,         CoTaskMemAlloc);
    BIND(ole32, fn_CoTaskMemFree,          CoTaskMemFree);
    g_CoTaskMemAlloc = p_CoTaskMemAlloc;

    HRESULT hr_co = p_CoInitializeEx(NULL, 2u /* COINIT_APARTMENTTHREADED */);
    CHECK(hr_co == S_OK || hr_co == S_FALSE);

    /* Set up isolated guest temp workspace under %TEMP%. */
    WCHAR tmp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);
    while (tlen > 0 && (tmp_root[tlen - 1] == L'\\' || tmp_root[tlen - 1] == L'/')) {
        tmp_root[--tlen] = 0;
    }

    WCHAR base_dir[MAX_PATH], out_dir[MAX_PATH], copy_dir[MAX_PATH], custom_dir[MAX_PATH];
    WCHAR sub_dir[MAX_PATH], file_a[MAX_PATH], file_b[MAX_PATH];
    DWORD pid = GetCurrentProcessId();
    swprintf(base_dir,   MAX_PATH, L"%ls\\links213_%lu",       tmp_root, (unsigned long)pid);
    swprintf(out_dir,    MAX_PATH, L"%ls\\Out",                base_dir);
    swprintf(copy_dir,   MAX_PATH, L"%ls\\CopyOut",            base_dir);
    swprintf(custom_dir, MAX_PATH, L"%ls\\CustomOut",          base_dir);
    swprintf(sub_dir,    MAX_PATH, L"%ls\\SubDir",             base_dir);
    swprintf(file_a,     MAX_PATH, L"%ls\\alpha.txt",          base_dir);
    swprintf(file_b,     MAX_PATH, L"%ls\\beta.txt",           base_dir);

    CreateDirectoryW(base_dir,   NULL);
    CreateDirectoryW(out_dir,    NULL);
    CreateDirectoryW(copy_dir,   NULL);
    CreateDirectoryW(custom_dir, NULL);
    CreateDirectoryW(sub_dir,    NULL);
    CHECK(write_text_file(file_a, "alpha-guest-213"));
    CHECK(write_text_file(file_b, "beta-guest-213"));

    /* --------------------------------------------------------------------- */
    /* 1. Multi-item built-in CLSID_ShellLink + unaligned ABI + reload check */
    /* --------------------------------------------------------------------- */
    const LPCWSTR pair_items[2] = { file_a, sub_dir };
    void *pair_obj = make_selection(
        p_SHSimpleIDListFromPath, p_ILFindChild, p_ILFree, p_SHCreateDataObject,
        base_dir, pair_items, 2
    );
    CHECK(pair_obj != NULL);

    /* Mismatched cLinks must fail with E_INVALIDARG and create zero files. */
    void *one_slot = (void *)(uintptr_t)0x1234;
    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, pair_obj, 0, &one_slot, 1) == E_INVALIDARG);
    CHECK(count_dir_entries(out_dir) == 0);

    /* Odd-aligned pszDir and odd-aligned ppidl[2] with surrounding canaries. */
    BYTE raw_dir[MAX_PATH * 2 + 4];
    memset(raw_dir, 0x5A, sizeof(raw_dir));
    size_t dir_bytes = (wcslen(out_dir) + 1u) * sizeof(WCHAR);
    memcpy(raw_dir + 1, out_dir, dir_bytes);

    BYTE raw_pidls[2 * sizeof(void *) + 4];
    memset(raw_pidls, 0xA5, sizeof(raw_pidls));

    CHECK(pSHCreateLinksEx(
        NULL, NULL, (LPCWSTR)(void *)(raw_dir + 1), pair_obj, 0,
        (void **)(void *)(raw_pidls + 1), 2
    ) == S_OK);
    CHECK(raw_pidls[0] == 0xA5 && raw_pidls[1 + 2 * sizeof(void *)] == 0xA5);

    void *pidl0 = NULL, *pidl1 = NULL;
    memcpy(&pidl0, raw_pidls + 1, sizeof(void *));
    memcpy(&pidl1, raw_pidls + 1 + sizeof(void *), sizeof(void *));
    CHECK(pidl0 != NULL && pidl1 != NULL);

    WCHAR lnk0[MAX_PATH], lnk1[MAX_PATH];
    CHECK(p_SHGetPathFromIDListW(pidl0, lnk0));
    CHECK(p_SHGetPathFromIDListW(pidl1, lnk1));
    p_ILFree(pidl0);
    p_ILFree(pidl1);
    CHECK(_wcsicmp(lnk0, lnk1) != 0);

    WCHAR t0[MAX_PATH], wd0[MAX_PATH], t1[MAX_PATH], wd1[MAX_PATH];
    DWORD fl0 = 0, fl1 = 0;
    CHECK(inspect_lnk(p_CoCreateInstance, p_SHGetPathFromIDListW, p_ILFree, lnk0, t0, wd0, &fl0));
    CHECK(_wcsicmp(t0, file_a) == 0);
    CHECK(_wcsicmp(wd0, base_dir) == 0);
    CHECK((fl0 & SLDF_ENABLE_TARGET_METADATA) != 0);
    CHECK((fl0 & SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING) == 0);

    CHECK(inspect_lnk(p_CoCreateInstance, p_SHGetPathFromIDListW, p_ILFree, lnk1, t1, wd1, &fl1));
    CHECK(_wcsicmp(t1, sub_dir) == 0);
    CHECK(wd1[0] == 0);
    CHECK((fl1 & SLDF_ENABLE_TARGET_METADATA) != 0);

    /* --------------------------------------------------------------------- */
    /* 2. Non-destructive SHCLF_NOUNIQUE, unique sibling, and flag bits      */
    /* --------------------------------------------------------------------- */
    BYTE orig_lnk[8192];
    DWORD orig_len = read_file_bytes(lnk0, orig_lnk, sizeof(orig_lnk));
    CHECK(orig_len >= 0x4Cu);

    const LPCWSTR one_item[1] = { file_a };
    void *single_obj = make_selection(
        p_SHSimpleIDListFromPath, p_ILFindChild, p_ILFree, p_SHCreateDataObject,
        base_dir, one_item, 1
    );
    CHECK(single_obj != NULL);

    /* SHCLF_NOUNIQUE must refuse to clobber existing lnk0. */
    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, single_obj, SHCLF_NOUNIQUE, NULL, 0) == HR_ALREADY_EXISTS);
    BYTE after_lnk[8192];
    DWORD after_len = read_file_bytes(lnk0, after_lnk, sizeof(after_lnk));
    CHECK(after_len == orig_len && memcmp(orig_lnk, after_lnk, orig_len) == 0);

    /* Without SHCLF_NOUNIQUE, generates a distinct unique .lnk filename. */
    void *pidl_uniq = NULL;
    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, single_obj, 0, &pidl_uniq, 1) == S_OK);
    CHECK(pidl_uniq != NULL);
    WCHAR lnk_uniq[MAX_PATH];
    CHECK(p_SHGetPathFromIDListW(pidl_uniq, lnk_uniq));
    p_ILFree(pidl_uniq);
    CHECK(_wcsicmp(lnk_uniq, lnk0) != 0);

    /* SHCLF_PREFIXNAME | SHCLF_NOTARGETMETADATA | SHCLF_NOLOCNAME | SHCLF_DISABLEKNOWNFOLDERTRACKING */
    void *pidl_pref = NULL;
    CHECK(pSHCreateLinksEx(
        NULL, NULL, out_dir, single_obj,
        SHCLF_PREFIXNAME | SHCLF_NOTARGETMETADATA | SHCLF_NOLOCNAME | SHCLF_DISABLEKNOWNFOLDERTRACKING,
        &pidl_pref, 1
    ) == S_OK);
    WCHAR lnk_pref[MAX_PATH];
    CHECK(p_SHGetPathFromIDListW(pidl_pref, lnk_pref));
    p_ILFree(pidl_pref);
    CHECK(wcsstr(lnk_pref, L"Shortcut to ") != NULL);
    WCHAR tp[MAX_PATH], wdp[MAX_PATH];
    DWORD flp = 0;
    CHECK(inspect_lnk(p_CoCreateInstance, p_SHGetPathFromIDListW, p_ILFree, lnk_pref, tp, wdp, &flp));
    CHECK((flp & SLDF_ENABLE_TARGET_METADATA) == 0);
    CHECK((flp & SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING) != 0);

    /* --------------------------------------------------------------------- */
    /* 3. Copying an existing .lnk target (fMustCopy path)                   */
    /* --------------------------------------------------------------------- */
    const LPCWSTR lnk_item[1] = { lnk0 };
    void *lnk_obj = make_selection(
        p_SHSimpleIDListFromPath, p_ILFindChild, p_ILFree, p_SHCreateDataObject,
        out_dir, lnk_item, 1
    );
    CHECK(lnk_obj != NULL);
    void *pidl_copy = NULL;
    CHECK(pSHCreateLinksEx(NULL, NULL, copy_dir, lnk_obj, 0, &pidl_copy, 1) == S_OK);
    WCHAR lnk_copy[MAX_PATH];
    CHECK(p_SHGetPathFromIDListW(pidl_copy, lnk_copy));
    p_ILFree(pidl_copy);
    BYTE copied_bytes[8192];
    DWORD copied_len = read_file_bytes(lnk_copy, copied_bytes, sizeof(copied_bytes));
    CHECK(copied_len == orig_len && memcmp(orig_lnk, copied_bytes, orig_len) == 0);

    /* --------------------------------------------------------------------- */
    /* 4. SHCLF_CREATEONDESKTOP (0x02) & SHCLF_USETARGETDIR (0x06)           */
    /* --------------------------------------------------------------------- */
    void *pidl_desk = NULL;
    CHECK(pSHCreateLinksEx(NULL, NULL, NULL, single_obj, SHCLF_CREATEONDESKTOP, &pidl_desk, 1) == S_OK);
    CHECK(pidl_desk != NULL);
    WCHAR lnk_desk[MAX_PATH];
    CHECK(p_SHGetPathFromIDListW(pidl_desk, lnk_desk));
    p_ILFree(pidl_desk);
    LPWSTR desktop_dir = NULL;
    CHECK(p_SHGetKnownFolderPath(&G_FOLDERID_DESKTOP, 0x8000u, NULL, &desktop_dir) == S_OK && desktop_dir);
    CHECK(_wcsnicmp(lnk_desk, desktop_dir, wcslen(desktop_dir)) == 0);
    p_CoTaskMemFree(desktop_dir);
    WCHAR td[MAX_PATH], wdd[MAX_PATH];
    DWORD fld = 0;
    CHECK(inspect_lnk(p_CoCreateInstance, p_SHGetPathFromIDListW, p_ILFree, lnk_desk, td, wdd, &fld));
    CHECK(_wcsicmp(td, file_a) == 0);
    CHECK(DeleteFileW(lnk_desk));

    /* 0x02 | 0x04 with missing pszDir must fail without falling back to Desktop. */
    WCHAR missing_dir[MAX_PATH];
    swprintf(missing_dir, MAX_PATH, L"%ls\\NoSuchDir", base_dir);
    CHECK(pSHCreateLinksEx(
        NULL, NULL, missing_dir, single_obj,
        SHCLF_CREATEONDESKTOP | SHCLF_USETARGETDIR, NULL, 0
    ) == HR_PATH_NOT_FOUND);

    /* --------------------------------------------------------------------- */
    /* 5. Guest-registered CLSID_ShellLink via CoRegisterClassObject         */
    /* --------------------------------------------------------------------- */
    GuestLinkStats stats;
    memset(&stats, 0, sizeof(stats));
    GuestLinkFactory factory = { &g_gl_cf_vtbl, 1, &stats };
    DWORD cookie = 0;
    CHECK(p_CoRegisterClassObject(&G_CLSID_SHELLLINK, &factory, 1u, 1u, &cookie) == S_OK);

    const LPCWSTR two_files[2] = { file_a, file_b };
    void *two_obj = make_selection(
        p_SHSimpleIDListFromPath, p_ILFindChild, p_ILFree, p_SHCreateDataObject,
        base_dir, two_files, 2
    );
    CHECK(two_obj != NULL);

    /* 5a. Fail on 2nd item Save -> transactional rollback leaves custom_dir empty. */
    stats.fail_on_save_n = 2;
    void *custom_pidls[2] = { (void *)(uintptr_t)1, (void *)(uintptr_t)2 };
    CHECK(pSHCreateLinksEx(NULL, NULL, custom_dir, two_obj, 0, custom_pidls, 2) == E_FAIL);
    CHECK(custom_pidls[0] == NULL && custom_pidls[1] == NULL);
    CHECK(count_dir_entries(custom_dir) == 0);

    /* 5b. Hostile GetCurFile outside destination dir -> rejected cleanly. */
    stats.fail_on_save_n = 0;
    stats.bad_cur_file = 1;
    CHECK(pSHCreateLinksEx(NULL, NULL, custom_dir, two_obj, 0, custom_pidls, 2) == HR_ACCESS_DENIED);
    CHECK(count_dir_entries(custom_dir) == 0);
    stats.bad_cur_file = 2;
    CHECK(pSHCreateLinksEx(NULL, NULL, custom_dir, two_obj, 0, custom_pidls, 2) == HR_ACCESS_DENIED);
    CHECK(count_dir_entries(custom_dir) == 0);

    /* 5c. Positive 2-item dispatch through guest CLSID_ShellLink. */
    memset(&stats, 0, sizeof(stats));
    CHECK(pSHCreateLinksEx(
        NULL, NULL, custom_dir, two_obj, SHCLF_DISABLEKNOWNFOLDERTRACKING, custom_pidls, 2
    ) == S_OK);
    CHECK(stats.set_idlist_calls == 2);
    CHECK(stats.set_workdir_calls == 2);
    CHECK(stats.set_flags_calls == 4);
    CHECK(stats.save_calls == 2);
    CHECK(stats.get_cur_calls == 2);
    CHECK(stats.last_flags == (SLDF_ENABLE_TARGET_METADATA | SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING));
    CHECK(_wcsicmp(stats.last_workdir, base_dir) == 0);

    for (int i = 0; i < 2; i++) {
        CHECK(custom_pidls[i] != NULL);
        WCHAR pth[MAX_PATH];
        CHECK(p_SHGetPathFromIDListW(custom_pidls[i], pth));
        p_ILFree(custom_pidls[i]);
        BYTE payload[64] = {0};
        DWORD plen = read_file_bytes(pth, payload, sizeof(payload));
        CHECK(plen == (DWORD)(sizeof(GUEST_PAYLOAD) - 1));
        CHECK(memcmp(payload, GUEST_PAYLOAD, plen) == 0);
    }

    CHECK(p_CoRevokeClassObject(cookie) == S_OK);

    /* --------------------------------------------------------------------- */
    /* 6. Malformed CIDA, empty cidl=0, bad TYMED, invalid args, guard pages */
    /* --------------------------------------------------------------------- */
    RawDataObj bad_cida;
    memset(&bad_cida, 0, sizeof(bad_cida));
    bad_cida.vtbl = &g_rdo_vtbl;
    bad_cida.refs = 1;
    bad_cida.tymed = 1u;
    uint32_t hdr[3] = { 1u, 12u, 999u };
    memcpy(bad_cida.bytes, hdr, sizeof(hdr));
    bad_cida.len = 16u;
    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, &bad_cida, 0, NULL, 0) == E_INVALIDARG);

    RawDataObj empty_cida;
    memset(&empty_cida, 0, sizeof(empty_cida));
    empty_cida.vtbl = &g_rdo_vtbl;
    empty_cida.refs = 1;
    empty_cida.tymed = 1u;
    empty_cida.len = 8u;
    void *empty_slot = NULL;
    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, &empty_cida, 0, &empty_slot, 1) == E_INVALIDARG);
    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, &empty_cida, 0, &empty_slot, 0) == S_OK);

    RawDataObj bad_tymed;
    memset(&bad_tymed, 0, sizeof(bad_tymed));
    bad_tymed.vtbl = &g_rdo_vtbl;
    bad_tymed.refs = 1;
    bad_tymed.tymed = 4u; /* TYMED_ISTREAM */
    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, &bad_tymed, 0, NULL, 0) == HR_DV_E_TYMED);

    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, single_obj, 0x0200u, NULL, 0) == E_INVALIDARG);
    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, NULL, 0, NULL, 0) == E_INVALIDARG);
    CHECK(pSHCreateLinksEx(NULL, NULL, NULL, single_obj, 0, NULL, 0) == E_FAIL);

    WCHAR overlong[270];
    overlong[0] = L'C';
    overlong[1] = L':';
    overlong[2] = L'\\';
    for (int i = 3; i < 268; i++) overlong[i] = L'a';
    overlong[268] = 0;
    CHECK(pSHCreateLinksEx(NULL, NULL, overlong, single_obj, 0, NULL, 0) == HR_INSUFFICIENT_BUFFER);

    /* 0x4000-stride PAGE_NOACCESS guard boundary tests. */
    BYTE *guard_base = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_base != NULL);
    DWORD old_prot = 0;
    BYTE *guard_page = guard_base + PAGE_STRIDE;
    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(pSHCreateLinksEx(NULL, NULL, (LPCWSTR)(void *)guard_page, single_obj, 0, NULL, 0) == E_POINTER);
    CHECK(pSHCreateLinksEx(NULL, NULL, out_dir, single_obj, 0, (void **)(void *)guard_page, 1) == E_POINTER);
    CHECK(VirtualFree(guard_base, 0, MEM_RELEASE));

    /* Clean up COM selections and temporary files/directories. */
    (*(const IUnkVtbl *const *)two_obj)->Release(two_obj);
    (*(const IUnkVtbl *const *)lnk_obj)->Release(lnk_obj);
    (*(const IUnkVtbl *const *)single_obj)->Release(single_obj);
    (*(const IUnkVtbl *const *)pair_obj)->Release(pair_obj);

    delete_dir_files(custom_dir);
    delete_dir_files(copy_dir);
    delete_dir_files(out_dir);
    RemoveDirectoryW(custom_dir);
    RemoveDirectoryW(copy_dir);
    RemoveDirectoryW(out_dir);
    RemoveDirectoryW(sub_dir);
    DeleteFileW(file_a);
    DeleteFileW(file_b);
    RemoveDirectoryW(base_dir);

    p_CoUninitialize();
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(sh32));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_links213");
    return 0;
}
