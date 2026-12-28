// Dynamic Win64 guest test for verified WS03 SP2 x64 shdocvw.dll private
// ordinal-only (-noname) export #140 (DragDrop).
//
// Retail PE/PDB evidence:
// - WS03 SP2QFE x64 shdocvw.dll (KB3065822):
//   - #140 DragDrop (RVA 0x12cf50; SP2GDR PDB DragDrop)
//   - _SetPreferredDropEffect (RVA 0x12cdd0; SP2GDR PDB _SetPreferredDropEffect)
// - WS03 SP2GDR x64 shell32.dll (KB2483185):
//   - #88 SHDoDragDrop (RVA 0x1bc420)
// - WS03 SP2QFE x64 browseui.dll (KB3065822) delay-import call sites
//   (0x702a9, 0x9de92, 0xbd233):
//   HRESULT WINAPI DragDrop(HWND hwnd, IShellFolder *psf, LPCITEMIDLIST pidl,
//                           DWORD dwPrefEffect, DWORD *pdwEffect);
//
// Verifies:
// - Private ordinal-only resolution (#140 live; "DragDrop" and "#140" hidden).
// - Nonnull guest IShellFolder + checked single-level child PIDL + real guest
//   IDataObject + "Preferred DropEffect" SetData (matching, non-matching, 0,
//   and SetData failure cleanup) + CLSID_DragDropHelper InitializeFromWindow
//   + guest IDropTarget DragEnter/DragOver/Drop returning genuine
//   DRAGDROP_S_DROP (0x00040100) with masked effects into unaligned output.
// - Cancellation via VK_ESCAPE (DragLeave + DRAGDROP_S_CANCEL + DROPEFFECT_NONE).
// - psf == NULL with guest-local file absolute PIDL and SHID_ROOTED (0x1e)
//   wrapper, verifying real shell IDataObject (CF_HDROP + Preferred DropEffect)
//   delivered to guest IDropTarget::Drop.
// - Output lifetime re-validation (pdwEffect page protected PAGE_READONLY
//   inside Drop -> E_POINTER, sentinel untouched, clean COM Release).
// - Child PIDL lifetime re-validation across GetAttributesOf -> GetUIObjectOf,
//   plus invalid/guard-page pointers, bad guest COM vtables, and uninitialized OLE.
//
// Strictly guest-local; restores cursor/keyboard state and deletes all temp files.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_SIZE_G                 0x4000u

#define G_E_NOTIMPL                 ((HRESULT)0x80004001u)
#define G_E_NOINTERFACE             ((HRESULT)0x80004002u)
#define G_E_POINTER                 ((HRESULT)0x80004003u)
#define G_E_FAIL                    ((HRESULT)0x80004005u)
#define G_E_ACCESSDENIED            ((HRESULT)0x80070005u)
#define G_E_OUTOFMEMORY             ((HRESULT)0x8007000Eu)
#define G_E_INVALIDARG              ((HRESULT)0x80070057u)
#define G_DV_E_FORMATETC            ((HRESULT)0x80040064u)
#define G_CO_E_NOTINITIALIZED       ((HRESULT)0x800401F0u)
#define G_DRAGDROP_S_DROP           ((HRESULT)0x00040100u)
#define G_DRAGDROP_S_CANCEL         ((HRESULT)0x00040101u)

#define G_DROPEFFECT_NONE           0u
#define G_DROPEFFECT_COPY           1u
#define G_DROPEFFECT_MOVE           2u
#define G_DROPEFFECT_LINK           4u
#define G_SFGAO_DROP_MASK           7u
#define G_SFGAO_FILESYSTEM          0x40000000u

#define G_CF_HDROP                  15u
#define G_DVASPECT_CONTENT          1u
#define G_TYMED_HGLOBAL             1u
#define G_CLSCTX_INPROC_SERVER      1u
#define G_REGCLS_MULTIPLEUSE        1u
#define G_GPTR                      0x0040u
#define G_SHID_ROOTED               0x1Eu
#define G_ROOTED_HDR_LEN            0x14u

#define G_WM_KEYDOWN                0x0100u
#define G_VK_LBUTTON                0x01u
#define G_VK_ESCAPE                 0x1Bu
#define G_PM_REMOVE                 0x0001u
#define G_SW_SHOWNOACTIVATE         4
#define G_WS_EX_TOPMOST             0x00000008u
#define G_WS_EX_NOACTIVATE          0x08000000u
#define G_WS_POPUP                  0x80000000u

#define BIND(mod, type, name) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

typedef struct {
    uint16_t cfFormat;
    uint16_t _pad0[3];
    void    *ptd;
    DWORD    dwAspect;
    LONG     lindex;
    DWORD    tymed;
    DWORD    _pad1;
} G_FORMATETC;

typedef struct {
    DWORD  tymed;
    DWORD  _pad0;
    HANDLE hGlobal;
    void  *pUnkForRelease;
} G_STGMEDIUM;

_Static_assert(sizeof(G_FORMATETC) == 32, "Win64 FORMATETC size");
_Static_assert(offsetof(G_FORMATETC, ptd) == 8, "ptd offset");
_Static_assert(offsetof(G_FORMATETC, dwAspect) == 16, "dwAspect offset");
_Static_assert(offsetof(G_FORMATETC, lindex) == 20, "lindex offset");
_Static_assert(offsetof(G_FORMATETC, tymed) == 24, "tymed offset");
_Static_assert(sizeof(G_STGMEDIUM) == 24, "Win64 STGMEDIUM size");
_Static_assert(offsetof(G_STGMEDIUM, hGlobal) == 8, "hGlobal offset");
_Static_assert(offsetof(G_STGMEDIUM, pUnkForRelease) == 16, "pUnkForRelease offset");

typedef HRESULT (WINAPI *fn_DragDrop)(HWND, void *, const void *, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_OleInitialize)(void *);
typedef void    (WINAPI *fn_OleUninitialize)(void);
typedef HRESULT (WINAPI *fn_RegisterDragDrop)(HWND, void *);
typedef HRESULT (WINAPI *fn_RevokeDragDrop)(HWND);
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);
typedef void    (WINAPI *fn_ReleaseStgMedium)(G_STGMEDIUM *);
typedef HRESULT (WINAPI *fn_SHParseDisplayName)(LPCWSTR, void *, void **, DWORD, DWORD *);
typedef void    (WINAPI *fn_ILFree)(void *);
typedef UINT    (WINAPI *fn_DragQueryFileW)(HANDLE, UINT, LPWSTR, UINT);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *fn_ShowWindow)(HWND, int);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_WindowFromPoint)(POINT);
typedef BOOL    (WINAPI *fn_GetCursorPos)(POINT *);
typedef BOOL    (WINAPI *fn_SetCursorPos)(int, int);
typedef BOOL    (WINAPI *fn_GetKeyboardState)(BYTE *);
typedef BOOL    (WINAPI *fn_SetKeyboardState)(const BYTE *);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_PeekMessageW)(MSG *, HWND, UINT, UINT, UINT);
typedef UINT    (WINAPI *fn_RegisterClipboardFormatW)(LPCWSTR);

static const GUID kIidUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidClassFactory =
    { 0x00000001, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidDataObject =
    { 0x0000010E, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidDropTarget =
    { 0x00000122, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidShellFolder =
    { 0x000214E6, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kClsidDragDropHelper =
    { 0x4657278A, 0x411B, 0x11D2, { 0x83, 0x9A, 0x00, 0xC0, 0x4F, 0xD9, 0x18, 0xD0 } };
static const GUID kIidDragSourceHelper =
    { 0xDE5BF786, 0x477A, 0x11D2, { 0x83, 0x9D, 0x00, 0xC0, 0x4F, 0xD9, 0x18, 0xD0 } };

static fn_ReleaseStgMedium  g_ReleaseStgMedium;
static fn_DragQueryFileW    g_DragQueryFileW;
static fn_DefWindowProcW    g_DefWindowProcW;
static fn_GetKeyboardState  g_GetKeyboardState;
static fn_SetKeyboardState  g_SetKeyboardState;
static fn_PostMessageW      g_PostMessageW;
static fn_PeekMessageW      g_PeekMessageW;

static uint16_t g_cf_pref_drop_effect;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static void drain_thread_queue(void) {
    MSG msg;
    while (g_PeekMessageW(&msg, NULL, 0x100u, 0x109u, G_PM_REMOVE)) {}
    while (g_PeekMessageW(&msg, NULL, 0x200u, 0x20eu, G_PM_REMOVE)) {}
}

static LRESULT CALLBACK target_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

// ---- Guest IDataObject ----

typedef struct GuestDataObject GuestDataObject;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestDataObject *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestDataObject *);
    ULONG   (WINAPI *Release)(GuestDataObject *);
    HRESULT (WINAPI *GetData)(GuestDataObject *, const G_FORMATETC *, G_STGMEDIUM *);
    HRESULT (WINAPI *GetDataHere)(GuestDataObject *, const G_FORMATETC *, G_STGMEDIUM *);
    HRESULT (WINAPI *QueryGetData)(GuestDataObject *, const G_FORMATETC *);
    HRESULT (WINAPI *GetCanonicalFormatEtc)(GuestDataObject *, const G_FORMATETC *, G_FORMATETC *);
    HRESULT (WINAPI *SetData)(GuestDataObject *, const G_FORMATETC *, G_STGMEDIUM *, BOOL);
    HRESULT (WINAPI *EnumFormatEtc)(GuestDataObject *, DWORD, void **);
    HRESULT (WINAPI *DAdvise)(GuestDataObject *, const G_FORMATETC *, DWORD, void *, DWORD *);
    HRESULT (WINAPI *DUnadvise)(GuestDataObject *, DWORD);
    HRESULT (WINAPI *EnumDAdvise)(GuestDataObject *, void **);
} GuestDataObjectVtbl;

struct GuestDataObject {
    const GuestDataObjectVtbl *lpVtbl;
    ULONG   refs;
    DWORD   set_data_calls;
    BOOL    has_pref;
    DWORD   pref_effect;
    BOOL    set_data_valid_fmt;
    HRESULT set_data_hr;
    HANDLE  last_failed_hglobal;
};

static ULONG WINAPI gdo_addref(GuestDataObject *self) {
    return ++self->refs;
}

static ULONG WINAPI gdo_release(GuestDataObject *self) {
    return --self->refs;
}

static HRESULT WINAPI gdo_qi(GuestDataObject *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_INVALIDARG;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidDataObject)) {
        gdo_addref(self);
        *ppv = self;
        return S_OK;
    }
    return G_E_NOINTERFACE;
}

static HRESULT WINAPI gdo_get_data(GuestDataObject *self, const G_FORMATETC *fmte, G_STGMEDIUM *med) {
    if (!fmte || !med) return G_E_POINTER;
    memset(med, 0, sizeof(*med));
    if (fmte->cfFormat == g_cf_pref_drop_effect && self->has_pref) {
        HANDLE h = GlobalAlloc(G_GPTR, sizeof(DWORD));
        if (!h) return G_E_OUTOFMEMORY;
        memcpy(h, &self->pref_effect, sizeof(DWORD));
        med->tymed = G_TYMED_HGLOBAL;
        med->hGlobal = h;
        med->pUnkForRelease = NULL;
        return S_OK;
    }
    return G_DV_E_FORMATETC;
}

static HRESULT WINAPI gdo_get_data_here(GuestDataObject *self, const G_FORMATETC *fmte, G_STGMEDIUM *med) {
    (void)self; (void)fmte; (void)med;
    return G_E_NOTIMPL;
}

static HRESULT WINAPI gdo_query_get_data(GuestDataObject *self, const G_FORMATETC *fmte) {
    if (!fmte) return G_E_POINTER;
    if (fmte->cfFormat == g_cf_pref_drop_effect && self->has_pref) return S_OK;
    return G_DV_E_FORMATETC;
}

static HRESULT WINAPI gdo_canonical(GuestDataObject *self, const G_FORMATETC *in, G_FORMATETC *out) {
    (void)self; (void)in; (void)out;
    return G_E_NOTIMPL;
}

static HRESULT WINAPI gdo_set_data(GuestDataObject *self, const G_FORMATETC *fmte, G_STGMEDIUM *med, BOOL fRelease) {
    self->set_data_calls++;
    if (!fmte || !med) return G_E_POINTER;
    if (self->set_data_hr < 0) {
        self->last_failed_hglobal = med->hGlobal;
        return self->set_data_hr;
    }
    if (fmte->cfFormat == g_cf_pref_drop_effect
        && fmte->ptd == NULL
        && fmte->dwAspect == G_DVASPECT_CONTENT
        && fmte->lindex == -1
        && fmte->tymed == G_TYMED_HGLOBAL
        && med->tymed == G_TYMED_HGLOBAL
        && med->hGlobal != NULL
        && med->pUnkForRelease == NULL
        && fRelease == TRUE)
    {
        void *p = GlobalLock(med->hGlobal);
        if (p && GlobalSize(med->hGlobal) >= sizeof(DWORD)) {
            DWORD val = 0u;
            memcpy(&val, p, sizeof(DWORD));
            self->pref_effect = val;
            self->has_pref = TRUE;
            self->set_data_valid_fmt = TRUE;
        }
        if (p) GlobalUnlock(med->hGlobal);
        if (fRelease) {
            GlobalFree(med->hGlobal);
        }
        return S_OK;
    }
    return G_DV_E_FORMATETC;
}

static HRESULT WINAPI gdo_enum(GuestDataObject *self, DWORD dir, void **ppv) {
    (void)self; (void)dir;
    if (ppv) *ppv = NULL;
    return G_E_NOTIMPL;
}

static HRESULT WINAPI gdo_dadvise(GuestDataObject *self, const G_FORMATETC *f, DWORD fl, void *s, DWORD *c) {
    (void)self; (void)f; (void)fl; (void)s; (void)c;
    return G_E_NOTIMPL;
}

static HRESULT WINAPI gdo_dunadvise(GuestDataObject *self, DWORD c) {
    (void)self; (void)c;
    return G_E_NOTIMPL;
}

static HRESULT WINAPI gdo_enum_dadvise(GuestDataObject *self, void **ppv) {
    (void)self;
    if (ppv) *ppv = NULL;
    return G_E_NOTIMPL;
}

static const GuestDataObjectVtbl g_data_vtbl = {
    gdo_qi, gdo_addref, gdo_release,
    gdo_get_data, gdo_get_data_here, gdo_query_get_data,
    gdo_canonical, gdo_set_data, gdo_enum,
    gdo_dadvise, gdo_dunadvise, gdo_enum_dadvise,
};

// ---- Guest IShellFolder ----

typedef struct GuestFolder GuestFolder;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestFolder *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestFolder *);
    ULONG   (WINAPI *Release)(GuestFolder *);
    HRESULT (WINAPI *ParseDisplayName)(GuestFolder *, HWND, void *, LPWSTR, ULONG *, void **, ULONG *);
    HRESULT (WINAPI *EnumObjects)(GuestFolder *, HWND, DWORD, void **);
    HRESULT (WINAPI *BindToObject)(GuestFolder *, const void *, void *, const GUID *, void **);
    HRESULT (WINAPI *BindToStorage)(GuestFolder *, const void *, void *, const GUID *, void **);
    HRESULT (WINAPI *CompareIDs)(GuestFolder *, LPARAM, const void *, const void *);
    HRESULT (WINAPI *CreateViewObject)(GuestFolder *, HWND, const GUID *, void **);
    HRESULT (WINAPI *GetAttributesOf)(GuestFolder *, UINT, const void *const *, DWORD *);
    HRESULT (WINAPI *GetUIObjectOf)(GuestFolder *, HWND, UINT, const void *const *, const GUID *, UINT *, void **);
    HRESULT (WINAPI *GetDisplayNameOf)(GuestFolder *, const void *, DWORD, void *);
    HRESULT (WINAPI *SetNameOf)(GuestFolder *, HWND, const void *, LPCWSTR, DWORD, void **);
} GuestFolderVtbl;

struct GuestFolder {
    const GuestFolderVtbl *lpVtbl;
    ULONG            refs;
    DWORD            attr_calls;
    DWORD            ui_calls;
    const void      *expected_pidl;
    BOOL             attr_pidl_matched;
    BOOL             ui_args_matched;
    DWORD            saw_initial_attr;
    DWORD            return_attr;
    HRESULT          ui_hr;
    BOOL             return_null_dtobj;
    GuestDataObject *dtobj;
    void            *revoke_pidl_page;
};

static ULONG WINAPI gf_addref(GuestFolder *self) {
    return ++self->refs;
}

static ULONG WINAPI gf_release(GuestFolder *self) {
    return --self->refs;
}

static HRESULT WINAPI gf_qi(GuestFolder *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_INVALIDARG;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidShellFolder)) {
        gf_addref(self);
        *ppv = self;
        return S_OK;
    }
    return G_E_NOINTERFACE;
}

static HRESULT WINAPI gf_parse(GuestFolder *s, HWND h, void *b, LPWSTR n, ULONG *e, void **p, ULONG *a) {
    (void)s; (void)h; (void)b; (void)n; (void)e; (void)p; (void)a;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gf_enum(GuestFolder *s, HWND h, DWORD f, void **p) {
    (void)s; (void)h; (void)f; (void)p;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gf_bind_obj(GuestFolder *s, const void *p, void *b, const GUID *r, void **o) {
    (void)s; (void)p; (void)b; (void)r; (void)o;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gf_bind_stg(GuestFolder *s, const void *p, void *b, const GUID *r, void **o) {
    (void)s; (void)p; (void)b; (void)r; (void)o;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gf_cmp(GuestFolder *s, LPARAM l, const void *a, const void *b) {
    (void)s; (void)l; (void)a; (void)b;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gf_view(GuestFolder *s, HWND h, const GUID *r, void **o) {
    (void)s; (void)h; (void)r; (void)o;
    return G_E_NOTIMPL;
}

static HRESULT WINAPI gf_get_attrs(GuestFolder *self, UINT cidl, const void *const *apidl, DWORD *rgf) {
    self->attr_calls++;
    if (cidl == 1u && apidl && rgf) {
        if (apidl[0] == self->expected_pidl) {
            self->attr_pidl_matched = TRUE;
        }
        self->saw_initial_attr = *rgf;
        *rgf = self->return_attr;
    }
    if (self->revoke_pidl_page) {
        DWORD oldp = 0u;
        VirtualProtect(self->revoke_pidl_page, PAGE_SIZE_G, PAGE_NOACCESS, &oldp);
    }
    return S_OK;
}

static HRESULT WINAPI gf_get_ui(
    GuestFolder *self,
    HWND hwndOwner,
    UINT cidl,
    const void *const *apidl,
    const GUID *riid,
    UINT *rgfReserved,
    void **ppv)
{
    self->ui_calls++;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (hwndOwner == NULL
        && cidl == 1u
        && apidl && apidl[0] == self->expected_pidl
        && guid_eq(riid, &kIidDataObject)
        && rgfReserved == NULL)
    {
        self->ui_args_matched = TRUE;
    }
    if (self->ui_hr < 0) {
        return self->ui_hr;
    }
    if (self->return_null_dtobj) {
        return S_OK;
    }
    gdo_addref(self->dtobj);
    *ppv = self->dtobj;
    return S_OK;
}

static HRESULT WINAPI gf_display(GuestFolder *s, const void *p, DWORD f, void *r) {
    (void)s; (void)p; (void)f; (void)r;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gf_setname(GuestFolder *s, HWND h, const void *p, LPCWSTR n, DWORD f, void **o) {
    (void)s; (void)h; (void)p; (void)n; (void)f; (void)o;
    return G_E_NOTIMPL;
}

static const GuestFolderVtbl g_folder_vtbl = {
    gf_qi, gf_addref, gf_release,
    gf_parse, gf_enum, gf_bind_obj, gf_bind_stg, gf_cmp, gf_view,
    gf_get_attrs, gf_get_ui, gf_display, gf_setname,
};

// ---- Guest IDragSourceHelper + IClassFactory ----

typedef struct GuestDragHelper GuestDragHelper;
typedef struct GuestHelperFactory GuestHelperFactory;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestDragHelper *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestDragHelper *);
    ULONG   (WINAPI *Release)(GuestDragHelper *);
    HRESULT (WINAPI *InitializeFromBitmap)(GuestDragHelper *, const void *, void *);
    HRESULT (WINAPI *InitializeFromWindow)(GuestDragHelper *, HWND, const POINT *, void *);
} GuestDragHelperVtbl;

struct GuestDragHelper {
    const GuestDragHelperVtbl *lpVtbl;
    ULONG refs;
    DWORD init_calls;
    HWND  saw_hwnd;
    BOOL  saw_ppt_null;
    void *saw_dtobj;
};

static ULONG WINAPI gdh_addref(GuestDragHelper *self) { return ++self->refs; }
static ULONG WINAPI gdh_release(GuestDragHelper *self) { return --self->refs; }
static HRESULT WINAPI gdh_qi(GuestDragHelper *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidDragSourceHelper)) {
        gdh_addref(self);
        *ppv = self;
        return S_OK;
    }
    return G_E_NOINTERFACE;
}
static HRESULT WINAPI gdh_init_bmp(GuestDragHelper *s, const void *b, void *d) {
    (void)s; (void)b; (void)d;
    return G_E_NOTIMPL;
}
static HRESULT WINAPI gdh_init_wnd(GuestDragHelper *self, HWND hwnd, const POINT *ppt, void *dtobj) {
    self->init_calls++;
    self->saw_hwnd = hwnd;
    self->saw_ppt_null = (ppt == NULL);
    self->saw_dtobj = dtobj;
    return S_OK;
}

static const GuestDragHelperVtbl g_helper_vtbl = {
    gdh_qi, gdh_addref, gdh_release, gdh_init_bmp, gdh_init_wnd,
};

typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestHelperFactory *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestHelperFactory *);
    ULONG   (WINAPI *Release)(GuestHelperFactory *);
    HRESULT (WINAPI *CreateInstance)(GuestHelperFactory *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(GuestHelperFactory *, BOOL);
} GuestHelperFactoryVtbl;

struct GuestHelperFactory {
    const GuestHelperFactoryVtbl *lpVtbl;
    ULONG            refs;
    GuestDragHelper *helper;
};

static ULONG WINAPI ghf_addref(GuestHelperFactory *self) { return ++self->refs; }
static ULONG WINAPI ghf_release(GuestHelperFactory *self) { return --self->refs; }
static HRESULT WINAPI ghf_qi(GuestHelperFactory *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidClassFactory)) {
        ghf_addref(self);
        *ppv = self;
        return S_OK;
    }
    return G_E_NOINTERFACE;
}
static HRESULT WINAPI ghf_create(GuestHelperFactory *self, void *outer, const GUID *riid, void **ppv) {
    if (outer) return G_E_NOINTERFACE;
    return gdh_qi(self->helper, riid, ppv);
}
static HRESULT WINAPI ghf_lock(GuestHelperFactory *self, BOOL lock) {
    (void)self; (void)lock;
    return S_OK;
}

static const GuestHelperFactoryVtbl g_factory_vtbl = {
    ghf_qi, ghf_addref, ghf_release, ghf_create, ghf_lock,
};

// ---- Guest IDropTarget ----

typedef struct GuestDropTarget GuestDropTarget;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestDropTarget *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestDropTarget *);
    ULONG   (WINAPI *Release)(GuestDropTarget *);
    HRESULT (WINAPI *DragEnter)(GuestDropTarget *, void *, DWORD, uint64_t, DWORD *);
    HRESULT (WINAPI *DragOver)(GuestDropTarget *, DWORD, uint64_t, DWORD *);
    HRESULT (WINAPI *DragLeave)(GuestDropTarget *);
    HRESULT (WINAPI *Drop)(GuestDropTarget *, void *, DWORD, uint64_t, DWORD *);
} GuestDropTargetVtbl;

struct GuestDropTarget {
    const GuestDropTargetVtbl *lpVtbl;
    ULONG  refs;
    DWORD  enter_calls;
    DWORD  over_calls;
    DWORD  leave_calls;
    DWORD  drop_calls;
    HWND   post_hwnd;
    void  *expected_dtobj;
    BOOL   enter_dtobj_matched;
    BOOL   drop_dtobj_matched;
    DWORD  saw_enter_allowed;
    DWORD  saw_drop_allowed;
    DWORD  enter_reply_effect;
    DWORD  drop_reply_effect;
    BOOL   release_btn_on_over;
    BOOL   cancel_on_over;
    BOOL   saw_pref;
    DWORD  saw_pref_effect;
    BOOL   saw_hdrop;
    WCHAR  saw_hdrop_path[MAX_PATH];
    void  *revoke_effect_page;
    GuestDragHelper *check_helper_released;
    BOOL   helper_was_released_before_enter;
};

static ULONG WINAPI gdt_addref(GuestDropTarget *self) { return ++self->refs; }
static ULONG WINAPI gdt_release(GuestDropTarget *self) { return --self->refs; }
static HRESULT WINAPI gdt_qi(GuestDropTarget *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidDropTarget)) {
        gdt_addref(self);
        *ppv = self;
        return S_OK;
    }
    return G_E_NOINTERFACE;
}

static void inspect_data_object(GuestDropTarget *self, void *dtobj) {
    if (!dtobj) return;
    GuestDataObject *raw = (GuestDataObject *)dtobj;
    G_FORMATETC fmte;
    G_STGMEDIUM med;

    memset(&fmte, 0, sizeof(fmte));
    memset(&med, 0, sizeof(med));
    fmte.cfFormat = g_cf_pref_drop_effect;
    fmte.dwAspect = G_DVASPECT_CONTENT;
    fmte.lindex = -1;
    fmte.tymed = G_TYMED_HGLOBAL;
    if (raw->lpVtbl->GetData(raw, &fmte, &med) == S_OK
        && med.tymed == G_TYMED_HGLOBAL
        && med.hGlobal != NULL)
    {
        void *p = GlobalLock(med.hGlobal);
        if (p && GlobalSize(med.hGlobal) >= sizeof(DWORD)) {
            DWORD val = 0u;
            memcpy(&val, p, sizeof(DWORD));
            self->saw_pref = TRUE;
            self->saw_pref_effect = val;
        }
        if (p) GlobalUnlock(med.hGlobal);
        g_ReleaseStgMedium(&med);
    }

    memset(&fmte, 0, sizeof(fmte));
    memset(&med, 0, sizeof(med));
    fmte.cfFormat = G_CF_HDROP;
    fmte.dwAspect = G_DVASPECT_CONTENT;
    fmte.lindex = -1;
    fmte.tymed = G_TYMED_HGLOBAL;
    if (raw->lpVtbl->GetData(raw, &fmte, &med) == S_OK
        && med.tymed == G_TYMED_HGLOBAL
        && med.hGlobal != NULL)
    {
        UINT count = g_DragQueryFileW(med.hGlobal, 0xFFFFFFFFu, NULL, 0u);
        if (count >= 1u) {
            self->saw_hdrop = TRUE;
            self->saw_hdrop_path[0] = L'\0';
            g_DragQueryFileW(med.hGlobal, 0u, self->saw_hdrop_path, MAX_PATH);
        }
        g_ReleaseStgMedium(&med);
    }
}

static HRESULT WINAPI gdt_enter(
    GuestDropTarget *self,
    void *dtobj,
    DWORD keys,
    uint64_t pt,
    DWORD *effect)
{
    (void)keys; (void)pt;
    self->enter_calls++;
    if (self->check_helper_released && self->check_helper_released->refs == 1u) {
        self->helper_was_released_before_enter = TRUE;
    }
    if (self->expected_dtobj == NULL || dtobj == self->expected_dtobj) {
        self->enter_dtobj_matched = TRUE;
    }
    if (effect) {
        self->saw_enter_allowed = *effect;
        *effect = self->enter_reply_effect;
    }
    inspect_data_object(self, dtobj);
    return S_OK;
}

static HRESULT WINAPI gdt_over(GuestDropTarget *self, DWORD keys, uint64_t pt, DWORD *effect) {
    (void)keys; (void)pt;
    self->over_calls++;
    if (effect) {
        *effect = self->enter_reply_effect;
    }
    if (self->cancel_on_over) {
        g_PostMessageW(self->post_hwnd, G_WM_KEYDOWN, G_VK_ESCAPE, 0);
    } else if (self->release_btn_on_over) {
        BYTE ks[256];
        memset(ks, 0, sizeof(ks));
        g_GetKeyboardState(ks);
        ks[G_VK_LBUTTON] = 0u;
        g_SetKeyboardState(ks);
        g_PostMessageW(self->post_hwnd, G_WM_KEYDOWN, 'B', 0);
    }
    return S_OK;
}

static HRESULT WINAPI gdt_leave(GuestDropTarget *self) {
    self->leave_calls++;
    return S_OK;
}

static HRESULT WINAPI gdt_drop(
    GuestDropTarget *self,
    void *dtobj,
    DWORD keys,
    uint64_t pt,
    DWORD *effect)
{
    (void)keys; (void)pt;
    self->drop_calls++;
    if (self->expected_dtobj == NULL || dtobj == self->expected_dtobj) {
        self->drop_dtobj_matched = TRUE;
    }
    if (effect) {
        self->saw_drop_allowed = *effect;
        *effect = self->drop_reply_effect;
    }
    if (self->revoke_effect_page) {
        DWORD oldp = 0u;
        VirtualProtect(self->revoke_effect_page, PAGE_SIZE_G, PAGE_READONLY, &oldp);
    }
    return S_OK;
}

static const GuestDropTargetVtbl g_target_vtbl = {
    gdt_qi, gdt_addref, gdt_release,
    gdt_enter, gdt_over, gdt_leave, gdt_drop,
};

static size_t measure_pidl_bytes(const BYTE *p) {
    size_t off = 0u;
    for (;;) {
        uint16_t cb = 0u;
        memcpy(&cb, p + off, sizeof(cb));
        if (cb == 0u) return off + 2u;
        off += cb;
    }
}

int main(void) {
    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    HMODULE ole32   = LoadLibraryW(L"ole32.dll");
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE user32  = LoadLibraryW(L"user32.dll");
    CHECK(shdocvw && ole32 && shell32 && user32);

    // 1. Private ordinal-only export resolution (#140 live; names hidden).
    fn_DragDrop pDragDrop = (fn_DragDrop)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(140));
    CHECK(pDragDrop != NULL);
    CHECK(GetProcAddress(shdocvw, "DragDrop") == NULL);
    CHECK(GetProcAddress(shdocvw, "#140") == NULL);

    BIND(ole32,   fn_OleInitialize,          OleInitialize);
    BIND(ole32,   fn_OleUninitialize,        OleUninitialize);
    BIND(ole32,   fn_RegisterDragDrop,       RegisterDragDrop);
    BIND(ole32,   fn_RevokeDragDrop,         RevokeDragDrop);
    BIND(ole32,   fn_CoRegisterClassObject,  CoRegisterClassObject);
    BIND(ole32,   fn_CoRevokeClassObject,    CoRevokeClassObject);
    BIND(ole32,   fn_ReleaseStgMedium,       ReleaseStgMedium);
    BIND(shell32, fn_SHParseDisplayName,     SHParseDisplayName);
    BIND(shell32, fn_ILFree,                 ILFree);
    BIND(shell32, fn_DragQueryFileW,         DragQueryFileW);
    BIND(user32,  fn_RegisterClassExW,       RegisterClassExW);
    BIND(user32,  fn_UnregisterClassW,       UnregisterClassW);
    BIND(user32,  fn_CreateWindowExW,        CreateWindowExW);
    BIND(user32,  fn_DestroyWindow,          DestroyWindow);
    BIND(user32,  fn_ShowWindow,             ShowWindow);
    BIND(user32,  fn_DefWindowProcW,         DefWindowProcW);
    BIND(user32,  fn_WindowFromPoint,        WindowFromPoint);
    BIND(user32,  fn_GetCursorPos,           GetCursorPos);
    BIND(user32,  fn_SetCursorPos,           SetCursorPos);
    BIND(user32,  fn_GetKeyboardState,       GetKeyboardState);
    BIND(user32,  fn_SetKeyboardState,       SetKeyboardState);
    BIND(user32,  fn_PostMessageW,           PostMessageW);
    BIND(user32,  fn_PeekMessageW,           PeekMessageW);
    BIND(user32,  fn_RegisterClipboardFormatW, RegisterClipboardFormatW);

    g_ReleaseStgMedium = pReleaseStgMedium;
    g_DragQueryFileW   = pDragQueryFileW;
    g_DefWindowProcW   = pDefWindowProcW;
    g_GetKeyboardState = pGetKeyboardState;
    g_SetKeyboardState = pSetKeyboardState;
    g_PostMessageW     = pPostMessageW;
    g_PeekMessageW     = pPeekMessageW;

    UINT cf = pRegisterClipboardFormatW(L"Preferred DropEffect");
    CHECK(cf != 0u && cf <= 0xFFFFu);
    g_cf_pref_drop_effect = (uint16_t)cf;

    // Allocate guard pages for memory-safety and output-lifetime checks.
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_SIZE_G * 3u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *ro_page    = pages;
    BYTE *guard_page = pages + PAGE_SIZE_G;
    BYTE *dyn_page   = pages + PAGE_SIZE_G * 2u;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(ro_page, PAGE_SIZE_G, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(guard_page, PAGE_SIZE_G, PAGE_NOACCESS, &old_prot));

    // Single-level valid child PIDL (cb=10, 8 bytes payload, 2-byte zero terminator).
    const BYTE child_pidl[12] = { 10, 0, 0x32, 0, 'd', '4', '3', '8', 'x', 'y', 0, 0 };
    const BYTE empty_pidl[2]  = { 0, 0 };
    const BYTE bad_cb1[4]     = { 1, 0, 0, 0 };
    const BYTE multi_pidl[10] = { 4, 0, 1, 2, 4, 0, 3, 4, 0, 0 };

    GuestDataObject dtobj;
    memset(&dtobj, 0, sizeof(dtobj));
    dtobj.lpVtbl = &g_data_vtbl;
    dtobj.refs = 1u;
    dtobj.set_data_hr = S_OK;

    GuestFolder folder;
    memset(&folder, 0, sizeof(folder));
    folder.lpVtbl = &g_folder_vtbl;
    folder.refs = 1u;
    folder.expected_pidl = child_pidl;
    folder.return_attr = G_SFGAO_FILESYSTEM | G_DROPEFFECT_COPY | G_DROPEFFECT_LINK;
    folder.ui_hr = S_OK;
    folder.dtobj = &dtobj;

    // 2. Validation before OleInitialize: NULL/malformed/guard/bad COM/uninitialized OLE.
    CHECK(pDragDrop(NULL, NULL, NULL, 0u, NULL) == G_E_FAIL);
    CHECK(pDragDrop(NULL, NULL, empty_pidl, 0u, NULL) == G_E_INVALIDARG);
    CHECK(pDragDrop(NULL, NULL, bad_cb1, 0u, NULL) == G_E_INVALIDARG);
    CHECK(pDragDrop(NULL, NULL, guard_page, 0u, NULL) == G_E_INVALIDARG);

    CHECK(pDragDrop(NULL, &folder, NULL, 0u, NULL) == G_E_INVALIDARG);
    CHECK(pDragDrop(NULL, &folder, empty_pidl, 0u, NULL) == G_E_INVALIDARG);
    CHECK(pDragDrop(NULL, &folder, bad_cb1, 0u, NULL) == G_E_INVALIDARG);
    CHECK(pDragDrop(NULL, &folder, multi_pidl, 0u, NULL) == G_E_INVALIDARG);
    CHECK(pDragDrop(NULL, &folder, guard_page, 0u, NULL) == G_E_INVALIDARG);
    CHECK(pDragDrop(NULL, &folder, child_pidl, 0u, (DWORD *)ro_page) == G_E_POINTER);
    CHECK(pDragDrop(NULL, &folder, child_pidl, 0u, (DWORD *)guard_page) == G_E_POINTER);
    CHECK(pDragDrop(NULL, guard_page, child_pidl, 0u, NULL) == G_E_POINTER);
    CHECK(folder.refs == 1u && folder.attr_calls == 0u && folder.ui_calls == 0u);

    // Zeroed vtable rejected via combase::interface::method.
    GuestFolderVtbl zero_vtbl;
    memset(&zero_vtbl, 0, sizeof(zero_vtbl));
    GuestFolder bad_folder;
    memset(&bad_folder, 0, sizeof(bad_folder));
    bad_folder.lpVtbl = &zero_vtbl;
    CHECK(pDragDrop(NULL, &bad_folder, child_pidl, 0u, NULL) == G_E_NOTIMPL);

    // GetUIObjectOf error propagates cleanly and releases psf.
    folder.ui_hr = G_E_ACCESSDENIED;
    DWORD sentinel = 0xCAFEBABEu;
    CHECK(pDragDrop(NULL, &folder, child_pidl, G_DROPEFFECT_COPY, &sentinel) == G_E_ACCESSDENIED);
    CHECK(sentinel == 0xCAFEBABEu);
    CHECK(folder.refs == 1u && dtobj.refs == 1u);

    // GetUIObjectOf returning S_OK with NULL ppv -> E_FAIL, releases psf.
    folder.ui_hr = S_OK;
    folder.return_null_dtobj = TRUE;
    CHECK(pDragDrop(NULL, &folder, child_pidl, 0u, &sentinel) == G_E_FAIL);
    CHECK(sentinel == 0xCAFEBABEu && folder.refs == 1u);
    folder.return_null_dtobj = FALSE;

    // Uninitialized OLE reaches SHDoDragDrop -> CO_E_NOTINITIALIZED; SetData + Releases balanced.
    CHECK(pDragDrop(NULL, &folder, child_pidl, G_DROPEFFECT_LINK, &sentinel) == G_CO_E_NOTINITIALIZED);
    CHECK(folder.refs == 1u && dtobj.refs == 1u);
    CHECK(dtobj.set_data_calls == 1u && dtobj.has_pref && dtobj.pref_effect == G_DROPEFFECT_LINK);
    CHECK(dtobj.set_data_valid_fmt);

    // 3. Initialize OLE STA, save cursor/keyboard state, create visible topmost drop target window.
    CHECK(pOleInitialize(NULL) == S_OK);
    BYTE saved_keys[256];
    memset(saved_keys, 0, sizeof(saved_keys));
    pGetKeyboardState(saved_keys);
    POINT saved_pos = { 0, 0 };
    pGetCursorPos(&saved_pos);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = target_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroDrag438TargetClass";
    ATOM cls = pRegisterClassExW(&wc);
    CHECK(cls != 0);

    HWND target_hwnd = pCreateWindowExW(
        G_WS_EX_TOPMOST | G_WS_EX_NOACTIVATE,
        wc.lpszClassName,
        L"ZeroDrag438Target",
        G_WS_POPUP,
        40, 40, 220, 160,
        NULL, NULL, wc.hInstance, NULL
    );
    CHECK(target_hwnd != NULL);
    pShowWindow(target_hwnd, G_SW_SHOWNOACTIVATE);
    POINT drop_pt = { 120, 110 };
    CHECK(pWindowFromPoint(drop_pt) == target_hwnd);

    GuestDragHelper helper;
    memset(&helper, 0, sizeof(helper));
    helper.lpVtbl = &g_helper_vtbl;
    helper.refs = 1u;

    GuestHelperFactory factory;
    memset(&factory, 0, sizeof(factory));
    factory.lpVtbl = &g_factory_vtbl;
    factory.refs = 1u;
    factory.helper = &helper;

    DWORD helper_cookie = 0u;
    CHECK(pCoRegisterClassObject(
        &kClsidDragDropHelper, &factory, G_CLSCTX_INPROC_SERVER, G_REGCLS_MULTIPLEUSE, &helper_cookie
    ) == S_OK);

    GuestDropTarget target;
    memset(&target, 0, sizeof(target));
    target.lpVtbl = &g_target_vtbl;
    target.refs = 1u;
    target.post_hwnd = target_hwnd;
    target.expected_dtobj = &dtobj;
    target.enter_reply_effect = G_DROPEFFECT_COPY | G_DROPEFFECT_MOVE;
    target.drop_reply_effect = G_DROPEFFECT_MOVE | G_DROPEFFECT_LINK;
    target.release_btn_on_over = TRUE;
    target.check_helper_released = &helper;

    CHECK(pRegisterDragDrop(target_hwnd, &target) == S_OK);
    CHECK(target.refs == 2u);

    // 4. Genuine drop: nonnull guest IShellFolder + checked child PIDL + guest IDataObject +
    //    Preferred DropEffect + IDragSourceHelper + guest IDropTarget (DragEnter -> DragOver -> Drop).
    dtobj.set_data_calls = 0u;
    dtobj.has_pref = FALSE;
    dtobj.pref_effect = 0u;
    dtobj.set_data_valid_fmt = FALSE;
    folder.attr_calls = 0u;
    folder.ui_calls = 0u;
    folder.attr_pidl_matched = FALSE;
    folder.ui_args_matched = FALSE;

    pSetCursorPos(drop_pt.x, drop_pt.y);
    drain_thread_queue();
    BYTE ks[256];
    memset(ks, 0, sizeof(ks));
    ks[G_VK_LBUTTON] = 0x80u;
    CHECK(pSetKeyboardState(ks));
    CHECK(pPostMessageW(target_hwnd, G_WM_KEYDOWN, 'A', 0));

    // Unaligned output buffer with canary bytes on both sides.
    BYTE out_buf[6] = { 0xAAu, 0x11u, 0x22u, 0x33u, 0x44u, 0xBBu };
    HRESULT hr = pDragDrop(
        target_hwnd,
        &folder,
        child_pidl,
        G_DROPEFFECT_LINK,
        (DWORD *)(void *)(out_buf + 1)
    );
    CHECK(hr == G_DRAGDROP_S_DROP);
    DWORD final_eff = 0u;
    memcpy(&final_eff, out_buf + 1, sizeof(DWORD));
    CHECK(final_eff == G_DROPEFFECT_LINK);
    CHECK(out_buf[0] == 0xAAu && out_buf[5] == 0xBBu);
    CHECK(folder.attr_calls == 1u && folder.attr_pidl_matched);
    CHECK(folder.saw_initial_attr == G_SFGAO_DROP_MASK);
    CHECK(folder.ui_calls == 1u && folder.ui_args_matched);
    CHECK(dtobj.set_data_calls == 1u && dtobj.has_pref && dtobj.pref_effect == G_DROPEFFECT_LINK);
    CHECK(dtobj.set_data_valid_fmt);
    CHECK(helper.init_calls == 1u && helper.saw_hwnd == target_hwnd && helper.saw_ppt_null && helper.saw_dtobj == &dtobj);
    CHECK(helper.refs == 1u && target.helper_was_released_before_enter);
    CHECK(target.enter_calls == 1u && target.over_calls == 1u && target.drop_calls == 1u && target.leave_calls == 0u);
    CHECK(target.enter_dtobj_matched && target.drop_dtobj_matched);
    CHECK(target.saw_enter_allowed == (G_DROPEFFECT_COPY | G_DROPEFFECT_LINK));
    CHECK(target.saw_drop_allowed == (G_DROPEFFECT_COPY | G_DROPEFFECT_LINK));
    CHECK(target.saw_pref && target.saw_pref_effect == G_DROPEFFECT_LINK);
    CHECK(folder.refs == 1u && dtobj.refs == 1u);

    // 5. Non-matching dwPrefEffect (MOVE not in COPY|LINK) skips SetData; pdwEffect == NULL allowed.
    dtobj.set_data_calls = 0u;
    dtobj.has_pref = FALSE;
    target.release_btn_on_over = FALSE;
    target.saw_pref = FALSE;
    pSetCursorPos(drop_pt.x, drop_pt.y);
    drain_thread_queue();
    ks[G_VK_LBUTTON] = 0u;
    CHECK(pSetKeyboardState(ks));
    CHECK(pPostMessageW(target_hwnd, G_WM_KEYDOWN, 'C', 0));
    CHECK(pDragDrop(target_hwnd, &folder, child_pidl, G_DROPEFFECT_MOVE, NULL) == G_DRAGDROP_S_DROP);
    CHECK(dtobj.set_data_calls == 0u && !target.saw_pref);
    CHECK(target.drop_calls == 2u && folder.refs == 1u && dtobj.refs == 1u);

    // 6. SetData returning E_NOTIMPL is ignored and caller frees its HGLOBAL; drop still succeeds.
    dtobj.set_data_calls = 0u;
    dtobj.set_data_hr = G_E_NOTIMPL;
    dtobj.last_failed_hglobal = NULL;
    pSetCursorPos(drop_pt.x, drop_pt.y);
    drain_thread_queue();
    CHECK(pPostMessageW(target_hwnd, G_WM_KEYDOWN, 'D', 0));
    DWORD eff_after_setdata_fail = 0u;
    CHECK(pDragDrop(target_hwnd, &folder, child_pidl, G_DROPEFFECT_COPY, &eff_after_setdata_fail) == G_DRAGDROP_S_DROP);
    CHECK(dtobj.set_data_calls == 1u && dtobj.last_failed_hglobal != NULL);
    CHECK(eff_after_setdata_fail == G_DROPEFFECT_LINK);
    CHECK(folder.refs == 1u && dtobj.refs == 1u);
    dtobj.set_data_hr = S_OK;

    // 7. Cancellation via VK_ESCAPE after DragEnter/DragOver -> DragLeave, DRAGDROP_S_CANCEL, DROPEFFECT_NONE.
    pSetCursorPos(drop_pt.x, drop_pt.y);
    drain_thread_queue();
    ks[G_VK_LBUTTON] = 0x80u;
    CHECK(pSetKeyboardState(ks));
    target.cancel_on_over = TRUE;
    CHECK(pPostMessageW(target_hwnd, G_WM_KEYDOWN, 'E', 0));
    DWORD cancel_eff = 0x77u;
    DWORD drops_before_cancel = target.drop_calls;
    CHECK(pDragDrop(target_hwnd, &folder, child_pidl, 0u, &cancel_eff) == G_DRAGDROP_S_CANCEL);
    CHECK(cancel_eff == G_DROPEFFECT_NONE);
    CHECK(target.leave_calls == 1u && target.drop_calls == drops_before_cancel);
    CHECK(folder.refs == 1u && dtobj.refs == 1u);
    target.cancel_on_over = FALSE;

    // 8. Output lifetime check: Drop revokes write permission on pdwEffect page -> E_POINTER, no fault, clean Release.
    DWORD initial_dyn = 0x2468ACE0u;
    memcpy(dyn_page, &initial_dyn, sizeof(DWORD));
    target.revoke_effect_page = dyn_page;
    pSetCursorPos(drop_pt.x, drop_pt.y);
    drain_thread_queue();
    ks[G_VK_LBUTTON] = 0u;
    CHECK(pSetKeyboardState(ks));
    CHECK(pPostMessageW(target_hwnd, G_WM_KEYDOWN, 'F', 0));
    CHECK(pDragDrop(target_hwnd, &folder, child_pidl, G_DROPEFFECT_COPY, (DWORD *)(void *)dyn_page) == G_E_POINTER);
    DWORD after_dyn = 0u;
    memcpy(&after_dyn, dyn_page, sizeof(DWORD));
    CHECK(after_dyn == initial_dyn);
    CHECK(folder.refs == 1u && dtobj.refs == 1u);
    target.revoke_effect_page = NULL;
    CHECK(VirtualProtect(dyn_page, PAGE_SIZE_G, PAGE_READWRITE, &old_prot));

    // 9. Child PIDL lifetime check: GetAttributesOf revokes child PIDL page -> rejected before GetUIObjectOf.
    memcpy(dyn_page, child_pidl, sizeof(child_pidl));
    folder.expected_pidl = dyn_page;
    folder.revoke_pidl_page = dyn_page;
    DWORD ui_before = folder.ui_calls;
    CHECK(pDragDrop(target_hwnd, &folder, dyn_page, 0u, NULL) == G_E_INVALIDARG);
    CHECK(folder.ui_calls == ui_before && folder.refs == 1u);
    folder.revoke_pidl_page = NULL;
    folder.expected_pidl = child_pidl;
    CHECK(VirtualProtect(dyn_page, PAGE_SIZE_G, PAGE_READWRITE, &old_prot));

    // 10. psf == NULL with guest-local file absolute PIDL and SHID_ROOTED (0x1e) wrapper.
    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0u && tlen < MAX_PATH - 40u);
    WCHAR file_path[MAX_PATH];
    wcscpy(file_path, temp_dir);
    wcscat(file_path, L"zero_drag438_item.txt");
    HANDLE hf = CreateFileW(
        file_path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    CHECK(hf != INVALID_HANDLE_VALUE);
    CHECK(CloseHandle(hf));

    void *abs_pidl = NULL;
    CHECK(pSHParseDisplayName(file_path, NULL, &abs_pidl, 0u, NULL) == S_OK && abs_pidl != NULL);

    target.expected_dtobj = NULL;
    target.enter_reply_effect = G_DROPEFFECT_COPY;
    target.drop_reply_effect = G_DROPEFFECT_COPY;
    target.saw_pref = FALSE;
    target.saw_pref_effect = 0u;
    target.saw_hdrop = FALSE;
    target.saw_hdrop_path[0] = L'\0';
    pSetCursorPos(drop_pt.x, drop_pt.y);
    drain_thread_queue();
    CHECK(pPostMessageW(target_hwnd, G_WM_KEYDOWN, 'G', 0));
    DWORD real_eff = 0u;
    CHECK(pDragDrop(target_hwnd, NULL, abs_pidl, G_DROPEFFECT_COPY, &real_eff) == G_DRAGDROP_S_DROP);
    CHECK(real_eff == G_DROPEFFECT_COPY);
    CHECK(target.saw_hdrop && wcsstr(target.saw_hdrop_path, L"zero_drag438_item.txt") != NULL);
    CHECK(target.saw_pref && target.saw_pref_effect == G_DROPEFFECT_COPY);

    // Wrap abs_pidl inside a single-item SHID_ROOTED (0x1e) PIDL and drop again.
    size_t abs_len = measure_pidl_bytes((const BYTE *)abs_pidl);
    CHECK(abs_len >= 4u && abs_len + G_ROOTED_HDR_LEN + 2u <= PAGE_SIZE_G);
    uint16_t rooted_cb = (uint16_t)(G_ROOTED_HDR_LEN + abs_len);
    memset(dyn_page, 0, rooted_cb + 2u);
    memcpy(dyn_page, &rooted_cb, sizeof(rooted_cb));
    dyn_page[2] = G_SHID_ROOTED;
    memcpy(dyn_page + G_ROOTED_HDR_LEN, abs_pidl, abs_len);

    target.saw_pref = FALSE;
    target.saw_pref_effect = 0u;
    target.saw_hdrop = FALSE;
    target.saw_hdrop_path[0] = L'\0';
    pSetCursorPos(drop_pt.x, drop_pt.y);
    drain_thread_queue();
    CHECK(pPostMessageW(target_hwnd, G_WM_KEYDOWN, 'H', 0));
    real_eff = 0u;
    HRESULT rooted_hr = pDragDrop(target_hwnd, NULL, dyn_page, G_DROPEFFECT_MOVE, &real_eff);
    if (rooted_hr != G_DRAGDROP_S_DROP)
        printf("rooted drag: hr=%08lx effect=%lu hdrop=%d pref=%d\n",
               (DWORD)rooted_hr, real_eff, target.saw_hdrop, target.saw_pref);
    CHECK(rooted_hr == G_DRAGDROP_S_DROP);
    CHECK(real_eff == G_DROPEFFECT_COPY);
    CHECK(target.saw_hdrop && wcsstr(target.saw_hdrop_path, L"zero_drag438_item.txt") != NULL);
    CHECK(target.saw_pref && target.saw_pref_effect == G_DROPEFFECT_MOVE);

    // 11. Cleanup all guest-local COM registrations, windows, temp files, state, and allocations.
    pILFree(abs_pidl);
    CHECK(DeleteFileW(file_path));
    CHECK(pRevokeDragDrop(target_hwnd) == S_OK);
    CHECK(target.refs == 1u);
    CHECK(pCoRevokeClassObject(helper_cookie) == S_OK);
    CHECK(factory.refs == 1u && helper.refs == 1u);
    CHECK(pDestroyWindow(target_hwnd));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    pSetKeyboardState(saved_keys);
    pSetCursorPos(saved_pos.x, saved_pos.y);
    pOleUninitialize();
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(shell32));
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(shdocvw));

    puts("PASS zero_drag438");
    return 0;
}
