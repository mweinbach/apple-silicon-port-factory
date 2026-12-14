// Dynamic Win64 guest checks for windows.storage.dll file-operation,
// directory, known-folder, MS-URI, and volume-rebasing exports:
//   STORAGE_SHCreateDirectoryExWWorker, STORAGE_SHFileOperation,
//   SHFileOperationWithAdditionalFlags, SHGetKnownFolderIDList_Internal,
//   STORAGE_PathIsEqualOrSubFolderOfKnownFolders, STORAGE_SHGetPathFromMsUri,
//   STORAGE_SHValidateMSUri, RebaseOnDriveLetter, RebaseOnVolumeID.
// ABI and behavior verified read-only against retail x64 windows.storage.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define FO_MOVE_VAL   1u
#define FO_COPY_VAL   2u
#define FO_DELETE_VAL 3u
#define FO_RENAME_VAL 4u

#define FOF_SILENT_VAL            0x0004u
#define FOF_RENAMEONCOLLISION_VAL 0x0008u
#define FOF_NOCONFIRMATION_VAL    0x0010u
#define FOF_WANTMAPPINGHANDLE_VAL 0x0020u
#define FOFX_RECYCLEONDELETE_VAL  0x00080000u
#define DE_OPCANCELLED_VAL        0x75

#define KF_FLAG_NOT_PARENT_REL_VAL 0x00000200u
#define KF_FLAG_DONT_VERIFY_VAL    0x00004000u
#define KF_FLAG_INTERNAL_BIT       0x20000000u

#define SIGDN_FILESYSPATH_VAL 0x80058000u

#define HR_FILE_NOT_FOUND        ((HRESULT)0x80070002L)
#define HR_BAD_PATHNAME          ((HRESULT)0x800700A1L)
#define HR_FILENAME_EXCED_RANGE  ((HRESULT)0x800700CEL)
#define HR_APPMODEL_NO_PACKAGE   ((HRESULT)0x80073D54L)

typedef struct {
    HWND    hwnd;
    UINT    wFunc;
    LPCWSTR pFrom;
    LPCWSTR pTo;
    WORD    fFlags;
    BOOL    fAnyOperationsAborted;
    LPVOID  hNameMappings;
    LPCWSTR lpszProgressTitle;
} SHFILEOP_W64;

typedef int     (WINAPI *pfn_create_dir_worker)(HWND, LPCWSTR, const void *);
typedef int     (WINAPI *pfn_storage_file_op)(void *);
typedef int     (WINAPI *pfn_file_op_extra)(void *, DWORD, DWORD);
typedef HRESULT (WINAPI *pfn_kf_idlist_internal)(const GUID *, DWORD, HANDLE, void **);
typedef BOOL    (WINAPI *pfn_path_eq_or_sub_kf)(LPCWSTR, HANDLE, const GUID *const *, UINT);
typedef HRESULT (WINAPI *pfn_get_path_ms_uri)(LPCWSTR, LPCWSTR, LPWSTR *);
typedef HRESULT (WINAPI *pfn_validate_ms_uri)(LPCWSTR);
typedef HRESULT (WINAPI *pfn_rebase_drive)(void *, void **);
typedef HRESULT (WINAPI *pfn_rebase_volume)(const void *, void **);

typedef void    (WINAPI *pfn_sh_free_mappings)(HANDLE);
typedef BOOL    (WINAPI *pfn_sh_path_from_idlist_w)(const void *, LPWSTR);
typedef HRESULT (WINAPI *pfn_sh_parse_display_name)(LPCWSTR, void *, void **, DWORD, DWORD *);
typedef void *  (WINAPI *pfn_sh_simple_idlist)(LPCWSTR);
typedef HRESULT (WINAPI *pfn_sh_create_item_from_idlist)(const void *, const GUID *, void **);
typedef UINT    (WINAPI *pfn_il_get_size)(const void *);
typedef void *  (WINAPI *pfn_il_get_next)(const void *);
typedef void    (WINAPI *pfn_il_free)(void *);
typedef void *  (WINAPI *pfn_cotask_alloc)(SIZE_T);
typedef void    (WINAPI *pfn_cotask_free)(void *);

static const GUID k_folder_windows = {
    0xF38BF404u, 0x1D43u, 0x42F2u, {0x93, 0x05, 0x67, 0xDE, 0x0B, 0x28, 0xFC, 0x23}};
static const GUID k_folder_system = {
    0x1AC14E77u, 0x02E7u, 0x4E5Du, {0xB7, 0x44, 0x2E, 0xB1, 0xAE, 0x51, 0x98, 0xB7}};
static const GUID k_folder_unknown = {
    0xDEADBEEFu, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}};
static const GUID k_iid_ishellitem = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_volume_guid_one = {
    0x00000000u, 0x0000u, 0x0000u, {0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01}};

static pfn_cotask_alloc g_cotask_alloc = NULL;

typedef struct {
    void **vtbl;
    LONG refs;
    int display_calls;
    LPCWSTR display_path;
} guest_shell_item;

static HRESULT WINAPI gsi_qi(void *self, const GUID *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return E_NOINTERFACE;
}

static ULONG WINAPI gsi_addref(void *self) {
    guest_shell_item *o = (guest_shell_item *)self;
    return (ULONG)InterlockedIncrement(&o->refs);
}

static ULONG WINAPI gsi_release(void *self) {
    guest_shell_item *o = (guest_shell_item *)self;
    return (ULONG)InterlockedDecrement(&o->refs);
}

static HRESULT WINAPI gsi_unimpl(void *self) {
    (void)self;
    return E_NOTIMPL;
}

static HRESULT WINAPI gsi_get_display_name(void *self, DWORD sigdn, LPWSTR *ppsz) {
    guest_shell_item *o = (guest_shell_item *)self;
    if (!ppsz) return E_POINTER;
    *ppsz = NULL;
    if (sigdn != SIGDN_FILESYSPATH_VAL || !o->display_path) return E_INVALIDARG;
    o->display_calls++;
    size_t len = wcslen(o->display_path);
    LPWSTR copy = (LPWSTR)g_cotask_alloc((len + 1) * sizeof(WCHAR));
    if (!copy) return E_OUTOFMEMORY;
    memcpy(copy, o->display_path, (len + 1) * sizeof(WCHAR));
    *ppsz = copy;
    return S_OK;
}

static void *g_shell_item_vtbl[8] = {
    (void *)gsi_qi,
    (void *)gsi_addref,
    (void *)gsi_release,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_get_display_name,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
};

static void com_release_raw(void *obj) {
    typedef ULONG (WINAPI *rel_fn)(void *);
    void **vtbl = *(void ***)obj;
    ((rel_fn)vtbl[2])(obj);
}

static void make_zz(WCHAR *dst, size_t cap, LPCWSTR src) {
    size_t len = wcslen(src);
    if (len + 2 > cap) len = cap - 2;
    memcpy(dst, src, len * sizeof(WCHAR));
    dst[len] = 0;
    dst[len + 1] = 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(sizeof(SHFILEOP_W64) == 56);
    CHECK(offsetof(SHFILEOP_W64, wFunc) == 0x08);
    CHECK(offsetof(SHFILEOP_W64, pFrom) == 0x10);
    CHECK(offsetof(SHFILEOP_W64, fFlags) == 0x20);
    CHECK(offsetof(SHFILEOP_W64, fAnyOperationsAborted) == 0x24);
    CHECK(offsetof(SHFILEOP_W64, hNameMappings) == 0x28);

    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE sh32 = LoadLibraryW(L"shell32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ws && sh32 && ole);
    CHECK(is_port_builtin(ws) && is_port_builtin(sh32) && is_port_builtin(ole));

    pfn_create_dir_worker p_mkdir =
        (pfn_create_dir_worker)(void *)GetProcAddress(ws, "STORAGE_SHCreateDirectoryExWWorker");
    pfn_storage_file_op p_file_op =
        (pfn_storage_file_op)(void *)GetProcAddress(ws, "STORAGE_SHFileOperation");
    pfn_file_op_extra p_file_op_extra =
        (pfn_file_op_extra)(void *)GetProcAddress(ws, "SHFileOperationWithAdditionalFlags");
    pfn_kf_idlist_internal p_kf_idlist =
        (pfn_kf_idlist_internal)(void *)GetProcAddress(ws, "SHGetKnownFolderIDList_Internal");
    pfn_path_eq_or_sub_kf p_path_sub_kf =
        (pfn_path_eq_or_sub_kf)(void *)GetProcAddress(ws, "STORAGE_PathIsEqualOrSubFolderOfKnownFolders");
    pfn_get_path_ms_uri p_ms_uri_path =
        (pfn_get_path_ms_uri)(void *)GetProcAddress(ws, "STORAGE_SHGetPathFromMsUri");
    pfn_validate_ms_uri p_ms_uri_val =
        (pfn_validate_ms_uri)(void *)GetProcAddress(ws, "STORAGE_SHValidateMSUri");
    pfn_rebase_drive p_rebase_drive =
        (pfn_rebase_drive)(void *)GetProcAddress(ws, "RebaseOnDriveLetter");
    pfn_rebase_volume p_rebase_vol =
        (pfn_rebase_volume)(void *)GetProcAddress(ws, "RebaseOnVolumeID");
    CHECK(p_mkdir && p_file_op && p_file_op_extra && p_kf_idlist && p_path_sub_kf);
    CHECK(p_ms_uri_path && p_ms_uri_val && p_rebase_drive && p_rebase_vol);

    pfn_sh_free_mappings p_free_map =
        (pfn_sh_free_mappings)(void *)GetProcAddress(ws, "STORAGE_SHFreeNameMappings");
    pfn_sh_path_from_idlist_w p_path_from_il =
        (pfn_sh_path_from_idlist_w)(void *)GetProcAddress(ws, "SHGetPathFromIDListW");
    pfn_sh_parse_display_name p_parse_dn =
        (pfn_sh_parse_display_name)(void *)GetProcAddress(ws, "SHParseDisplayName");
    pfn_sh_simple_idlist p_simple_il =
        (pfn_sh_simple_idlist)(void *)GetProcAddress(sh32, "SHSimpleIDListFromPath");
    pfn_sh_create_item_from_idlist p_item_from_il =
        (pfn_sh_create_item_from_idlist)(void *)GetProcAddress(ws, "SHCreateItemFromIDList");
    pfn_il_get_size p_il_size =
        (pfn_il_get_size)(void *)GetProcAddress(ws, "ILGetSize");
    pfn_il_get_next p_il_next =
        (pfn_il_get_next)(void *)GetProcAddress(ws, "ILGetNext");
    pfn_il_free p_il_free =
        (pfn_il_free)(void *)GetProcAddress(ws, "ILFree");
    g_cotask_alloc = (pfn_cotask_alloc)(void *)GetProcAddress(ole, "CoTaskMemAlloc");
    pfn_cotask_free p_cotask_free =
        (pfn_cotask_free)(void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(p_free_map && p_path_from_il && p_parse_dn && p_simple_il && p_item_from_il);
    CHECK(p_il_size && p_il_next && p_il_free && g_cotask_alloc && p_cotask_free);

    // Prepare isolated temp root directory.
    WCHAR temp[MAX_PATH], root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96);
    CHECK(GetTempFileNameW(temp, L"wsf", 0, root));
    CHECK(DeleteFileW(root) && CreateDirectoryW(root, NULL));

    // 1. STORAGE_SHCreateDirectoryExWWorker: validation, nested creation, duplicates, file collision.
    {
        CHECK(p_mkdir(NULL, NULL, NULL) == (int)ERROR_INVALID_PARAMETER);
        CHECK(p_mkdir(NULL, L"", NULL) == (int)ERROR_BAD_PATHNAME);
        CHECK(p_mkdir(NULL, L"rel\\sub", NULL) == (int)ERROR_BAD_PATHNAME);
        CHECK(p_mkdir(NULL, L"C:\\windows\\temp\\bad*dir", NULL) == (int)ERROR_INVALID_NAME);

        WCHAR nested[MAX_PATH], p1[MAX_PATH], blocker[MAX_PATH];
        swprintf(p1, MAX_PATH, L"%ls\\d1", root);
        swprintf(nested, MAX_PATH, L"%ls\\d1\\d2", root);
        swprintf(blocker, MAX_PATH, L"%ls\\d1\\d2\\f.txt", root);

        CHECK(p_mkdir(NULL, nested, (const void *)(UINT_PTR)0x10) == (int)ERROR_NOACCESS);

        // Unaligned UTF-16 path buffer.
        size_t nlen = wcslen(nested);
        BYTE raw_path[MAX_PATH * 2 + 4];
        memset(raw_path, 0x5A, sizeof(raw_path));
        memcpy(raw_path + 1, nested, (nlen + 1) * sizeof(WCHAR));
        CHECK(p_mkdir(NULL, (LPCWSTR)(const void *)(raw_path + 1), NULL) == ERROR_SUCCESS);
        DWORD attr = GetFileAttributesW(nested);
        CHECK(attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY) != 0);

        CHECK(p_mkdir(NULL, nested, NULL) == (int)ERROR_ALREADY_EXISTS);

        HANDLE hf = CreateFileW(blocker, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE && CloseHandle(hf));
        CHECK(p_mkdir(NULL, blocker, NULL) == (int)ERROR_FILE_EXISTS);

        CHECK(DeleteFileW(blocker) && RemoveDirectoryW(nested) && RemoveDirectoryW(p1));
    }

    // 2 & 3. STORAGE_SHFileOperation & SHFileOperationWithAdditionalFlags.
    {
        CHECK(p_file_op(NULL) == (int)ERROR_INVALID_PARAMETER);
        CHECK(p_file_op_extra((void *)(UINT_PTR)0x10, 0, 0) == (int)ERROR_NOACCESS);

        SHFILEOP_W64 bad = {0};
        bad.wFunc = FO_COPY_VAL;
        bad.pFrom = NULL;
        bad.fAnyOperationsAborted = 77;
        CHECK(p_file_op(&bad) == (int)ERROR_INVALID_PARAMETER);
        CHECK(bad.fAnyOperationsAborted == 77);

        WCHAR dummy_zz[MAX_PATH];
        make_zz(dummy_zz, MAX_PATH, L"C:\\windows\\temp\\unused.txt");
        bad.pFrom = dummy_zz;
        bad.wFunc = 99;
        bad.hNameMappings = (void *)(UINT_PTR)0x1234;
        CHECK(p_file_op_extra(&bad, 0, 0) == (int)ERROR_INVALID_PARAMETER);
        CHECK(bad.fAnyOperationsAborted == FALSE && bad.hNameMappings == NULL);

        WCHAR src[MAX_PATH], dst[MAX_PATH], dst2[MAX_PATH], ren[MAX_PATH];
        swprintf(src, MAX_PATH, L"%ls\\src.txt", root);
        swprintf(dst, MAX_PATH, L"%ls\\dst.txt", root);
        swprintf(dst2, MAX_PATH, L"%ls\\dst (2).txt", root);
        swprintf(ren, MAX_PATH, L"%ls\\ren.txt", root);

        HANDLE hf = CreateFileW(src, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        DWORD written = 0;
        CHECK(WriteFile(hf, "hello", 5, &written, NULL) && written == 5);
        CHECK(CloseHandle(hf));

        WCHAR from_zz[MAX_PATH], to_zz[MAX_PATH];
        make_zz(from_zz, MAX_PATH, src);
        make_zz(to_zz, MAX_PATH, dst);

        // Unaligned SHFILEOPSTRUCTW copy via STORAGE_SHFileOperation.
        BYTE raw_op[sizeof(SHFILEOP_W64) + 2];
        memset(raw_op, 0xA5, sizeof(raw_op));
        SHFILEOP_W64 op = {0};
        op.wFunc = FO_COPY_VAL;
        op.pFrom = from_zz;
        op.pTo = to_zz;
        op.fFlags = (WORD)(FOF_SILENT_VAL | FOF_NOCONFIRMATION_VAL);
        op.fAnyOperationsAborted = TRUE;
        memcpy(raw_op + 1, &op, sizeof(op));
        CHECK(p_file_op(raw_op + 1) == 0);
        CHECK(raw_op[0] == 0xA5 && raw_op[sizeof(raw_op) - 1] == 0xA5);
        memcpy(&op, raw_op + 1, sizeof(op));
        CHECK(op.fAnyOperationsAborted == FALSE);
        CHECK(GetFileAttributesW(dst) != INVALID_FILE_ATTRIBUTES);

        // Collision copy via SHFileOperationWithAdditionalFlags (extra FOF_RENAMEONCOLLISION | FOF_WANTMAPPINGHANDLE).
        SHFILEOP_W64 op_coll = {0};
        op_coll.wFunc = FO_COPY_VAL;
        op_coll.pFrom = from_zz;
        op_coll.pTo = to_zz;
        op_coll.fFlags = (WORD)(FOF_SILENT_VAL | FOF_NOCONFIRMATION_VAL);
        CHECK(p_file_op_extra(&op_coll, FOF_RENAMEONCOLLISION_VAL | FOF_WANTMAPPINGHANDLE_VAL, 0) == 0);
        CHECK(op_coll.fFlags == (WORD)(FOF_SILENT_VAL | FOF_NOCONFIRMATION_VAL));
        CHECK(op_coll.fAnyOperationsAborted == FALSE && op_coll.hNameMappings != NULL);
        CHECK(GetFileAttributesW(dst2) != INVALID_FILE_ATTRIBUTES);
        p_free_map(op_coll.hNameMappings);

        // Recycle delete via FOFX_RECYCLEONDELETE aborts cleanly without deleting dst.
        WCHAR del_zz[MAX_PATH];
        make_zz(del_zz, MAX_PATH, dst);
        SHFILEOP_W64 op_rec = {0};
        op_rec.wFunc = FO_DELETE_VAL;
        op_rec.pFrom = del_zz;
        op_rec.fFlags = (WORD)(FOF_SILENT_VAL | FOF_NOCONFIRMATION_VAL);
        CHECK(p_file_op_extra(&op_rec, FOFX_RECYCLEONDELETE_VAL, 0) == DE_OPCANCELLED_VAL);
        CHECK(op_rec.fAnyOperationsAborted == TRUE);
        CHECK(GetFileAttributesW(dst) != INVALID_FILE_ATTRIBUTES);

        // Rename dst -> ren, then delete ren, dst2, src.
        WCHAR ren_zz[MAX_PATH];
        make_zz(ren_zz, MAX_PATH, ren);
        SHFILEOP_W64 op_ren = {0};
        op_ren.wFunc = FO_RENAME_VAL;
        op_ren.pFrom = del_zz;
        op_ren.pTo = ren_zz;
        op_ren.fFlags = (WORD)(FOF_SILENT_VAL | FOF_NOCONFIRMATION_VAL);
        CHECK(p_file_op(&op_ren) == 0);
        CHECK(GetFileAttributesW(ren) != INVALID_FILE_ATTRIBUTES);

        SHFILEOP_W64 op_del = {0};
        op_del.wFunc = FO_DELETE_VAL;
        op_del.pFrom = ren_zz;
        op_del.fFlags = (WORD)(FOF_SILENT_VAL | FOF_NOCONFIRMATION_VAL);
        CHECK(p_file_op(&op_del) == 0);
        CHECK(GetFileAttributesW(ren) == INVALID_FILE_ATTRIBUTES);

        CHECK(DeleteFileW(dst2) && DeleteFileW(src));
    }

    // 4 & 5. SHGetKnownFolderIDList_Internal & STORAGE_PathIsEqualOrSubFolderOfKnownFolders.
    {
        CHECK(p_kf_idlist(&k_folder_windows, 0, NULL, NULL) == E_INVALIDARG);
        void *pidl = (void *)(UINT_PTR)1;
        CHECK(p_kf_idlist(NULL, 0, NULL, &pidl) == E_INVALIDARG && pidl == NULL);
        pidl = (void *)(UINT_PTR)1;
        CHECK(p_kf_idlist(&k_folder_unknown, 0, NULL, &pidl) == HR_FILE_NOT_FOUND && pidl == NULL);
        pidl = (void *)(UINT_PTR)1;
        CHECK(p_kf_idlist(&k_folder_windows, KF_FLAG_NOT_PARENT_REL_VAL, NULL, &pidl) == E_INVALIDARG &&
              pidl == NULL);

        // Unaligned output + high-byte internal KF_FLAG bit (0x20004000).
        BYTE raw_pidl[sizeof(void *) + 2];
        memset(raw_pidl, 0xCC, sizeof(raw_pidl));
        CHECK(p_kf_idlist(
            &k_folder_windows,
            KF_FLAG_INTERNAL_BIT | KF_FLAG_DONT_VERIFY_VAL,
            NULL,
            (void **)(void *)(raw_pidl + 1)) == S_OK);
        CHECK(raw_pidl[0] == 0xCC && raw_pidl[sizeof(raw_pidl) - 1] == 0xCC);
        memcpy(&pidl, raw_pidl + 1, sizeof(pidl));
        CHECK(pidl != NULL);

        WCHAR win_dir[MAX_PATH] = {0};
        CHECK(p_path_from_il(pidl, win_dir) != FALSE && win_dir[0] != 0);
        p_il_free(pidl);

        const GUID *folders[3] = {NULL, &k_folder_unknown, &k_folder_windows};
        WCHAR trail[MAX_PATH], child[MAX_PATH], sibling[MAX_PATH];
        swprintf(trail, MAX_PATH, L"%ls\\", win_dir);
        swprintf(child, MAX_PATH, L"%ls\\System32\\ntdll.dll", win_dir);
        swprintf(sibling, MAX_PATH, L"%ls2\\sub", win_dir);

        CHECK(p_path_sub_kf(win_dir, NULL, folders, 3) == TRUE);
        CHECK(p_path_sub_kf(trail, NULL, folders, 3) == TRUE);
        CHECK(p_path_sub_kf(child, NULL, folders, 3) == TRUE);
        CHECK(p_path_sub_kf(sibling, NULL, folders, 3) == FALSE);
        CHECK(p_path_sub_kf(L"C:\\", NULL, folders, 3) == FALSE);
        const GUID *only_sys[1] = {&k_folder_system};
        CHECK(p_path_sub_kf(win_dir, NULL, only_sys, 1) == FALSE);
        CHECK(p_path_sub_kf(win_dir, NULL, folders, 0) == FALSE);
        CHECK(p_path_sub_kf(NULL, NULL, folders, 3) == FALSE);
        CHECK(p_path_sub_kf(win_dir, NULL, NULL, 1) == FALSE);
    }

    // 6 & 7. STORAGE_SHValidateMSUri & STORAGE_SHGetPathFromMsUri.
    {
        CHECK(p_ms_uri_val(NULL) == E_INVALIDARG);
        CHECK(p_ms_uri_val(L"") == E_INVALIDARG);
        CHECK(p_ms_uri_val(L"ms-appx:///Assets/Logo.png") == S_OK);
        CHECK(p_ms_uri_val(L"MS-APPDATA:///local/save/slot.dat") == S_OK);
        CHECK(p_ms_uri_val(L"http://example.com/a") == E_INVALIDARG);
        CHECK(p_ms_uri_val(L"file:///C:/Windows/win.ini") == E_INVALIDARG);
        CHECK(p_ms_uri_val(L"ms-appx:///Assets/../secret.txt") == E_INVALIDARG);
        CHECK(p_ms_uri_val(L"ms-appx:///Assets/./logo.png") == E_INVALIDARG);
        CHECK(p_ms_uri_val(L"ms-appx:///Assets/bad*name.png") == HR_BAD_PATHNAME);

        WCHAR long_uri[300];
        wcscpy(long_uri, L"ms-appx:///");
        size_t base_len = wcslen(long_uri);
        for (size_t i = 0; i < 265; ++i) long_uri[base_len + i] = L'a';
        long_uri[base_len + 265] = 0;
        CHECK(p_ms_uri_val(long_uri) == HR_FILENAME_EXCED_RANGE);

        CHECK(p_ms_uri_path(L"file:///C:/Windows/Temp/a.txt", NULL, NULL) == E_POINTER);
        BYTE raw_out[sizeof(LPWSTR) + 2];
        memset(raw_out, 0x44, sizeof(raw_out));
        CHECK(p_ms_uri_path(
            L"file:///C:/Windows/Temp/hello%20world.txt",
            NULL,
            (LPWSTR *)(void *)(raw_out + 1)) == S_OK);
        CHECK(raw_out[0] == 0x44 && raw_out[sizeof(raw_out) - 1] == 0x44);
        LPWSTR p1 = NULL;
        memcpy(&p1, raw_out + 1, sizeof(p1));
        CHECK(p1 != NULL && wcscmp(p1, L"C:\\Windows\\Temp\\hello world.txt") == 0);
        p_cotask_free(p1);

        LPWSTR p2 = NULL;
        CHECK(p_ms_uri_path(L"file://localhost/C:/Windows/Temp/a.txt", NULL, &p2) == S_OK);
        CHECK(p2 != NULL && wcscmp(p2, L"C:\\Windows\\Temp\\a.txt") == 0);
        p_cotask_free(p2);

        LPWSTR p3 = NULL;
        CHECK(p_ms_uri_path(L"file://srv/share/dir/my%20doc.txt", NULL, &p3) == S_OK);
        CHECK(p3 != NULL && wcscmp(p3, L"\\\\srv\\share\\dir\\my doc.txt") == 0);
        p_cotask_free(p3);

        LPWSTR perr = (LPWSTR)(UINT_PTR)1;
        CHECK(p_ms_uri_path(L"http://example.com/x", NULL, &perr) == E_INVALIDARG && perr == NULL);
        perr = (LPWSTR)(UINT_PTR)1;
        CHECK(p_ms_uri_path(L"ms-appx:///Assets/Logo.png", NULL, &perr) == E_INVALIDARG && perr == NULL);
        perr = (LPWSTR)(UINT_PTR)1;
        CHECK(p_ms_uri_path(
            L"ms-appx:///Assets/Logo.png",
            L"Contoso.App_1.0.0.0_x64__8wekyb3d8bbwe",
            &perr) == HR_APPMODEL_NO_PACKAGE && perr == NULL);
    }

    // 8 & 9. RebaseOnVolumeID & RebaseOnDriveLetter.
    {
        CHECK(p_rebase_vol(NULL, NULL) == E_POINTER);
        CHECK(p_rebase_drive(NULL, NULL) == E_POINTER);
        void *out = (void *)(UINT_PTR)1;
        CHECK(p_rebase_vol(NULL, &out) == E_INVALIDARG && out == NULL);
        out = (void *)(UINT_PTR)1;
        CHECK(p_rebase_drive(NULL, &out) == E_INVALIDARG && out == NULL);

        WCHAR target[MAX_PATH];
        swprintf(target, MAX_PATH, L"%ls\\rebase.txt", root);
        HANDLE hf = CreateFileW(target, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE && CloseHandle(hf));

        void *src_pidl = NULL;
        CHECK(p_parse_dn(target, NULL, &src_pidl, 0, NULL) == S_OK && src_pidl != NULL);

        // RebaseOnVolumeID -> MyComputer (0x1F) + volume-GUID IDDRIVE (cb=0x29, bFlags=0x21, guid@+0x19).
        BYTE raw_vol[sizeof(void *) + 2];
        memset(raw_vol, 0x66, sizeof(raw_vol));
        CHECK(p_rebase_vol(src_pidl, (void **)(void *)(raw_vol + 1)) == S_OK);
        CHECK(raw_vol[0] == 0x66 && raw_vol[sizeof(raw_vol) - 1] == 0x66);
        void *vol_pidl = NULL;
        memcpy(&vol_pidl, raw_vol + 1, sizeof(vol_pidl));
        CHECK(vol_pidl != NULL && p_il_size(vol_pidl) >= 20u + 0x29u + 2u);
        const BYTE *vp = (const BYTE *)vol_pidl;
        WORD cb0 = 0;
        memcpy(&cb0, vp, 2);
        CHECK(cb0 == 20 && vp[2] == 0x1F);
        const BYTE *item1 = (const BYTE *)p_il_next(vol_pidl);
        CHECK(item1 != NULL);
        WORD cb1 = 0;
        memcpy(&cb1, item1, 2);
        CHECK(cb1 == 0x29 && item1[2] == 0x21);
        GUID parsed_vol_guid;
        memcpy(&parsed_vol_guid, item1 + 0x19, sizeof(GUID));
        CHECK(memcmp(&parsed_vol_guid, &k_volume_guid_one, sizeof(GUID)) == 0);
        WCHAR decoded[MAX_PATH];
        CHECK(p_path_from_il(vol_pidl, decoded) && _wcsicmp(decoded, target) == 0);
        ((BYTE *)vol_pidl)[20 + 0x19] ^= 1;
        CHECK(!p_path_from_il(vol_pidl, decoded));
        p_il_free(vol_pidl);

        // Unmounted drive letter fails honestly with ERROR_FILE_NOT_FOUND.
        DWORD drives = GetLogicalDrives();
        WCHAR unmounted_path[32] = L"V:\\missing.txt";
        for (int d = 3; d < 25; ++d) {
            if ((drives & (1u << d)) == 0) {
                unmounted_path[0] = (WCHAR)(L'A' + d);
                break;
            }
        }
        void *unm_pidl = p_simple_il(unmounted_path);
        CHECK(unm_pidl != NULL);
        out = (void *)(UINT_PTR)1;
        CHECK(p_rebase_vol(unm_pidl, &out) == HR_FILE_NOT_FOUND && out == NULL);
        p_il_free(unm_pidl);

        // RebaseOnDriveLetter on native C:\ IShellItem -> falls back to SHGetIDListFromObject.
        void *native_item = NULL;
        CHECK(p_item_from_il(src_pidl, &k_iid_ishellitem, &native_item) == S_OK && native_item != NULL);
        void *same_pidl = NULL;
        CHECK(p_rebase_drive(native_item, &same_pidl) == S_OK && same_pidl != NULL);
        WCHAR out_path[MAX_PATH] = {0};
        CHECK(p_path_from_il(same_pidl, out_path) != FALSE && _wcsicmp(out_path, target) == 0);
        p_il_free(same_pidl);
        com_release_raw(native_item);

        // RebaseOnDriveLetter on guest IShellItem exposing \\?\Volume{...}\... -> rebases to C:\... PIDL.
        WCHAR vol_display[MAX_PATH];
        swprintf(
            vol_display,
            MAX_PATH,
            L"\\\\?\\Volume{00000000-0000-0000-0000-000000000001}\\%ls",
            target + 3);
        guest_shell_item g_ok = {g_shell_item_vtbl, 1, 0, vol_display};
        BYTE raw_drv[sizeof(void *) + 2];
        memset(raw_drv, 0x99, sizeof(raw_drv));
        CHECK(p_rebase_drive(&g_ok, (void **)(void *)(raw_drv + 1)) == S_OK);
        CHECK(raw_drv[0] == 0x99 && raw_drv[sizeof(raw_drv) - 1] == 0x99);
        CHECK(g_ok.display_calls == 1 && g_ok.refs == 1);
        void *drv_pidl = NULL;
        memcpy(&drv_pidl, raw_drv + 1, sizeof(drv_pidl));
        CHECK(drv_pidl != NULL);
        memset(out_path, 0, sizeof(out_path));
        CHECK(p_path_from_il(drv_pidl, out_path) != FALSE && _wcsicmp(out_path, target) == 0);
        p_il_free(drv_pidl);

        // Unknown volume GUID on guest IShellItem -> ERROR_FILE_NOT_FOUND.
        guest_shell_item g_bad = {
            g_shell_item_vtbl,
            1,
            0,
            L"\\\\?\\Volume{11111111-2222-3333-4444-555555555555}\\foo.txt"};
        out = (void *)(UINT_PTR)1;
        CHECK(p_rebase_drive(&g_bad, &out) == HR_FILE_NOT_FOUND && out == NULL);
        CHECK(g_bad.display_calls == 1 && g_bad.refs == 1);

        p_il_free(src_pidl);
        CHECK(DeleteFileW(target));
    }

    CHECK(RemoveDirectoryW(root));
    puts("PASS zero_storage_files");
    return 0;
}
