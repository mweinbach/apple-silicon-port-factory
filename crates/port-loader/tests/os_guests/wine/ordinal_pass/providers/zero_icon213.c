// Dynamic Win64 guest test for windows.storage.dll ordinal #873
// (SHIconIndexFromPIDL, ordinal-only, Wine 12 windows.storage.spec line 58).
//
// Exercises:
//   - Ordinal-only resolution (#873 present, named "SHIconIndexFromPIDL" absent)
//   - Input validation, unaligned int* / PIDL, and 0x4000 PAGE_NOACCESS guard pages
//   - Real SHGetDesktopFolder + filesystem directory PIDL matching real Shell
//     icon image-list consumers (SHMapPIDLToSystemImageListIndex, Shell_GetImageLists,
//     SHGetImageList, ImageList_GetImageCount, ImageList_GetIcon)
//   - Guest IShellIcon::GetIconOf fast path (S_OK, E_PENDING, -1/S_FALSE fallthrough)
//   - Bit 0x4000 early-out -> E_PENDING with SIID_DOCNOASSOC stock index
//   - Guest IThumbnailHandlerFactory + IBindCtx("GetAsyncHandler") under GIL_ASYNC
//     and GIL_DEFAULTICON retry on E_PENDING vs E_FAIL without GIL_ASYNC
//   - Guest IExtractIconW ("*" + GIL_NOTFILENAME direct index, custom opaque HICON
//     materialization, GIL_DONTCACHE distinct slots) and IExtractIconA fallback
//   - FileIconInit(FALSE) cache reset + clean re-materialization into ShellImages
//   - GetFallbackIcon selection (SIID_DOCASSOC, SIID_APPLICATION, SIID_FOLDER,
//     SIID_DOCNOASSOC) returning S_FALSE, pidl == NULL (cidl == 0), and callback
//     revalidation when output page becomes PAGE_NOACCESS mid-call.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define PAGE_STRIDE          0x4000u

#define HR_PENDING           ((HRESULT)0x8000000AL)
#define HR_NOINTERFACE       ((HRESULT)0x80004002L)
#define HR_POINTER           ((HRESULT)0x80004003L)
#define HR_FAIL              ((HRESULT)0x80004005L)
#define HR_NOTIMPL           ((HRESULT)0x80004001L)
#define HR_INVALIDARG        ((HRESULT)0x80070057L)

#define GIL_OPENICON_V       0x0001u
#define GIL_FORSHELL_V       0x0002u
#define GIL_ASYNC_V          0x0020u
#define GIL_DEFAULTICON_V    0x0040u
#define GIL_ASYNC_ONLY_V     0x4000u

#define GIL_SIMULATEDOC_V    0x0001u
#define GIL_PERINSTANCE_V    0x0002u
#define GIL_NOTFILENAME_V    0x0008u
#define GIL_DONTCACHE_V      0x0010u

#define SFGAO_FOLDER_V       0x20000000u
#define SHGFI_SYSICONINDEX_V 0x00004000u

#define SIID_DOCNOASSOC_V    0
#define SIID_DOCASSOC_V      1
#define SIID_APPLICATION_V   2
#define SIID_FOLDER_V        3

typedef struct {
    DWORD cbSize;
    DWORD _pad;
    HICON hIcon;
    int   iSysImageIndex;
    int   iIcon;
    WCHAR szPath[260];
} RAW_SHSTOCKICONINFO;

_Static_assert(sizeof(RAW_SHSTOCKICONINFO) == 544, "SHSTOCKICONINFO Win64 size");
_Static_assert(offsetof(RAW_SHSTOCKICONINFO, iSysImageIndex) == 16, "iSysImageIndex offset");

static const GUID k_iid_unknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_shell_icon = {
    0x000214E5u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_shell_folder = {
    0x000214E6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_extract_icon_w = {
    0x000214FAu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_extract_icon_a = {
    0x000214EBu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_thf = {
    0xE35B4B2Eu, 0x00DAu, 0x4BC1u, {0x9F, 0x13, 0x38, 0xBC, 0x11, 0xF5, 0xD4, 0x17}};
static const GUID k_iid_image_list = {
    0x46EB5926u, 0x582Eu, 0x4017u, {0x9F, 0xDF, 0xE8, 0x99, 0x8D, 0xAA, 0x09, 0x50}};

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

// Target and support Win64 APIs.
typedef HRESULT (WINAPI *fn_SHIconIndexFromPIDL)(void *, const void *, UINT, int *);
typedef HRESULT (WINAPI *fn_SHGetDesktopFolder)(void **);
typedef void *  (WINAPI *fn_ILCreateFromPathW)(LPCWSTR);
typedef void    (WINAPI *fn_ILFree)(void *);
typedef int     (WINAPI *fn_SHMapPIDLToSystemImageListIndex)(void *, const void *, int *);
typedef BOOL    (WINAPI *fn_Shell_GetImageLists)(void **, void **);
typedef HRESULT (WINAPI *fn_SHGetImageList)(int, const GUID *, void **);
typedef HRESULT (WINAPI *fn_SHGetStockIconInfo)(int, UINT, RAW_SHSTOCKICONINFO *);
typedef int     (WINAPI *fn_Shell_GetCachedImageIndexW)(LPCWSTR, int, UINT);
typedef BOOL    (WINAPI *fn_FileIconInit)(BOOL);

typedef int     (WINAPI *fn_ImageList_GetImageCount)(void *);
typedef HICON   (WINAPI *fn_ImageList_GetIcon)(void *, int, UINT);

typedef HICON   (WINAPI *fn_CreateIcon)(HINSTANCE, int, int, BYTE, BYTE, const BYTE *, const BYTE *);
typedef BOOL    (WINAPI *fn_DestroyIcon)(HICON);

typedef ULONG   (WINAPI *m_release)(void *);
typedef HRESULT (WINAPI *m_bindctx_get_param)(void *, LPCWSTR, void **);

static fn_CreateIcon  g_create_icon = NULL;
static fn_DestroyIcon g_destroy_icon = NULL;

static void com_release_obj(void *obj) {
    if (!obj) return;
    void **vt = *(void ***)obj;
    ((m_release)vt[2])(obj);
}

static HICON make_solid_icon(int w, int h, BYTE b, BYTE g, BYTE r, BYTE a) {
    int stride = ((w + 15) / 16) * 2;
    BYTE *and_bits = (BYTE *)calloc((size_t)(stride * h), 1);
    BYTE *xor_bits = (BYTE *)malloc((size_t)(w * h * 4));
    if (!and_bits || !xor_bits) {
        free(and_bits);
        free(xor_bits);
        return NULL;
    }
    for (int i = 0; i < w * h; i++) {
        xor_bits[i * 4 + 0] = b;
        xor_bits[i * 4 + 1] = g;
        xor_bits[i * 4 + 2] = r;
        xor_bits[i * 4 + 3] = a;
    }
    HICON hicon = g_create_icon(NULL, w, h, 1, 32, and_bits, xor_bits);
    free(and_bits);
    free(xor_bits);
    return hicon;
}

static int get_stock_index(fn_SHGetStockIconInfo p_stock, int siid) {
    RAW_SHSTOCKICONINFO info;
    memset(&info, 0, sizeof(info));
    info.cbSize = (DWORD)sizeof(info);
    if (p_stock(siid, SHGFI_SYSICONINDEX_V, &info) != S_OK) {
        return -1;
    }
    return info.iSysImageIndex;
}

// ---------------------------------------------------------------------------
// Guest COM IExtractIconW / IExtractIconA mock
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
    int  is_wide;
    HRESULT loc_hr;
    const wchar_t *loc_w;
    const char    *loc_a;
    int  loc_index;
    UINT loc_flags;
    HRESULT def_hr;
    const wchar_t *def_w;
    int  def_index;
    UINT def_flags;
    HRESULT extract_hr;
    int  make_icon;
    BYTE icon_bgra[4];
    int  loc_calls;
    int  def_calls;
    int  extract_calls;
    UINT last_loc_flags;
} GuestExtractor;

static HRESULT WINAPI ge_qi(void *self, const GUID *riid, void **ppv) {
    GuestExtractor *e = (GuestExtractor *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown) ||
        (e->is_wide && guid_eq(riid, &k_iid_extract_icon_w)) ||
        (!e->is_wide && guid_eq(riid, &k_iid_extract_icon_a))) {
        InterlockedIncrement(&e->refs);
        *ppv = e;
        return S_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI ge_addref(void *self) {
    GuestExtractor *e = (GuestExtractor *)self;
    return (ULONG)InterlockedIncrement(&e->refs);
}

static ULONG WINAPI ge_release(void *self) {
    GuestExtractor *e = (GuestExtractor *)self;
    return (ULONG)InterlockedDecrement(&e->refs);
}

static HRESULT WINAPI ge_get_loc_w(
    void *self, UINT uFlags, LPWSTR szFile, UINT cchMax, int *piIndex, UINT *pwFlags
) {
    GuestExtractor *e = (GuestExtractor *)self;
    e->last_loc_flags = uFlags;
    if (uFlags & GIL_DEFAULTICON_V) {
        e->def_calls++;
        if (szFile && cchMax > 0) {
            if (e->def_w) {
                wcsncpy(szFile, e->def_w, cchMax - 1);
                szFile[cchMax - 1] = 0;
            } else {
                szFile[0] = 0;
            }
        }
        if (piIndex) *piIndex = e->def_index;
        if (pwFlags) *pwFlags = e->def_flags;
        return e->def_hr;
    }
    e->loc_calls++;
    if (szFile && cchMax > 0) {
        if (e->loc_w) {
            wcsncpy(szFile, e->loc_w, cchMax - 1);
            szFile[cchMax - 1] = 0;
        } else {
            szFile[0] = 0;
        }
    }
    if (piIndex) *piIndex = e->loc_index;
    if (pwFlags) *pwFlags = e->loc_flags;
    return e->loc_hr;
}

static HRESULT WINAPI ge_extract_w(
    void *self, LPCWSTR pszFile, UINT nIconIndex, HICON *phLarge, HICON *phSmall, UINT nIconSize
) {
    (void)pszFile; (void)nIconIndex; (void)nIconSize;
    GuestExtractor *e = (GuestExtractor *)self;
    e->extract_calls++;
    if (phLarge) *phLarge = NULL;
    if (phSmall) *phSmall = NULL;
    if (e->make_icon && e->extract_hr == S_OK) {
        if (phLarge) {
            *phLarge = make_solid_icon(
                32, 32, e->icon_bgra[0], e->icon_bgra[1], e->icon_bgra[2], e->icon_bgra[3]);
        }
        if (phSmall) {
            *phSmall = make_solid_icon(
                16, 16, e->icon_bgra[0], e->icon_bgra[1], e->icon_bgra[2], e->icon_bgra[3]);
        }
    }
    return e->extract_hr;
}

static HRESULT WINAPI ge_get_loc_a(
    void *self, UINT uFlags, LPSTR szFile, UINT cchMax, int *piIndex, UINT *pwFlags
) {
    GuestExtractor *e = (GuestExtractor *)self;
    e->last_loc_flags = uFlags;
    e->loc_calls++;
    if (szFile && cchMax > 0) {
        if (e->loc_a) {
            strncpy(szFile, e->loc_a, cchMax - 1);
            szFile[cchMax - 1] = 0;
        } else {
            szFile[0] = 0;
        }
    }
    if (piIndex) *piIndex = e->loc_index;
    if (pwFlags) *pwFlags = e->loc_flags;
    return e->loc_hr;
}

static HRESULT WINAPI ge_extract_a(
    void *self, LPCSTR pszFile, UINT nIconIndex, HICON *phLarge, HICON *phSmall, UINT nIconSize
) {
    (void)pszFile; (void)nIconIndex; (void)nIconSize;
    GuestExtractor *e = (GuestExtractor *)self;
    e->extract_calls++;
    if (phLarge) *phLarge = NULL;
    if (phSmall) *phSmall = NULL;
    if (e->make_icon && e->extract_hr == S_OK) {
        if (phLarge) {
            *phLarge = make_solid_icon(
                32, 32, e->icon_bgra[0], e->icon_bgra[1], e->icon_bgra[2], e->icon_bgra[3]);
        }
        if (phSmall) {
            *phSmall = make_solid_icon(
                16, 16, e->icon_bgra[0], e->icon_bgra[1], e->icon_bgra[2], e->icon_bgra[3]);
        }
    }
    return e->extract_hr;
}

static void *g_ext_w_vtbl[5] = {
    (void *)ge_qi, (void *)ge_addref, (void *)ge_release,
    (void *)ge_get_loc_w, (void *)ge_extract_w
};
static void *g_ext_a_vtbl[5] = {
    (void *)ge_qi, (void *)ge_addref, (void *)ge_release,
    (void *)ge_get_loc_a, (void *)ge_extract_a
};

// ---------------------------------------------------------------------------
// Guest COM IShellFolder + optional IShellIcon + optional IThumbnailHandlerFactory
// ---------------------------------------------------------------------------

typedef struct {
    void **sf_vtbl;
    void **icon_vtbl;
    void **thf_vtbl;
    LONG refs;
    int  expose_shell_icon;
    HRESULT icon_hr;
    int  icon_idx;
    int  icon_calls;
    void *protect_page_on_icon_of;
    int  expose_thf;
    int  thf_calls;
    int  thf_saw_async_param;
    int  ui_w_calls;
    int  ui_a_calls;
    int  ui_zero_cidl_calls;
    DWORD attrs_out;
    GuestExtractor *ext_w;
    GuestExtractor *ext_a;
} GuestFolder;

static GuestFolder *gf_from_icon(void *p) {
    return (GuestFolder *)((BYTE *)p - offsetof(GuestFolder, icon_vtbl));
}
static GuestFolder *gf_from_thf(void *p) {
    return (GuestFolder *)((BYTE *)p - offsetof(GuestFolder, thf_vtbl));
}

static HRESULT WINAPI gf_qi(void *self, const GUID *riid, void **ppv) {
    GuestFolder *f = (GuestFolder *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown) || guid_eq(riid, &k_iid_shell_folder)) {
        InterlockedIncrement(&f->refs);
        *ppv = f;
        return S_OK;
    }
    if (f->expose_shell_icon && guid_eq(riid, &k_iid_shell_icon)) {
        InterlockedIncrement(&f->refs);
        *ppv = &f->icon_vtbl;
        return S_OK;
    }
    if (f->expose_thf && guid_eq(riid, &k_iid_thf)) {
        InterlockedIncrement(&f->refs);
        *ppv = &f->thf_vtbl;
        return S_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gf_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestFolder *)self)->refs);
}
static ULONG WINAPI gf_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GuestFolder *)self)->refs);
}
static HRESULT WINAPI gf_unimpl(void *self) {
    (void)self;
    return HR_NOTIMPL;
}
static HRESULT WINAPI gf_get_attrs(void *self, UINT cidl, const void *const *apidl, DWORD *rgfInOut) {
    (void)cidl; (void)apidl;
    GuestFolder *f = (GuestFolder *)self;
    if (rgfInOut) {
        *rgfInOut &= f->attrs_out;
    }
    return S_OK;
}
static HRESULT WINAPI gf_get_ui_obj(
    void *self, HWND hwnd, UINT cidl, const void *const *apidl,
    const GUID *riid, UINT *rgfRes, void **ppv
) {
    (void)hwnd; (void)apidl; (void)rgfRes;
    GuestFolder *f = (GuestFolder *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (cidl == 0) f->ui_zero_cidl_calls++;
    if (guid_eq(riid, &k_iid_extract_icon_w)) {
        f->ui_w_calls++;
        if (f->ext_w) {
            InterlockedIncrement(&f->ext_w->refs);
            *ppv = f->ext_w;
            return S_OK;
        }
        return HR_NOINTERFACE;
    }
    if (guid_eq(riid, &k_iid_extract_icon_a)) {
        f->ui_a_calls++;
        if (f->ext_a) {
            InterlockedIncrement(&f->ext_a->refs);
            *ppv = f->ext_a;
            return S_OK;
        }
        return HR_NOINTERFACE;
    }
    return HR_NOINTERFACE;
}

static HRESULT WINAPI gf_icon_qi(void *p, const GUID *r, void **o) { return gf_qi(gf_from_icon(p), r, o); }
static ULONG   WINAPI gf_icon_addref(void *p) { return gf_addref(gf_from_icon(p)); }
static ULONG   WINAPI gf_icon_release(void *p) { return gf_release(gf_from_icon(p)); }
static HRESULT WINAPI gf_icon_get_icon_of(void *p, const void *pidl, UINT flags, int *piIdx) {
    (void)pidl; (void)flags;
    GuestFolder *f = gf_from_icon(p);
    f->icon_calls++;
    if (f->protect_page_on_icon_of) {
        DWORD old = 0;
        VirtualProtect(f->protect_page_on_icon_of, PAGE_STRIDE, PAGE_NOACCESS, &old);
    }
    if (piIdx) *piIdx = f->icon_idx;
    return f->icon_hr;
}

static HRESULT WINAPI gf_thf_qi(void *p, const GUID *r, void **o) { return gf_qi(gf_from_thf(p), r, o); }
static ULONG   WINAPI gf_thf_addref(void *p) { return gf_addref(gf_from_thf(p)); }
static ULONG   WINAPI gf_thf_release(void *p) { return gf_release(gf_from_thf(p)); }
static HRESULT WINAPI gf_thf_get_handler(
    void *p, const void *pidl, void *pbc, const GUID *riid, void **ppv
) {
    (void)pidl;
    GuestFolder *f = gf_from_thf(p);
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    f->thf_calls++;
    if (pbc) {
        void **vt = *(void ***)pbc;
        void *param = NULL;
        HRESULT hr = ((m_bindctx_get_param)vt[10])(pbc, L"GetAsyncHandler", &param);
        if (hr == S_OK && param) {
            f->thf_saw_async_param++;
            com_release_obj(param);
        }
    }
    if (guid_eq(riid, &k_iid_extract_icon_w) && f->ext_w) {
        InterlockedIncrement(&f->ext_w->refs);
        *ppv = f->ext_w;
        return S_OK;
    }
    return HR_NOINTERFACE;
}

static void *g_sf_vtbl[13] = {
    (void *)gf_qi, (void *)gf_addref, (void *)gf_release,
    (void *)gf_unimpl, (void *)gf_unimpl, (void *)gf_unimpl,
    (void *)gf_unimpl, (void *)gf_unimpl, (void *)gf_unimpl,
    (void *)gf_get_attrs, (void *)gf_get_ui_obj,
    (void *)gf_unimpl, (void *)gf_unimpl
};
static void *g_icon_vtbl[4] = {
    (void *)gf_icon_qi, (void *)gf_icon_addref, (void *)gf_icon_release,
    (void *)gf_icon_get_icon_of
};
static void *g_thf_vtbl[4] = {
    (void *)gf_thf_qi, (void *)gf_thf_addref, (void *)gf_thf_release,
    (void *)gf_thf_get_handler
};

static void init_folder(GuestFolder *f) {
    memset(f, 0, sizeof(*f));
    f->sf_vtbl = g_sf_vtbl;
    f->icon_vtbl = g_icon_vtbl;
    f->thf_vtbl = g_thf_vtbl;
    f->refs = 1;
}

static void init_extractor(GuestExtractor *e, int is_wide) {
    memset(e, 0, sizeof(*e));
    e->vtbl = is_wide ? g_ext_w_vtbl : g_ext_a_vtbl;
    e->refs = 1;
    e->is_wide = is_wide;
    e->loc_hr = S_OK;
    e->def_hr = HR_FAIL;
    e->extract_hr = HR_FAIL;
}

int main(void) {
    HMODULE ws      = LoadLibraryW(L"windows.storage.dll");
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE comctl  = LoadLibraryW(L"comctl32.dll");
    HMODULE user32  = LoadLibraryW(L"user32.dll");
    CHECK(ws && shell32 && comctl && user32);

    // 1. Ordinal-only export verification (#873 present, no named SHIconIndexFromPIDL).
    fn_SHIconIndexFromPIDL p_icon_from_pidl =
        (fn_SHIconIndexFromPIDL)(void *)GetProcAddress(ws, (LPCSTR)(uintptr_t)873);
    CHECK(p_icon_from_pidl != NULL);
    CHECK(GetProcAddress(ws, "SHIconIndexFromPIDL") == NULL);

    fn_SHGetDesktopFolder p_desktop =
        (fn_SHGetDesktopFolder)(void *)GetProcAddress(shell32, "SHGetDesktopFolder");
    fn_ILCreateFromPathW p_il_create =
        (fn_ILCreateFromPathW)(void *)GetProcAddress(shell32, "ILCreateFromPathW");
    fn_ILFree p_il_free =
        (fn_ILFree)(void *)GetProcAddress(shell32, "ILFree");
    fn_SHMapPIDLToSystemImageListIndex p_map_pidl =
        (fn_SHMapPIDLToSystemImageListIndex)(void *)GetProcAddress(shell32, "SHMapPIDLToSystemImageListIndex");
    fn_Shell_GetImageLists p_get_ilists =
        (fn_Shell_GetImageLists)(void *)GetProcAddress(shell32, "Shell_GetImageLists");
    fn_SHGetImageList p_get_ilist =
        (fn_SHGetImageList)(void *)GetProcAddress(shell32, "SHGetImageList");
    fn_SHGetStockIconInfo p_stock =
        (fn_SHGetStockIconInfo)(void *)GetProcAddress(shell32, "SHGetStockIconInfo");
    fn_Shell_GetCachedImageIndexW p_cached_idx =
        (fn_Shell_GetCachedImageIndexW)(void *)GetProcAddress(shell32, "Shell_GetCachedImageIndexW");
    fn_FileIconInit p_file_icon_init =
        (fn_FileIconInit)(void *)GetProcAddress(shell32, (LPCSTR)(uintptr_t)660);

    fn_ImageList_GetImageCount p_il_count =
        (fn_ImageList_GetImageCount)(void *)GetProcAddress(comctl, "ImageList_GetImageCount");
    fn_ImageList_GetIcon p_il_get_icon =
        (fn_ImageList_GetIcon)(void *)GetProcAddress(comctl, "ImageList_GetIcon");

    g_create_icon = (fn_CreateIcon)(void *)GetProcAddress(user32, "CreateIcon");
    g_destroy_icon = (fn_DestroyIcon)(void *)GetProcAddress(user32, "DestroyIcon");

    CHECK(p_desktop && p_il_create && p_il_free && p_map_pidl && p_get_ilists &&
          p_get_ilist && p_stock && p_cached_idx && p_file_icon_init &&
          p_il_count && p_il_get_icon && g_create_icon && g_destroy_icon);

    // 2. Null, guard-page (0x4000 stride), malformed PIDL, and unaligned I/O checks.
    BYTE *guard_pair = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(p_icon_from_pidl(NULL, NULL, 0, NULL) == HR_POINTER);
    CHECK(p_icon_from_pidl(NULL, NULL, 0, (int *)(guard_pair + PAGE_STRIDE)) == HR_POINTER);
    int idx = 123;
    CHECK(p_icon_from_pidl(NULL, NULL, 0, &idx) == HR_POINTER);
    CHECK(idx == -1);

    GuestFolder f_bad;
    init_folder(&f_bad);
    // Truncated PIDL straddling into PAGE_NOACCESS.
    BYTE *edge_pidl = guard_pair + PAGE_STRIDE - 3u;
    edge_pidl[0] = 6u; edge_pidl[1] = 0u; edge_pidl[2] = 0x72u;
    idx = 77;
    CHECK(p_icon_from_pidl(&f_bad, edge_pidl, 0, &idx) == HR_INVALIDARG);
    CHECK(idx == -1);
    CHECK(f_bad.refs == 1);

    // 3. Real SHGetDesktopFolder + filesystem directory matching real Shell image lists.
    WCHAR temp_root[260];
    DWORD tlen = GetTempPathW(260, temp_root);
    CHECK(tlen > 0 && tlen < 220);
    WCHAR test_dir[260];
    swprintf(test_dir, 260, L"%lsicon213_dir_%lu", temp_root, (unsigned long)GetCurrentProcessId());
    CreateDirectoryW(test_dir, NULL);

    void *desktop = NULL;
    CHECK(p_desktop(&desktop) == S_OK && desktop != NULL);
    void *dir_pidl = p_il_create(test_dir);
    CHECK(dir_pidl != NULL);

    int dir_closed = -1, dir_open = -1, mapped_large = -1;
    CHECK(p_icon_from_pidl(desktop, dir_pidl, 0, &dir_closed) == S_OK);
    CHECK(dir_closed >= 0);
    int mapped = p_map_pidl(desktop, dir_pidl, &mapped_large);
    CHECK(dir_closed == mapped && dir_closed == mapped_large);

    CHECK(p_icon_from_pidl(desktop, dir_pidl, GIL_OPENICON_V, &dir_open) == S_OK);
    CHECK(dir_open >= 0 && dir_open != dir_closed);

    void *himl_large = NULL, *himl_small = NULL;
    CHECK(p_get_ilists(&himl_large, &himl_small) && himl_large && himl_small);
    CHECK(dir_closed < p_il_count(himl_large));
    CHECK(dir_open < p_il_count(himl_small));

    void *ilist_com = NULL;
    CHECK(p_get_ilist(0, &k_iid_image_list, &ilist_com) == S_OK && ilist_com != NULL);
    com_release_obj(ilist_com);

    HICON h_dir = p_il_get_icon(himl_large, dir_closed, 0);
    CHECK(h_dir != NULL);
    CHECK(g_destroy_icon(h_dir));

    p_il_free(dir_pidl);
    com_release_obj(desktop);
    RemoveDirectoryW(test_dir);

    // 4. Unaligned PIDL + unaligned int* output + IShellIcon fast path & fallthrough.
    BYTE unaligned_buf[32];
    memset(unaligned_buf, 0, sizeof(unaligned_buf));
    BYTE *pidl_odd = unaligned_buf + 1;
    pidl_odd[0] = 4u; pidl_odd[1] = 0u; pidl_odd[2] = 0x72u; pidl_odd[3] = 0x11u;
    pidl_odd[4] = 0u; pidl_odd[5] = 0u;
    int *out_odd = (int *)(unaligned_buf + 13);

    GuestFolder f_icon;
    init_folder(&f_icon);
    f_icon.expose_shell_icon = 1;
    f_icon.icon_hr = S_OK;
    f_icon.icon_idx = 37;
    CHECK(p_icon_from_pidl(&f_icon, pidl_odd, 0, out_odd) == S_OK);
    int read_odd = 0;
    memcpy(&read_odd, out_odd, sizeof(int));
    CHECK(read_odd == 37);
    CHECK(f_icon.icon_calls == 1 && f_icon.ui_w_calls == 0 && f_icon.refs == 1);

    f_icon.icon_hr = HR_PENDING;
    f_icon.icon_idx = 19;
    idx = -1;
    CHECK(p_icon_from_pidl(&f_icon, pidl_odd, GIL_ASYNC_V, &idx) == HR_PENDING);
    CHECK(idx == 19 && f_icon.refs == 1);

    // IShellIcon returning -1 falls through to IExtractIconW ("*" + GIL_NOTFILENAME).
    GuestExtractor ext_star;
    init_extractor(&ext_star, 1);
    ext_star.loc_w = L"*";
    ext_star.loc_index = 77;
    ext_star.loc_flags = GIL_NOTFILENAME_V;
    f_icon.icon_hr = S_OK;
    f_icon.icon_idx = -1;
    f_icon.ext_w = &ext_star;
    idx = -1;
    CHECK(p_icon_from_pidl(&f_icon, pidl_odd, 0, &idx) == S_OK);
    CHECK(idx == 77 && ext_star.loc_calls == 1 && (ext_star.last_loc_flags & GIL_FORSHELL_V) != 0);
    CHECK(ext_star.refs == 1 && f_icon.refs == 1);

    // 5. Bit 0x4000 early-out -> E_PENDING + SIID_DOCNOASSOC stock index.
    int stock_doc = get_stock_index(p_stock, SIID_DOCNOASSOC_V);
    CHECK(stock_doc >= 0);

    GuestFolder f_early;
    init_folder(&f_early);
    f_early.ext_w = &ext_star;
    idx = -1;
    CHECK(p_icon_from_pidl(&f_early, pidl_odd, GIL_ASYNC_ONLY_V, &idx) == HR_PENDING);
    CHECK(idx == stock_doc && f_early.ui_w_calls == 0);

    // 6. IThumbnailHandlerFactory + IBindCtx("GetAsyncHandler") + GIL_ASYNC / GIL_DEFAULTICON.
    WCHAR sys_dir[260];
    DWORD slen = GetSystemDirectoryW(sys_dir, 260);
    CHECK(slen > 0 && slen < 230);
    WCHAR shell_dll[260];
    swprintf(shell_dll, 260, L"%ls\\shell32.dll", sys_dir);
    int expected_def = p_cached_idx(shell_dll, -4, 0);
    CHECK(expected_def >= 0);

    GuestExtractor ext_pending;
    init_extractor(&ext_pending, 1);
    ext_pending.loc_hr = HR_PENDING;
    ext_pending.def_hr = S_OK;
    ext_pending.def_w = shell_dll;
    ext_pending.def_index = -4;
    ext_pending.def_flags = 0;

    GuestFolder f_thf;
    init_folder(&f_thf);
    f_thf.expose_thf = 1;
    f_thf.ext_w = &ext_pending;

    idx = -1;
    CHECK(p_icon_from_pidl(&f_thf, pidl_odd, GIL_ASYNC_V, &idx) == HR_PENDING);
    CHECK(idx == expected_def);
    CHECK(f_thf.thf_calls == 1 && f_thf.thf_saw_async_param == 1 && ext_pending.def_calls == 1);
    CHECK(ext_pending.refs == 1 && f_thf.refs == 1);

    // Without GIL_ASYNC, E_PENDING from GetIconLocation becomes E_FAIL with stock_doc.
    idx = -1;
    CHECK(p_icon_from_pidl(&f_thf, pidl_odd, 0, &idx) == HR_FAIL);
    CHECK(idx == stock_doc && ext_pending.refs == 1);

    // Folder without IThumbnailHandlerFactory under GIL_ASYNC returns E_PENDING without GetUIObjectOf.
    GuestFolder f_no_thf;
    init_folder(&f_no_thf);
    f_no_thf.ext_w = &ext_star;
    idx = -1;
    CHECK(p_icon_from_pidl(&f_no_thf, pidl_odd, GIL_ASYNC_V, &idx) == HR_PENDING);
    CHECK(idx == stock_doc && f_no_thf.ui_w_calls == 0);

    // 7. Opaque custom HICON materialization, GIL_DONTCACHE, IExtractIconA fallback, and FileIconInit reset.
    BYTE pidl_custom[6] = { 4, 0, 0x72, 0x22, 0, 0 };
    GuestExtractor ext_custom_a;
    init_extractor(&ext_custom_a, 0);
    ext_custom_a.loc_a = "guest_ansi_opaque";
    ext_custom_a.loc_index = 5;
    ext_custom_a.loc_flags = GIL_NOTFILENAME_V;
    ext_custom_a.extract_hr = S_OK;
    ext_custom_a.make_icon = 1;
    ext_custom_a.icon_bgra[0] = 0x10; ext_custom_a.icon_bgra[1] = 0x30;
    ext_custom_a.icon_bgra[2] = 0xE8; ext_custom_a.icon_bgra[3] = 0xFF;

    GuestFolder f_ansi;
    init_folder(&f_ansi);
    f_ansi.ext_a = &ext_custom_a;

    int a_idx1 = -1, a_idx2 = -1;
    CHECK(p_icon_from_pidl(&f_ansi, pidl_custom, 0, &a_idx1) == S_OK);
    CHECK(a_idx1 >= 0 && f_ansi.ui_w_calls == 1 && f_ansi.ui_a_calls == 1 && ext_custom_a.extract_calls == 1);
    CHECK(p_icon_from_pidl(&f_ansi, pidl_custom, 0, &a_idx2) == S_OK);
    CHECK(a_idx1 == a_idx2);

    HICON h_custom = p_il_get_icon(himl_large, a_idx1, 0);
    CHECK(h_custom != NULL);
    CHECK(g_destroy_icon(h_custom));

    // GIL_DONTCACHE allocates distinct slots in ShellImages.
    GuestExtractor ext_dc;
    init_extractor(&ext_dc, 1);
    ext_dc.loc_w = L"guest_dc_token";
    ext_dc.loc_index = 1;
    ext_dc.loc_flags = GIL_NOTFILENAME_V | GIL_DONTCACHE_V;
    ext_dc.extract_hr = S_OK;
    ext_dc.make_icon = 1;
    ext_dc.icon_bgra[0] = 0x20; ext_dc.icon_bgra[1] = 0xE0;
    ext_dc.icon_bgra[2] = 0x20; ext_dc.icon_bgra[3] = 0xFF;

    GuestFolder f_dc;
    init_folder(&f_dc);
    f_dc.ext_w = &ext_dc;
    int dc1 = -1, dc2 = -1;
    CHECK(p_icon_from_pidl(&f_dc, pidl_custom, 0, &dc1) == S_OK);
    CHECK(p_icon_from_pidl(&f_dc, pidl_custom, 0, &dc2) == S_OK);
    CHECK(dc1 >= 0 && dc2 >= 0 && dc1 != dc2);

    // FileIconInit(FALSE) resets ShellImages; subsequent SHIconIndexFromPIDL re-materializes cleanly.
    CHECK(p_file_icon_init(FALSE) == TRUE);
    int after_reset = -1;
    CHECK(p_icon_from_pidl(&f_ansi, pidl_custom, 0, &after_reset) == S_OK);
    CHECK(after_reset >= 0);
    HICON h_after = p_il_get_icon(himl_large, after_reset, 0);
    CHECK(h_after != NULL);
    CHECK(g_destroy_icon(h_after));

    // 8. GetFallbackIcon paths (SIID_DOCASSOC, SIID_APPLICATION, SIID_FOLDER, SIID_DOCNOASSOC) -> S_FALSE.
    // Re-query stock indices after FileIconInit(FALSE) rebuilt ShellImages.
    int stock_doc2 = get_stock_index(p_stock, SIID_DOCNOASSOC_V);
    int stock_assoc = get_stock_index(p_stock, SIID_DOCASSOC_V);
    int stock_app = get_stock_index(p_stock, SIID_APPLICATION_V);
    int stock_folder = get_stock_index(p_stock, SIID_FOLDER_V);
    CHECK(stock_doc2 >= 0 && stock_assoc >= 0 && stock_app >= 0 && stock_folder >= 0);

    BYTE pidl_fb[6] = { 4, 0, 0x72, 0x33, 0, 0 };
    GuestExtractor ext_fb;
    GuestFolder f_fb;

    init_extractor(&ext_fb, 1);
    init_folder(&f_fb);
    ext_fb.loc_w = L"simdoc_fail";
    ext_fb.loc_flags = GIL_NOTFILENAME_V | GIL_SIMULATEDOC_V;
    f_fb.ext_w = &ext_fb;
    idx = -1;
    CHECK(p_icon_from_pidl(&f_fb, pidl_fb, 0, &idx) == S_FALSE);
    CHECK(idx == stock_assoc);

    init_extractor(&ext_fb, 1);
    init_folder(&f_fb);
    ext_fb.loc_w = L"C:\\missing\\sample.exe";
    ext_fb.loc_flags = GIL_PERINSTANCE_V;
    f_fb.ext_w = &ext_fb;
    idx = -1;
    CHECK(p_icon_from_pidl(&f_fb, pidl_fb, 0, &idx) == S_FALSE);
    CHECK(idx == stock_app);

    init_extractor(&ext_fb, 1);
    init_folder(&f_fb);
    ext_fb.loc_w = L"folder_fail";
    ext_fb.loc_flags = GIL_NOTFILENAME_V;
    f_fb.attrs_out = SFGAO_FOLDER_V;
    f_fb.ext_w = &ext_fb;
    idx = -1;
    CHECK(p_icon_from_pidl(&f_fb, pidl_fb, 0, &idx) == S_FALSE);
    CHECK(idx == stock_folder);

    init_extractor(&ext_fb, 1);
    init_folder(&f_fb);
    ext_fb.loc_w = L"plain_fail";
    ext_fb.loc_flags = GIL_NOTFILENAME_V;
    f_fb.ext_w = &ext_fb;
    idx = -1;
    CHECK(p_icon_from_pidl(&f_fb, pidl_fb, 0, &idx) == S_FALSE);
    CHECK(idx == stock_doc2);

    // 9. pidl == NULL calls GetUIObjectOf with cidl == 0.
    GuestFolder f_null;
    init_folder(&f_null);
    f_null.ext_w = &ext_star;
    idx = -1;
    CHECK(p_icon_from_pidl(&f_null, NULL, 0, &idx) == S_OK);
    CHECK(idx == 77 && f_null.ui_zero_cidl_calls == 1);

    // 10. Callback revalidation: GetIconOf revokes output page to PAGE_NOACCESS -> E_POINTER safely.
    BYTE *reval_page = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(reval_page != NULL);
    GuestFolder f_reval;
    init_folder(&f_reval);
    f_reval.expose_shell_icon = 1;
    f_reval.icon_hr = S_OK;
    f_reval.icon_idx = 51;
    f_reval.protect_page_on_icon_of = reval_page;
    CHECK(p_icon_from_pidl(&f_reval, pidl_fb, 0, (int *)reval_page) == HR_POINTER);
    CHECK(f_reval.refs == 1);

    CHECK(VirtualFree(reval_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(comctl));
    CHECK(FreeLibrary(shell32));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_icon213");
    return 0;
}
