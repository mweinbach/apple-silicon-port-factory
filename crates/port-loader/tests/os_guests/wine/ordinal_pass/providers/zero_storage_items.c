// Dynamic Win64 guest checks for windows.storage.dll storage-item and shell-item
// helpers: CreateStorageItemFromPath_FullTrustCaller (+ Wine ordinal #5),
// STORAGE_CreateStorageItemFromPath_FullTrustCaller,
// STORAGE_GetShellItemFromStorageItem, #923 (GetShellItemFromStorageItem),
// STORAGE_SHGetDesktopFolderWorker, SHCreateItemWithParentAndChildId, and
// SHCreateShellItemArrayWithFolderParent.
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <shellapi.h>
#include <shlobj.h>

typedef void *HSTRING_VAL;

typedef HRESULT (WINAPI *pfn_create_storage_item)(LPCWSTR, DWORD, REFIID, void **);
typedef HRESULT (WINAPI *pfn_get_shell_item)(IUnknown *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_get_desktop_worker)(IShellFolder **);
typedef HRESULT (WINAPI *pfn_create_item_child_id)(IShellFolder *, IUnknown *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_create_array_folder_parent)(
    IShellFolder *, UINT, PCUITEMID_CHILD_ARRAY, IShellItemArray **);

typedef HRESULT (WINAPI *pfn_sh_il_from_path)(LPCWSTR, PIDLIST_ABSOLUTE *, DWORD *);
typedef PUITEMID_CHILD (WINAPI *pfn_il_find_child)(PCIDLIST_ABSOLUTE, PCIDLIST_ABSOLUTE);
typedef void (WINAPI *pfn_il_free)(PIDLIST_RELATIVE);
typedef BOOL (WINAPI *pfn_il_is_equal)(PCIDLIST_ABSOLUTE, PCIDLIST_ABSOLUTE);
typedef HRESULT (WINAPI *pfn_sh_bind_to_object)(
    IShellFolder *, PCUIDLIST_RELATIVE, IBindCtx *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_sh_get_idlist_from_object)(IUnknown *, PIDLIST_ABSOLUTE *);
typedef HRESULT (WINAPI *pfn_sh_create_item_from_parsing_name)(
    LPCWSTR, IBindCtx *, REFIID, void **);

typedef HRESULT (WINAPI *pfn_win_create_string)(LPCWSTR, UINT32, HSTRING_VAL *);
typedef LPCWSTR (WINAPI *pfn_win_get_raw_buf)(HSTRING_VAL, UINT32 *);
typedef HRESULT (WINAPI *pfn_win_delete_string)(HSTRING_VAL);
typedef void (WINAPI *pfn_co_task_mem_free)(void *);

static const GUID k_iid_iunknown = {
    0x00000000, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iinspectable = {
    0xAF86E2E0, 0xB12D, 0x4C6A, {0x9C, 0x5A, 0xD7, 0xAA, 0x65, 0x10, 0x1E, 0x90}};
static const GUID k_iid_istorage_item = {
    0x4207A996, 0xCA2F, 0x42F7, {0xBD, 0xE8, 0x8B, 0x10, 0x45, 0x7A, 0x7F, 0x30}};
static const GUID k_iid_istorage_folder = {
    0x72D1CB78, 0xB3EF, 0x4F75, {0xA8, 0x0B, 0x6F, 0xD9, 0xDA, 0xE2, 0x94, 0x4B}};
static const GUID k_iid_istorage_file = {
    0xFA3F6186, 0x4214, 0x428C, {0xA6, 0x4C, 0x14, 0xC9, 0xAC, 0x73, 0x15, 0xEA}};
static const GUID k_iid_internal_cross_process = {
    0xD75C13BB, 0x3883, 0x4BD2, {0x9B, 0x7A, 0x33, 0x4F, 0xF6, 0xD8, 0x30, 0x66}};
static const GUID k_iid_ishell_folder = {
    0x000214E6, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishell_item = {
    0x43826D1E, 0xE718, 0x42EE, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_ishell_item2 = {
    0x7E9FB0D3, 0x919F, 0x4307, {0xAB, 0x2E, 0x9B, 0x18, 0x60, 0x31, 0x0C, 0x93}};
static const GUID k_iid_ishell_item_array = {
    0xB63EA76D, 0x1F85, 0x456F, {0xA1, 0x9C, 0x48, 0x15, 0x9E, 0xFA, 0x85, 0x8B}};
static const GUID k_iid_ichild_id = {
    0xC412BF5B, 0x91EA, 0x4904, {0xB3, 0x4A, 0x85, 0x55, 0x04, 0xFB, 0xBF, 0x0B}};

// Minimal WinRT IStorageItem / IStorageFile vtables for direct guest calls.
typedef struct storage_item_iface storage_item_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(storage_item_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(storage_item_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(storage_item_iface *);
    HRESULT (STDMETHODCALLTYPE *GetIids)(storage_item_iface *, ULONG *, GUID **);
    HRESULT (STDMETHODCALLTYPE *GetRuntimeClassName)(storage_item_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *GetTrustLevel)(storage_item_iface *, INT32 *);
    HRESULT (STDMETHODCALLTYPE *RenameDefault)(storage_item_iface *, HSTRING_VAL, void **);
    HRESULT (STDMETHODCALLTYPE *Rename)(storage_item_iface *, HSTRING_VAL, INT32, void **);
    HRESULT (STDMETHODCALLTYPE *DeleteDefault)(storage_item_iface *, void **);
    HRESULT (STDMETHODCALLTYPE *Delete)(storage_item_iface *, INT32, void **);
    HRESULT (STDMETHODCALLTYPE *GetBasicPropertiesAsync)(storage_item_iface *, void **);
    HRESULT (STDMETHODCALLTYPE *get_Name)(storage_item_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *get_Path)(storage_item_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *get_Attributes)(storage_item_iface *, UINT32 *);
    HRESULT (STDMETHODCALLTYPE *get_DateCreated)(storage_item_iface *, INT64 *);
    HRESULT (STDMETHODCALLTYPE *IsOfType)(storage_item_iface *, INT32, BYTE *);
} storage_item_vtbl;

struct storage_item_iface {
    const storage_item_vtbl *lpVtbl;
};

typedef struct storage_file_iface storage_file_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(storage_file_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(storage_file_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(storage_file_iface *);
    HRESULT (STDMETHODCALLTYPE *GetIids)(storage_file_iface *, ULONG *, GUID **);
    HRESULT (STDMETHODCALLTYPE *GetRuntimeClassName)(storage_file_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *GetTrustLevel)(storage_file_iface *, INT32 *);
    HRESULT (STDMETHODCALLTYPE *get_FileType)(storage_file_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *get_ContentType)(storage_file_iface *, HSTRING_VAL *);
} storage_file_vtbl;

struct storage_file_iface {
    const storage_file_vtbl *lpVtbl;
};

// Guest COM object implementing IStorageItemInternalAvailableCrossProcess.
typedef struct guest_internal_bridge guest_internal_bridge;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_internal_bridge *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_internal_bridge *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_internal_bridge *);
    HRESULT (STDMETHODCALLTYPE *GetShellItem)(guest_internal_bridge *, REFIID, void **);
} guest_internal_vtbl;

struct guest_internal_bridge {
    const guest_internal_vtbl *lpVtbl;
    LONG refs;
    LPCWSTR path;
    int calls;
    pfn_sh_create_item_from_parsing_name create_item;
};

static HRESULT STDMETHODCALLTYPE gb_qi(guest_internal_bridge *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown) || IsEqualIID(riid, &k_iid_internal_cross_process)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gb_addref(guest_internal_bridge *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gb_release(guest_internal_bridge *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static HRESULT STDMETHODCALLTYPE gb_get_shell_item(
    guest_internal_bridge *self, REFIID riid, void **ppv) {
    self->calls++;
    return self->create_item(self->path, NULL, riid, ppv);
}
static const guest_internal_vtbl k_gb_vtbl = {gb_qi, gb_addref, gb_release, gb_get_shell_item};

// Guest COM object implementing ONLY IStorageItem (for fallback path verification).
typedef struct {
    const storage_item_vtbl *lpVtbl;
    LONG refs;
    LPCWSTR path;
    pfn_win_create_string create_str;
} guest_storage_item_only;

static HRESULT STDMETHODCALLTYPE gsi_qi(storage_item_iface *iface, REFIID riid, void **ppv) {
    guest_storage_item_only *self = (guest_storage_item_only *)iface;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown) || IsEqualIID(riid, &k_iid_iinspectable) ||
        IsEqualIID(riid, &k_iid_istorage_item)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gsi_addref(storage_item_iface *iface) {
    return (ULONG)InterlockedIncrement(&((guest_storage_item_only *)iface)->refs);
}
static ULONG STDMETHODCALLTYPE gsi_release(storage_item_iface *iface) {
    return (ULONG)InterlockedDecrement(&((guest_storage_item_only *)iface)->refs);
}
static HRESULT STDMETHODCALLTYPE gsi_notimpl_2(storage_item_iface *s, HSTRING_VAL a, void **o) {
    (void)s; (void)a; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsi_notimpl_3(
    storage_item_iface *s, HSTRING_VAL a, INT32 b, void **o) {
    (void)s; (void)a; (void)b; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsi_notimpl_1(storage_item_iface *s, void **o) {
    (void)s; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsi_notimpl_1i(storage_item_iface *s, INT32 a, void **o) {
    (void)s; (void)a; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsi_get_iids(storage_item_iface *s, ULONG *c, GUID **i) {
    (void)s; if (c) *c = 0; if (i) *i = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsi_get_rcn(storage_item_iface *s, HSTRING_VAL *o) {
    (void)s; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsi_get_trust(storage_item_iface *s, INT32 *o) {
    (void)s; if (!o) return E_POINTER; *o = 0; return S_OK;
}
static HRESULT STDMETHODCALLTYPE gsi_get_name(storage_item_iface *s, HSTRING_VAL *o) {
    (void)s; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsi_get_path(storage_item_iface *iface, HSTRING_VAL *out) {
    guest_storage_item_only *self = (guest_storage_item_only *)iface;
    if (!out) return E_POINTER;
    return self->create_str(self->path, (UINT32)wcslen(self->path), out);
}
static HRESULT STDMETHODCALLTYPE gsi_get_attrs(storage_item_iface *s, UINT32 *o) {
    (void)s; if (!o) return E_POINTER; *o = 0; return S_OK;
}
static HRESULT STDMETHODCALLTYPE gsi_get_date(storage_item_iface *s, INT64 *o) {
    (void)s; if (!o) return E_POINTER; *o = 0; return S_OK;
}
static HRESULT STDMETHODCALLTYPE gsi_is_of_type(storage_item_iface *s, INT32 t, BYTE *o) {
    (void)s; if (!o) return E_POINTER; *o = (t == 1) ? 1 : 0; return S_OK;
}
static const storage_item_vtbl k_gsi_vtbl = {
    gsi_qi, gsi_addref, gsi_release, gsi_get_iids, gsi_get_rcn, gsi_get_trust,
    gsi_notimpl_2, gsi_notimpl_3, gsi_notimpl_1, gsi_notimpl_1i, gsi_notimpl_1,
    gsi_get_name, gsi_get_path, gsi_get_attrs, gsi_get_date, gsi_is_of_type,
};

// Unrelated IUnknown object for negative GetShellItemFromStorageItem test.
typedef struct guest_unrelated guest_unrelated;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_unrelated *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_unrelated *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_unrelated *);
} guest_unrelated_vtbl;
struct guest_unrelated {
    const guest_unrelated_vtbl *lpVtbl;
    LONG refs;
};
static HRESULT STDMETHODCALLTYPE gu_qi(guest_unrelated *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gu_addref(guest_unrelated *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gu_release(guest_unrelated *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static const guest_unrelated_vtbl k_gu_vtbl = {gu_qi, gu_addref, gu_release};

// Guest COM object implementing IChildId (slot 3 returns PCUITEMID_CHILD).
typedef struct guest_child_id guest_child_id;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_child_id *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_child_id *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_child_id *);
    PCUITEMID_CHILD (STDMETHODCALLTYPE *GetIDList)(guest_child_id *);
} guest_child_id_vtbl;
struct guest_child_id {
    const guest_child_id_vtbl *lpVtbl;
    LONG refs;
    PCUITEMID_CHILD pidl;
    int calls;
};
static HRESULT STDMETHODCALLTYPE gcid_qi(guest_child_id *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown) || IsEqualIID(riid, &k_iid_ichild_id)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gcid_addref(guest_child_id *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gcid_release(guest_child_id *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static PCUITEMID_CHILD STDMETHODCALLTYPE gcid_get_idlist(guest_child_id *self) {
    self->calls++;
    return self->pidl;
}
static const guest_child_id_vtbl k_gcid_vtbl = {
    gcid_qi, gcid_addref, gcid_release, gcid_get_idlist};

static BOOL shell_item_path_equals(
    IShellItem *item, LPCWSTR expected, pfn_co_task_mem_free co_free) {
    LPWSTR got = NULL;
    if (item->lpVtbl->GetDisplayName(item, SIGDN_FILESYSPATH, &got) != S_OK || !got) {
        return FALSE;
    }
    BOOL ok = (_wcsicmp(got, expected) == 0);
    co_free(got);
    return ok;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE mod = LoadLibraryW(L"windows.storage.dll");
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(mod && combase && ole32);
    CHECK(is_port_builtin(mod));

    // Resolve all 7 target exports and verify ordinal-only visibility for #923.
    pfn_create_storage_item p_create_item = (pfn_create_storage_item)(void *)GetProcAddress(
        mod, "CreateStorageItemFromPath_FullTrustCaller");
    pfn_create_storage_item p_create_item_ord5 = (pfn_create_storage_item)(void *)GetProcAddress(
        mod, MAKEINTRESOURCEA(5));
    pfn_create_storage_item p_storage_create_item =
        (pfn_create_storage_item)(void *)GetProcAddress(
            mod, "STORAGE_CreateStorageItemFromPath_FullTrustCaller");
    pfn_get_shell_item p_storage_get_shell = (pfn_get_shell_item)(void *)GetProcAddress(
        mod, "STORAGE_GetShellItemFromStorageItem");
    pfn_get_shell_item p_ord923 = (pfn_get_shell_item)(void *)GetProcAddress(
        mod, MAKEINTRESOURCEA(923));
    pfn_get_desktop_worker p_desktop_worker = (pfn_get_desktop_worker)(void *)GetProcAddress(
        mod, "STORAGE_SHGetDesktopFolderWorker");
    pfn_create_item_child_id p_create_with_child_id =
        (pfn_create_item_child_id)(void *)GetProcAddress(mod, "SHCreateItemWithParentAndChildId");
    pfn_create_array_folder_parent p_create_array_folder =
        (pfn_create_array_folder_parent)(void *)GetProcAddress(
            mod, "SHCreateShellItemArrayWithFolderParent");

    CHECK(p_create_item && p_create_item_ord5 && p_storage_create_item);
    CHECK(p_storage_get_shell && p_ord923 && p_desktop_worker);
    CHECK(p_create_with_child_id && p_create_array_folder);
    CHECK(!GetProcAddress(mod, "#923") && !GetProcAddress(mod, "GetShellItemFromStorageItem"));

    pfn_sh_il_from_path p_il_from_path =
        (pfn_sh_il_from_path)(void *)GetProcAddress(mod, "SHILCreateFromPath");
    pfn_il_find_child p_il_find_child =
        (pfn_il_find_child)(void *)GetProcAddress(mod, "ILFindChild");
    pfn_il_free p_il_free = (pfn_il_free)(void *)GetProcAddress(mod, "ILFree");
    pfn_il_is_equal p_il_is_equal = (pfn_il_is_equal)(void *)GetProcAddress(mod, "ILIsEqual");
    pfn_sh_bind_to_object p_bind_to_obj =
        (pfn_sh_bind_to_object)(void *)GetProcAddress(mod, "SHBindToObject");
    pfn_sh_get_idlist_from_object p_get_idlist =
        (pfn_sh_get_idlist_from_object)(void *)GetProcAddress(mod, "SHGetIDListFromObject");
    pfn_sh_create_item_from_parsing_name p_create_from_path =
        (pfn_sh_create_item_from_parsing_name)(void *)GetProcAddress(
            mod, "SHCreateItemFromParsingName");
    pfn_win_create_string p_win_create_str =
        (pfn_win_create_string)(void *)GetProcAddress(combase, "WindowsCreateString");
    pfn_win_get_raw_buf p_win_get_raw =
        (pfn_win_get_raw_buf)(void *)GetProcAddress(combase, "WindowsGetStringRawBuffer");
    pfn_win_delete_string p_win_del_str =
        (pfn_win_delete_string)(void *)GetProcAddress(combase, "WindowsDeleteString");
    pfn_co_task_mem_free p_co_free =
        (pfn_co_task_mem_free)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    CHECK(p_il_from_path && p_il_find_child && p_il_free && p_il_is_equal && p_bind_to_obj);
    CHECK(p_get_idlist && p_create_from_path && p_win_create_str && p_win_get_raw);
    CHECK(p_win_del_str && p_co_free);

    // Prepare isolated guest-local directory, subfolder, and file.
    WCHAR temp[MAX_PATH], root[MAX_PATH], sub[MAX_PATH], doc[MAX_PATH];
    WCHAR missing[MAX_PATH], missing_dir[MAX_PATH], future[MAX_PATH], ext_sub[MAX_PATH + 8];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n > 0 && n < MAX_PATH - 64 && GetTempFileNameW(temp, L"wsi", 0, root));
    CHECK(DeleteFileW(root) && CreateDirectoryW(root, NULL));
    wcscpy(sub, root); wcscat(sub, L"\\SubDir");
    wcscpy(doc, root); wcscat(doc, L"\\note.txt");
    wcscpy(missing, root); wcscat(missing, L"\\absent.txt");
    wcscpy(missing_dir, root); wcscat(missing_dir, L"\\NoDir\\absent.txt");
    wcscpy(future, root); wcscat(future, L"\\future.dat");
    wcscpy(ext_sub, L"\\\\?\\"); wcscat(ext_sub, sub); wcscat(ext_sub, L"\\");
    CHECK(CreateDirectoryW(sub, NULL));
    HANDLE fh = CreateFileW(doc, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(fh != INVALID_HANDLE_VALUE && CloseHandle(fh));

    // 1. CreateStorageItemFromPath_FullTrustCaller (+ ord #5) on existing file, unaligned out.
    BYTE raw_file_out[12];
    memset(raw_file_out, 0x5A, sizeof(raw_file_out));
    CHECK(p_create_item(doc, 0, &k_iid_istorage_file, (void **)(raw_file_out + 1)) == S_OK);
    CHECK(raw_file_out[0] == 0x5A && raw_file_out[9] == 0x5A);
    storage_file_iface *sfile = NULL;
    memcpy(&sfile, raw_file_out + 1, sizeof(sfile));
    CHECK(sfile != NULL);

    HSTRING_VAL h_ext = NULL;
    CHECK(sfile->lpVtbl->get_FileType(sfile, &h_ext) == S_OK);
    CHECK(wcscmp(p_win_get_raw(h_ext, NULL), L".txt") == 0);
    p_win_del_str(h_ext);

    storage_item_iface *sitem = NULL;
    CHECK(sfile->lpVtbl->QueryInterface(sfile, &k_iid_istorage_item, (void **)&sitem) == S_OK);
    CHECK(sitem != NULL);
    HSTRING_VAL h_name = NULL, h_path = NULL;
    BYTE is_file = 0, is_folder = 1;
    CHECK(sitem->lpVtbl->get_Name(sitem, &h_name) == S_OK);
    CHECK(sitem->lpVtbl->get_Path(sitem, &h_path) == S_OK);
    CHECK(sitem->lpVtbl->IsOfType(sitem, 1, &is_file) == S_OK && is_file == 1);
    CHECK(sitem->lpVtbl->IsOfType(sitem, 2, &is_folder) == S_OK && is_folder == 0);
    CHECK(wcscmp(p_win_get_raw(h_name, NULL), L"note.txt") == 0);
    CHECK(_wcsicmp(p_win_get_raw(h_path, NULL), doc) == 0);
    p_win_del_str(h_name);
    p_win_del_str(h_path);

    // 2. Roundtrip IStorageItem/IStorageFile -> IShellItem via STORAGE_GetShellItemFromStorageItem & #923.
    IShellItem *sh1 = NULL;
    CHECK(p_storage_get_shell((IUnknown *)sitem, &k_iid_ishell_item, (void **)&sh1) == S_OK && sh1);
    CHECK(shell_item_path_equals(sh1, doc, p_co_free));
    sh1->lpVtbl->Release(sh1);

    BYTE raw_sh_out[12];
    memset(raw_sh_out, 0xA5, sizeof(raw_sh_out));
    CHECK(p_ord923((IUnknown *)sfile, &k_iid_ishell_item2, (void **)(raw_sh_out + 1)) == S_OK);
    CHECK(raw_sh_out[0] == 0xA5 && raw_sh_out[9] == 0xA5);
    IShellItem *sh2 = NULL;
    memcpy(&sh2, raw_sh_out + 1, sizeof(sh2));
    CHECK(sh2 != NULL && shell_item_path_equals(sh2, doc, p_co_free));
    sh2->lpVtbl->Release(sh2);

    // File must reject IID_IStorageFolder.
    void *wrong_out = (void *)(UINT_PTR)1;
    CHECK(p_create_item_ord5(doc, 0, &k_iid_istorage_folder, &wrong_out) == E_NOINTERFACE);
    CHECK(wrong_out == NULL);

    sitem->lpVtbl->Release(sitem);
    sfile->lpVtbl->Release(sfile);

    // 3. STORAGE_CreateStorageItemFromPath_FullTrustCaller on directory (with \\?\ prefix).
    IUnknown *sfolder = NULL;
    CHECK(p_storage_create_item(ext_sub, 0, &k_iid_istorage_folder, (void **)&sfolder) == S_OK);
    CHECK(sfolder != NULL);
    void *folder_as_file = (void *)(UINT_PTR)1;
    CHECK(sfolder->lpVtbl->QueryInterface(sfolder, &k_iid_istorage_file, &folder_as_file) ==
          E_NOINTERFACE);
    CHECK(folder_as_file == NULL);
    IShellItem *sh_dir = NULL;
    CHECK(p_ord923(sfolder, &k_iid_ishell_item, (void **)&sh_dir) == S_OK && sh_dir);
    CHECK(shell_item_path_equals(sh_dir, sub, p_co_free));
    sh_dir->lpVtbl->Release(sh_dir);
    sfolder->lpVtbl->Release(sfolder);

    // 4. SCF_USE_SIMPLE_PARSE (0x20) creates a non-existent simple StorageFile without touching disk.
    IUnknown *simple_item = NULL;
    CHECK(p_create_item(future, 0x20u, &k_iid_istorage_item, (void **)&simple_item) == S_OK);
    CHECK(simple_item != NULL);
    CHECK(GetFileAttributesW(future) == INVALID_FILE_ATTRIBUTES);
    IShellItem *sh_simple = NULL;
    CHECK(p_storage_get_shell(simple_item, &k_iid_ishell_item, (void **)&sh_simple) == S_OK);
    CHECK(sh_simple && shell_item_path_equals(sh_simple, future, p_co_free));
    sh_simple->lpVtbl->Release(sh_simple);
    simple_item->lpVtbl->Release(simple_item);

    // 5. Negative checks for CreateStorageItemFromPath_FullTrustCaller.
    void *neg_out = (void *)(UINT_PTR)1;
    CHECK(p_create_item(doc, 0, &k_iid_istorage_item, NULL) == E_POINTER);
    CHECK(p_create_item(doc, 0, NULL, &neg_out) == E_POINTER && neg_out == NULL);
    CHECK(p_create_item(NULL, 0, &k_iid_istorage_item, &neg_out) == E_INVALIDARG);
    CHECK(p_create_item(L"", 0, &k_iid_istorage_item, &neg_out) == E_INVALIDARG);
    CHECK(p_create_item(L"relative\\note.txt", 0, &k_iid_istorage_item, &neg_out) == E_INVALIDARG);
    CHECK(p_create_item(L"\\\\server\\share\\note.txt", 0, &k_iid_istorage_item, &neg_out) ==
          E_INVALIDARG);
    CHECK(p_create_item(L"C:\\Temp\\bad*.txt", 0, &k_iid_istorage_item, &neg_out) == E_INVALIDARG);
    CHECK(p_create_item(missing, 0, &k_iid_istorage_item, &neg_out) == (HRESULT)0x80070002u);
    CHECK(p_create_item(missing_dir, 0, &k_iid_istorage_item, &neg_out) == (HRESULT)0x80070003u);

    // 6. Custom guest COM objects for STORAGE_GetShellItemFromStorageItem / #923 (primary, fallback, negative).
    guest_internal_bridge bridge = {&k_gb_vtbl, 1, doc, 0, p_create_from_path};
    IShellItem *sh_bridge = NULL;
    CHECK(p_ord923((IUnknown *)&bridge, &k_iid_ishell_item, (void **)&sh_bridge) == S_OK);
    CHECK(sh_bridge && bridge.calls == 1 && bridge.refs == 1);
    CHECK(shell_item_path_equals(sh_bridge, doc, p_co_free));
    sh_bridge->lpVtbl->Release(sh_bridge);

    guest_storage_item_only fallback = {&k_gsi_vtbl, 1, sub, p_win_create_str};
    IShellItem *sh_fb = NULL;
    CHECK(p_storage_get_shell((IUnknown *)&fallback, &k_iid_ishell_item, (void **)&sh_fb) == S_OK);
    CHECK(sh_fb && fallback.refs == 1 && shell_item_path_equals(sh_fb, sub, p_co_free));
    sh_fb->lpVtbl->Release(sh_fb);

    guest_unrelated unrelated = {&k_gu_vtbl, 1};
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_storage_get_shell((IUnknown *)&unrelated, &k_iid_ishell_item, &neg_out) ==
          E_NOINTERFACE);
    CHECK(neg_out == NULL && unrelated.refs == 1);
    CHECK(p_storage_get_shell((IUnknown *)&unrelated, &k_iid_ishell_item, NULL) == E_POINTER);
    CHECK(p_storage_get_shell((IUnknown *)&unrelated, NULL, &neg_out) == E_POINTER);
    CHECK(p_storage_get_shell(NULL, &k_iid_ishell_item, &neg_out) == E_INVALIDARG);

    // 7. STORAGE_SHGetDesktopFolderWorker: negative NULL + positive unaligned output.
    CHECK(p_desktop_worker(NULL) == E_INVALIDARG);
    BYTE raw_desk[12];
    memset(raw_desk, 0x3C, sizeof(raw_desk));
    CHECK(p_desktop_worker((IShellFolder **)(raw_desk + 1)) == S_OK);
    CHECK(raw_desk[0] == 0x3C && raw_desk[9] == 0x3C);
    IShellFolder *desktop = NULL;
    memcpy(&desktop, raw_desk + 1, sizeof(desktop));
    CHECK(desktop != NULL);

    // Bind parent IShellFolder for root directory.
    PIDLIST_ABSOLUTE root_pidl = NULL, sub_pidl = NULL, doc_pidl = NULL;
    CHECK(p_il_from_path(root, &root_pidl, NULL) == S_OK && root_pidl);
    CHECK(p_il_from_path(sub, &sub_pidl, NULL) == S_OK && sub_pidl);
    CHECK(p_il_from_path(doc, &doc_pidl, NULL) == S_OK && doc_pidl);
    PCUITEMID_CHILD c_sub = p_il_find_child(root_pidl, sub_pidl);
    PCUITEMID_CHILD c_doc = p_il_find_child(root_pidl, doc_pidl);
    CHECK(c_sub && c_doc);

    IShellFolder *folder = NULL;
    CHECK(p_bind_to_obj(desktop, root_pidl, NULL, &k_iid_ishell_folder, (void **)&folder) == S_OK);
    CHECK(folder != NULL);

    // 8. SHCreateItemWithParentAndChildId: positive guest IChildId + unaligned output + negative checks.
    guest_child_id cid_doc = {&k_gcid_vtbl, 1, c_doc, 0};
    BYTE raw_item_out[12];
    memset(raw_item_out, 0x77, sizeof(raw_item_out));
    CHECK(p_create_with_child_id(
        folder, (IUnknown *)&cid_doc, &k_iid_ishell_item, (void **)(raw_item_out + 1)) == S_OK);
    CHECK(raw_item_out[0] == 0x77 && raw_item_out[9] == 0x77);
    CHECK(cid_doc.calls == 1 && cid_doc.refs == 1);
    IShellItem *child_item = NULL;
    memcpy(&child_item, raw_item_out + 1, sizeof(child_item));
    CHECK(child_item != NULL && shell_item_path_equals(child_item, doc, p_co_free));
    PIDLIST_ABSOLUTE rt_pidl = NULL;
    CHECK(p_get_idlist((IUnknown *)child_item, &rt_pidl) == S_OK && rt_pidl);
    CHECK(p_il_is_equal(rt_pidl, doc_pidl) == TRUE);
    p_il_free(rt_pidl);
    child_item->lpVtbl->Release(child_item);

    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_create_with_child_id(folder, (IUnknown *)&cid_doc, &k_iid_ishell_item_array, &neg_out) ==
          E_NOINTERFACE);
    CHECK(neg_out == NULL);
    CHECK(p_create_with_child_id(folder, (IUnknown *)&cid_doc, &k_iid_ishell_item, NULL) ==
          E_POINTER);
    CHECK(p_create_with_child_id(folder, (IUnknown *)&cid_doc, NULL, &neg_out) == E_POINTER);
    CHECK(p_create_with_child_id(NULL, (IUnknown *)&cid_doc, &k_iid_ishell_item, &neg_out) ==
          E_INVALIDARG);
    CHECK(p_create_with_child_id(folder, NULL, &k_iid_ishell_item, &neg_out) == E_INVALIDARG);
    guest_child_id cid_null = {&k_gcid_vtbl, 1, NULL, 0};
    CHECK(p_create_with_child_id(folder, (IUnknown *)&cid_null, &k_iid_ishell_item, &neg_out) ==
          E_INVALIDARG);
    CHECK(cid_null.calls == 1 && cid_null.refs == 1);

    // 9. SHCreateShellItemArrayWithFolderParent: positive multi-item + unaligned out + negative checks.
    PCUITEMID_CHILD both[2] = {c_sub, c_doc};
    BYTE raw_arr_out[12];
    memset(raw_arr_out, 0xEE, sizeof(raw_arr_out));
    CHECK(p_create_array_folder(folder, 2, both, (IShellItemArray **)(raw_arr_out + 1)) == S_OK);
    CHECK(raw_arr_out[0] == 0xEE && raw_arr_out[9] == 0xEE);
    IShellItemArray *arr = NULL;
    memcpy(&arr, raw_arr_out + 1, sizeof(arr));
    CHECK(arr != NULL);

    DWORD arr_count = 0;
    CHECK(arr->lpVtbl->GetCount(arr, &arr_count) == S_OK && arr_count == 2);
    IShellItem *a0 = NULL, *a1 = NULL;
    CHECK(arr->lpVtbl->GetItemAt(arr, 0, &a0) == S_OK && a0);
    CHECK(arr->lpVtbl->GetItemAt(arr, 1, &a1) == S_OK && a1);
    CHECK(shell_item_path_equals(a0, sub, p_co_free));
    CHECK(shell_item_path_equals(a1, doc, p_co_free));
    a0->lpVtbl->Release(a0);
    a1->lpVtbl->Release(a1);
    arr->lpVtbl->Release(arr);

    IShellItemArray *bad_arr = (IShellItemArray *)(UINT_PTR)1;
    CHECK(p_create_array_folder(folder, 2, both, NULL) == E_POINTER);
    CHECK(p_create_array_folder(folder, 0, both, &bad_arr) == E_INVALIDARG && bad_arr == NULL);
    CHECK(p_create_array_folder(folder, 1, NULL, &bad_arr) == E_INVALIDARG && bad_arr == NULL);
    CHECK(p_create_array_folder(NULL, 1, both, &bad_arr) == E_POINTER && bad_arr == NULL);
    CHECK(p_create_array_folder((IShellFolder *)(UINT_PTR)0x10, 1, both, &bad_arr) ==
          E_INVALIDARG && bad_arr == NULL);

    folder->lpVtbl->Release(folder);
    desktop->lpVtbl->Release(desktop);
    p_il_free(doc_pidl);
    p_il_free(sub_pidl);
    p_il_free(root_pidl);

    CHECK(DeleteFileW(doc) && RemoveDirectoryW(sub) && RemoveDirectoryW(root));
    puts("PASS zero_storage_items");
    return 0;
}
