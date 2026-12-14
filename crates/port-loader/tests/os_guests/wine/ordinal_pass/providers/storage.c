// Verify verified windows.storage.dll ordinal-only shell exports (#77, #95, #172,
// #244, #660, #740, #750): behavior, error paths, ownership, unaligned out slots,
// and ordinal-only visibility.
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <shellapi.h>
#include <shlobj.h>

typedef int (WINAPI *pfn_map_pidl)(IShellFolder *, PCUITEMID_CHILD, int *);
typedef PIDLIST_ABSOLUTE (WINAPI *pfn_log_il)(PCIDLIST_ABSOLUTE);
typedef HRESULT (WINAPI *pfn_create_links)(HWND, LPCSTR, IDataObject *, UINT, PIDLIST_ABSOLUTE *);
typedef BOOL (WINAPI *pfn_init_restricted)(LPCVOID, LPCWSTR);
typedef BOOL (WINAPI *pfn_file_icon_init)(BOOL);
typedef HRESULT (WINAPI *pfn_create_file_do)(
    PCIDLIST_ABSOLUTE, UINT, PCUITEMID_CHILD_ARRAY, IDataObject *, IDataObject **);
typedef HRESULT (WINAPI *pfn_get_attrs_do)(IDataObject *, DWORD, DWORD *, UINT *);

typedef HRESULT (WINAPI *pfn_sh_il_from_path)(LPCWSTR, PIDLIST_ABSOLUTE *, DWORD *);
typedef PUITEMID_CHILD (WINAPI *pfn_il_find_child)(PCIDLIST_ABSOLUTE, PCIDLIST_ABSOLUTE);
typedef void (WINAPI *pfn_il_free)(PIDLIST_RELATIVE);
typedef HRESULT (WINAPI *pfn_sh_get_desktop)(IShellFolder **);
typedef HRESULT (WINAPI *pfn_sh_get_folder_path_w)(HWND, int, HANDLE, DWORD, LPWSTR);
typedef BOOL (WINAPI *pfn_sh_get_path_w)(PCIDLIST_ABSOLUTE, LPWSTR);

typedef struct {
    IDataObjectVtbl *lpVtbl;
    LONG refs;
    const BYTE *hdrop_bytes;
    SIZE_T hdrop_len;
} guest_drop_object;

static const GUID k_iid_iunknown = {
    0x00000000, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_idataobject = {
    0x0000010E, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};

static HRESULT STDMETHODCALLTYPE guest_do_qi(IDataObject *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown) || IsEqualIID(riid, &k_iid_idataobject)) {
        self->lpVtbl->AddRef(self);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE guest_do_addref(IDataObject *self) {
    guest_drop_object *o = (guest_drop_object *)self;
    return (ULONG)InterlockedIncrement(&o->refs);
}

static ULONG STDMETHODCALLTYPE guest_do_release(IDataObject *self) {
    guest_drop_object *o = (guest_drop_object *)self;
    return (ULONG)InterlockedDecrement(&o->refs);
}

static HRESULT STDMETHODCALLTYPE guest_do_get_data(
    IDataObject *self, FORMATETC *fmt, STGMEDIUM *med) {
    guest_drop_object *o = (guest_drop_object *)self;
    if (!fmt || !med) return E_POINTER;
    if (!o->hdrop_bytes || fmt->cfFormat != CF_HDROP || !(fmt->tymed & TYMED_HGLOBAL)) {
        return DV_E_FORMATETC;
    }
    HGLOBAL mem = GlobalAlloc(GMEM_MOVEABLE, o->hdrop_len);
    if (!mem) return E_OUTOFMEMORY;
    void *dst = GlobalLock(mem);
    if (!dst) {
        GlobalFree(mem);
        return E_OUTOFMEMORY;
    }
    memcpy(dst, o->hdrop_bytes, o->hdrop_len);
    GlobalUnlock(mem);
    med->tymed = TYMED_HGLOBAL;
    med->hGlobal = mem;
    med->pUnkForRelease = NULL;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE guest_do_notimpl_2(IDataObject *self, FORMATETC *a, STGMEDIUM *b) {
    (void)self; (void)a; (void)b; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE guest_do_query(IDataObject *self, FORMATETC *fmt) {
    guest_drop_object *o = (guest_drop_object *)self;
    if (!fmt) return E_POINTER;
    if (o->hdrop_bytes && fmt->cfFormat == CF_HDROP && (fmt->tymed & TYMED_HGLOBAL)) return S_OK;
    return DV_E_FORMATETC;
}
static HRESULT STDMETHODCALLTYPE guest_do_canon(IDataObject *self, FORMATETC *a, FORMATETC *b) {
    (void)self; (void)a; (void)b; return DATA_S_SAMEFORMATETC;
}
static HRESULT STDMETHODCALLTYPE guest_do_set(IDataObject *self, FORMATETC *a, STGMEDIUM *b, BOOL c) {
    (void)self; (void)a; (void)b; (void)c; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE guest_do_enum_fmt(IDataObject *self, DWORD dir, IEnumFORMATETC **out) {
    (void)self; (void)dir; if (out) *out = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE guest_do_dadvise(
    IDataObject *self, FORMATETC *a, DWORD b, IAdviseSink *c, DWORD *d) {
    (void)self; (void)a; (void)b; (void)c; if (d) *d = 0; return OLE_E_ADVISENOTSUPPORTED;
}
static HRESULT STDMETHODCALLTYPE guest_do_dunadvise(IDataObject *self, DWORD a) {
    (void)self; (void)a; return OLE_E_ADVISENOTSUPPORTED;
}
static HRESULT STDMETHODCALLTYPE guest_do_enum_advise(IDataObject *self, IEnumSTATDATA **out) {
    (void)self; if (out) *out = NULL; return OLE_E_ADVISENOTSUPPORTED;
}

static IDataObjectVtbl guest_do_vtbl = {
    guest_do_qi,
    guest_do_addref,
    guest_do_release,
    guest_do_get_data,
    guest_do_notimpl_2,
    guest_do_query,
    guest_do_canon,
    guest_do_set,
    guest_do_enum_fmt,
    guest_do_dadvise,
    guest_do_dunadvise,
    guest_do_enum_advise,
};

static SIZE_T build_hdrop(BYTE *buf, SIZE_T cap, const WCHAR *p1, const WCHAR *p2) {
    DROPFILES hdr = {0};
    hdr.pFiles = sizeof(DROPFILES);
    hdr.fWide = TRUE;
    SIZE_T n1 = wcslen(p1) + 1;
    SIZE_T n2 = wcslen(p2) + 1;
    SIZE_T total = sizeof(DROPFILES) + (n1 + n2 + 1) * sizeof(WCHAR);
    if (total > cap) return 0;
    memcpy(buf, &hdr, sizeof(hdr));
    WCHAR *cur = (WCHAR *)(buf + sizeof(DROPFILES));
    memcpy(cur, p1, n1 * sizeof(WCHAR));
    cur += n1;
    memcpy(cur, p2, n2 * sizeof(WCHAR));
    cur += n2;
    *cur = 0;
    return total;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mod = LoadLibraryW(L"windows.storage.dll");
    CHECK(mod != NULL);

    // Resolve all 7 replaced exports by ordinal and verify ordinal-only visibility.
    pfn_map_pidl p_map = (pfn_map_pidl)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(77));
    pfn_log_il p_log_il = (pfn_log_il)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(95));
    pfn_create_links p_links = (pfn_create_links)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(172));
    pfn_init_restricted p_init_r = (pfn_init_restricted)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(244));
    pfn_file_icon_init p_icon_init = (pfn_file_icon_init)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(660));
    pfn_create_file_do p_create_do = (pfn_create_file_do)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(740));
    pfn_get_attrs_do p_get_attrs = (pfn_get_attrs_do)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(750));
    CHECK(p_map && p_log_il && p_links && p_init_r && p_icon_init && p_create_do && p_get_attrs);

    CHECK(!GetProcAddress(mod, "#77") && !GetProcAddress(mod, "SHMapPIDLToSystemImageListIndex"));
    CHECK(!GetProcAddress(mod, "#95") && !GetProcAddress(mod, "SHLogILFromFSIL"));
    CHECK(!GetProcAddress(mod, "#172") && !GetProcAddress(mod, "SHCreateLinks"));
    CHECK(!GetProcAddress(mod, "#244") && !GetProcAddress(mod, "SHInitRestricted"));
    CHECK(!GetProcAddress(mod, "#660") && !GetProcAddress(mod, "FileIconInit"));
    CHECK(!GetProcAddress(mod, "#740") && !GetProcAddress(mod, "SHCreateFileDataObject"));
    CHECK(!GetProcAddress(mod, "#750") && !GetProcAddress(mod, "SHGetAttributesFromDataObject"));

    pfn_sh_il_from_path p_il_from_path = (pfn_sh_il_from_path)(void *)GetProcAddress(mod, "SHILCreateFromPath");
    pfn_il_find_child p_il_find_child = (pfn_il_find_child)(void *)GetProcAddress(mod, "ILFindChild");
    pfn_il_free p_il_free = (pfn_il_free)(void *)GetProcAddress(mod, "ILFree");
    pfn_sh_get_desktop p_get_desktop = (pfn_sh_get_desktop)(void *)GetProcAddress(mod, "SHGetDesktopFolder");
    pfn_sh_get_folder_path_w p_get_folder = (pfn_sh_get_folder_path_w)(void *)GetProcAddress(mod, "SHGetFolderPathW");
    pfn_sh_get_path_w p_get_path_w = (pfn_sh_get_path_w)(void *)GetProcAddress(mod, "SHGetPathFromIDListW");
    CHECK(p_il_from_path && p_il_find_child && p_il_free && p_get_desktop && p_get_folder && p_get_path_w);

    // #244 SHInitRestricted
    CHECK(p_init_r(NULL, NULL) == TRUE);
    CHECK(p_init_r(NULL, L"Policy") == TRUE);
    CHECK(p_init_r(NULL, L"Software\\Microsoft\\Windows\\CurrentVersion\\Policies") == TRUE);
    CHECK(p_init_r(NULL, L"Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer") == FALSE);
    CHECK(p_init_r(NULL, L"NotAPolicyKey") == FALSE);

    // #660 FileIconInit
    CHECK(p_icon_init(FALSE) == TRUE);
    SetLastError(0);
    CHECK(p_icon_init(TRUE) == FALSE && GetLastError() == ERROR_NOT_SUPPORTED);

    // Create isolated temporary guest directory, subfolder, file, and Links directory.
    WCHAR temp[MAX_PATH], root[MAX_PATH], sub[MAX_PATH], doc[MAX_PATH], links_w[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n > 0 && n < MAX_PATH - 48 && GetTempFileNameW(temp, L"wso", 0, root));
    CHECK(DeleteFileW(root) && CreateDirectoryW(root, NULL));
    wcscpy(sub, root); wcscat(sub, L"\\Sub");
    wcscpy(doc, root); wcscat(doc, L"\\sample.txt");
    wcscpy(links_w, root); wcscat(links_w, L"\\Links");
    CHECK(CreateDirectoryW(sub, NULL) && CreateDirectoryW(links_w, NULL));
    HANDLE fh = CreateFileW(doc, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(fh != INVALID_HANDLE_VALUE && CloseHandle(fh));

    PIDLIST_ABSOLUTE root_pidl = NULL, sub_pidl = NULL, doc_pidl = NULL;
    CHECK(p_il_from_path(root, &root_pidl, NULL) == S_OK && root_pidl);
    CHECK(p_il_from_path(sub, &sub_pidl, NULL) == S_OK && sub_pidl);
    CHECK(p_il_from_path(doc, &doc_pidl, NULL) == S_OK && doc_pidl);
    PCUITEMID_CHILD c_sub = p_il_find_child(root_pidl, sub_pidl);
    PCUITEMID_CHILD c_doc = p_il_find_child(root_pidl, doc_pidl);
    CHECK(c_sub && c_doc);

    // #77 SHMapPIDLToSystemImageListIndex: invalid folder and unaligned output check.
    CHECK(p_map(NULL, NULL, NULL) == -1);
    IShellFolder *desktop = NULL;
    CHECK(p_get_desktop(&desktop) == S_OK && desktop);
    BYTE sel_buf[8];
    memset(sel_buf, 0xCC, sizeof(sel_buf));
    int *p_sel = (int *)(sel_buf + 1);
    int icon_idx = p_map(desktop, doc_pidl, p_sel);
    int sel_val = -1;
    memcpy(&sel_val, p_sel, sizeof(sel_val));
    CHECK(icon_idx >= 0 && sel_val == icon_idx && sel_buf[0] == 0xCC && sel_buf[5] == 0xCC);
    desktop->lpVtbl->Release(desktop);

    // #95 SHLogILFromFSIL
    CHECK(p_log_il(NULL) == NULL);
    CHECK(p_log_il(doc_pidl) == NULL);
    WCHAR docs_path[MAX_PATH] = {0};
    CHECK(p_get_folder(NULL, CSIDL_PERSONAL | CSIDL_FLAG_CREATE, NULL, 0, docs_path) == S_OK);
    PIDLIST_ABSOLUTE docs_pidl = NULL;
    CHECK(p_il_from_path(docs_path, &docs_pidl, NULL) == S_OK && docs_pidl);
    PIDLIST_ABSOLUTE logical = p_log_il(docs_pidl);
    CHECK(logical != NULL);
    p_il_free(logical);
    p_il_free(docs_pidl);

    // #740 SHCreateFileDataObject: error checks + unaligned output slot.
    CHECK(p_create_do(root_pidl, 1, &c_doc, NULL, NULL) == E_POINTER);
    IDataObject *bad_obj = (IDataObject *)(UINT_PTR)1;
    CHECK(p_create_do(root_pidl, 1, &c_doc, (IDataObject *)(UINT_PTR)0x10, &bad_obj) == E_INVALIDARG);
    CHECK(bad_obj == NULL);

    PCUITEMID_CHILD both[2] = {c_sub, c_doc};
    BYTE do_buf[12];
    memset(do_buf, 0x5A, sizeof(do_buf));
    IDataObject **p_unaligned_do = (IDataObject **)(do_buf + 1);
    CHECK(p_create_do(root_pidl, 2, both, NULL, p_unaligned_do) == S_OK);
    CHECK(do_buf[0] == 0x5A && do_buf[9] == 0x5A);
    IDataObject *mixed_do = NULL;
    memcpy(&mixed_do, p_unaligned_do, sizeof(mixed_do));
    CHECK(mixed_do != NULL);

    IDataObject *single_folder_do = NULL;
    CHECK(p_create_do(root_pidl, 1, &c_sub, NULL, &single_folder_do) == S_OK && single_folder_do);
    IDataObject *single_doc_do = NULL;
    CHECK(p_create_do(root_pidl, 1, &c_doc, NULL, &single_doc_do) == S_OK && single_doc_do);

    // #750 SHGetAttributesFromDataObject: CIDA, single vs mixed intersection, unaligned, NULL, HDROP, non-shell.
    DWORD attrs = 0xFFFF;
    UINT count = 99;
    CHECK(p_get_attrs(NULL, SFGAO_FILESYSTEM, &attrs, &count) == S_OK && attrs == 0 && count == 0);
    CHECK(p_get_attrs((IDataObject *)(UINT_PTR)0x10, SFGAO_FILESYSTEM, &attrs, &count) == E_INVALIDARG);

    CHECK(p_get_attrs(single_folder_do, SFGAO_FILESYSTEM | SFGAO_FOLDER, &attrs, &count) == S_OK);
    CHECK(count == 1 && attrs == (SFGAO_FILESYSTEM | SFGAO_FOLDER));

    BYTE attr_buf[8], cnt_buf[8];
    memset(attr_buf, 0xA5, sizeof(attr_buf));
    memset(cnt_buf, 0x3C, sizeof(cnt_buf));
    CHECK(p_get_attrs(mixed_do, SFGAO_FILESYSTEM | SFGAO_FOLDER, (DWORD *)(attr_buf + 1), (UINT *)(cnt_buf + 1)) == S_OK);
    CHECK(attr_buf[0] == 0xA5 && attr_buf[5] == 0xA5 && cnt_buf[0] == 0x3C && cnt_buf[5] == 0x3C);
    memcpy(&attrs, attr_buf + 1, sizeof(attrs));
    memcpy(&count, cnt_buf + 1, sizeof(count));
    CHECK(count == 2 && attrs == SFGAO_FILESYSTEM);

    // CF_HDROP-only guest IDataObject fallback path.
    BYTE hdrop_raw[2048];
    SIZE_T hdrop_sz = build_hdrop(hdrop_raw, sizeof(hdrop_raw), sub, doc);
    CHECK(hdrop_sz > sizeof(DROPFILES));
    guest_drop_object hdrop_do = {&guest_do_vtbl, 1, hdrop_raw, hdrop_sz};
    attrs = 0; count = 0;
    CHECK(p_get_attrs((IDataObject *)&hdrop_do, SFGAO_FILESYSTEM | SFGAO_FOLDER, &attrs, &count) == S_OK);
    CHECK(count == 2 && attrs == SFGAO_FILESYSTEM && hdrop_do.refs == 1);

    // Non-shell guest IDataObject returns S_FALSE with zeroed outputs.
    guest_drop_object empty_do = {&guest_do_vtbl, 1, NULL, 0};
    attrs = 0xDEADBEEF; count = 7;
    CHECK(p_get_attrs((IDataObject *)&empty_do, SFGAO_FILESYSTEM, &attrs, &count) == S_FALSE);
    CHECK(attrs == 0 && count == 0);

    // #172 SHCreateLinks: flag check, multi-selection rejection, single link creation + unaligned out.
    char links_a[MAX_PATH] = {0};
    CHECK(WideCharToMultiByte(CP_ACP, 0, links_w, -1, links_a, MAX_PATH, NULL, NULL) > 0);
    CHECK(p_links(NULL, links_a, single_doc_do, 4, NULL) == E_INVALIDARG);
    /* The Shell32 backend rejects multi-item selections before creating any links. */
    CHECK(p_links(NULL, links_a, mixed_do, 1, NULL) == E_NOTIMPL);

    BYTE lnk_buf[12];
    memset(lnk_buf, 0x77, sizeof(lnk_buf));
    CHECK(p_links(NULL, links_a, single_doc_do, 1, (PIDLIST_ABSOLUTE *)(lnk_buf + 1)) == S_OK);
    CHECK(lnk_buf[0] == 0x77 && lnk_buf[9] == 0x77);
    PIDLIST_ABSOLUTE lnk_pidl = NULL;
    memcpy(&lnk_pidl, lnk_buf + 1, sizeof(lnk_pidl));
    CHECK(lnk_pidl != NULL);
    WCHAR lnk_path[MAX_PATH] = {0};
    CHECK(p_get_path_w(lnk_pidl, lnk_path) && GetFileAttributesW(lnk_path) != INVALID_FILE_ATTRIBUTES);
    p_il_free(lnk_pidl);

    single_doc_do->lpVtbl->Release(single_doc_do);
    single_folder_do->lpVtbl->Release(single_folder_do);
    mixed_do->lpVtbl->Release(mixed_do);
    p_il_free(doc_pidl);
    p_il_free(sub_pidl);
    p_il_free(root_pidl);

    CHECK(DeleteFileW(lnk_path) && DeleteFileW(doc));
    CHECK(RemoveDirectoryW(links_w) && RemoveDirectoryW(sub) && RemoveDirectoryW(root));
    puts("PASS storage");
    return 0;
}
