// Dynamic Win64 guest checks for windows.storage.dll partial-trust storage-item
// producers:
// - CreateStorageItemFromPath_PartialTrustCaller (Win11 #162, RVA 0x195ee0)
// - STORAGE_CreateStorageItemFromPath_PartialTrustCaller (Win11 #544, RVA 0x51ea30 -> 0x195ee0)
// Exercises canonical local C: file/folder producers, unaligned & aliased outputs,
// IShellItem roundtrips, token integrity/impersonation/restricted/anonymous enforcement,
// CoSwitchCallContext + ICallingProcessInfo callbacks (valid, bogus, mid-callback
// downgrade, mid-callback ppv invalidation, re-entrancy), 0x4000-stride guard pages,
// and non-canonical / inaccessible path rejections.
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <shlobj.h>
#include <stddef.h>
#include <stdint.h>

#define Z_S_OK                 ((HRESULT)0x00000000L)
#define Z_E_NOTIMPL            ((HRESULT)0x80004001L)
#define Z_E_NOINTERFACE        ((HRESULT)0x80004002L)
#define Z_E_POINTER            ((HRESULT)0x80004003L)
#define Z_E_FAIL               ((HRESULT)0x80004005L)
#define Z_E_INVALIDARG         ((HRESULT)0x80070057L)
#define Z_HR_FILE_NOT_FOUND    ((HRESULT)0x80070002L)
#define Z_HR_PATH_NOT_FOUND    ((HRESULT)0x80070003L)
#define Z_E_ACCESSDENIED       ((HRESULT)0x80070005L)
#define Z_E_HANDLE             ((HRESULT)0x80070006L)
#define Z_HR_BAD_IMPERSONATION ((HRESULT)0x80070542L)
#define Z_HR_CANT_OPEN_ANON    ((HRESULT)0x80070543L)
#define Z_PAGE_STRIDE          0x4000u
#define Z_SCF_SIMPLE_PARSE     0x20u
#define Z_PROC_QUERY_LIMITED   0x1000u

typedef void *HSTRING_VAL;

typedef HRESULT (WINAPI *pfn_create_partial)(LPCWSTR, DWORD, REFIID, void **);
typedef HRESULT (WINAPI *pfn_get_shell_item)(IUnknown *, REFIID, void **);
typedef LPCWSTR (WINAPI *pfn_win_get_raw_buf)(HSTRING_VAL, UINT32 *);
typedef HRESULT (WINAPI *pfn_win_delete_string)(HSTRING_VAL);
typedef HRESULT (WINAPI *pfn_co_switch_ctx)(IUnknown *, IUnknown **);
typedef void    (WINAPI *pfn_co_task_mem_free)(void *);

typedef BOOL (WINAPI *pfn_open_process_token)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *pfn_dup_token_ex)(HANDLE, DWORD, LPSECURITY_ATTRIBUTES, DWORD, DWORD, PHANDLE);
typedef BOOL (WINAPI *pfn_set_token_info)(HANDLE, DWORD, LPVOID, DWORD);
typedef BOOL (WINAPI *pfn_set_thread_token)(PHANDLE, HANDLE);
typedef BOOL (WINAPI *pfn_impersonate_self)(DWORD);
typedef BOOL (WINAPI *pfn_impersonate_anon)(HANDLE);
typedef BOOL (WINAPI *pfn_revert_to_self)(void);
typedef BOOL (WINAPI *pfn_create_restricted_token)(
    HANDLE, DWORD, DWORD, PSID_AND_ATTRIBUTES, DWORD, PLUID_AND_ATTRIBUTES,
    DWORD, PSID_AND_ATTRIBUTES, PHANDLE);

static const GUID k_iid_iunknown = {
    0x00000000, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_istorage_item = {
    0x4207A996, 0xCA2F, 0x42F7, {0xBD, 0xE8, 0x8B, 0x10, 0x45, 0x7A, 0x7F, 0x30}};
static const GUID k_iid_istorage_folder = {
    0x72D1CB78, 0xB3EF, 0x4F75, {0xA8, 0x0B, 0x6F, 0xD9, 0xDA, 0xE2, 0x94, 0x4B}};
static const GUID k_iid_istorage_file = {
    0xFA3F6186, 0x4214, 0x428C, {0xA6, 0x4C, 0x14, 0xC9, 0xAC, 0x73, 0x15, 0xEA}};
static const GUID k_iid_ishell_item = {
    0x43826D1E, 0xE718, 0x42EE, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_icalling_process_info = {
    0x68C6A1B9, 0xDE39, 0x42C3, {0x8D, 0x28, 0xBF, 0x40, 0xA5, 0x12, 0x65, 0x41}};

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

// Minimal WinRT IStorageItem / IStorageFile vtables for direct guest calls.
typedef struct storage_item_iface storage_item_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(storage_item_iface *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(storage_item_iface *);
    ULONG   (STDMETHODCALLTYPE *Release)(storage_item_iface *);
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
struct storage_item_iface { const storage_item_vtbl *lpVtbl; };

typedef struct storage_file_iface storage_file_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(storage_file_iface *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(storage_file_iface *);
    ULONG   (STDMETHODCALLTYPE *Release)(storage_file_iface *);
    HRESULT (STDMETHODCALLTYPE *GetIids)(storage_file_iface *, ULONG *, GUID **);
    HRESULT (STDMETHODCALLTYPE *GetRuntimeClassName)(storage_file_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *GetTrustLevel)(storage_file_iface *, INT32 *);
    HRESULT (STDMETHODCALLTYPE *get_FileType)(storage_file_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *get_ContentType)(storage_file_iface *, HSTRING_VAL *);
} storage_file_vtbl;
struct storage_file_iface { const storage_file_vtbl *lpVtbl; };

// Token APIs shared with callback helpers.
static pfn_open_process_token      g_open_proc_tok;
static pfn_dup_token_ex            g_dup_token_ex;
static pfn_set_token_info          g_set_token_info;
static pfn_set_thread_token        g_set_thread_token;
static pfn_co_switch_ctx           g_co_switch_ctx;
static pfn_create_partial          g_create_partial;

static BOOL impersonate_integrity(DWORD rid) {
    HANDLE ptok = NULL, itok = NULL;
    if (!g_open_proc_tok(GetCurrentProcess(), 0x000F01FFu, &ptok)) return FALSE;
    if (!g_dup_token_ex(ptok, 0x000F01FFu, NULL, 2u, 2u, &itok)) {
        CloseHandle(ptok);
        return FALSE;
    }
    CloseHandle(ptok);

    uint8_t sid[12];
    memset(sid, 0, sizeof(sid));
    sid[0] = 1;
    sid[1] = 1;
    sid[7] = 16; // SECURITY_MANDATORY_LABEL_AUTHORITY
    memcpy(sid + 8, &rid, sizeof(rid));

    uint8_t label[16];
    memset(label, 0, sizeof(label));
    void *sid_ptr = sid;
    DWORD attrs = 0x00000020u; // SE_GROUP_INTEGRITY
    memcpy(label, &sid_ptr, sizeof(sid_ptr));
    memcpy(label + 8, &attrs, sizeof(attrs));

    BOOL ok = g_set_token_info(itok, 25u, label, sizeof(label)) &&
              g_set_thread_token(NULL, itok);
    CloseHandle(itok);
    return ok;
}

// Guest COM object: unrelated IUnknown (does not implement ICallingProcessInfo).
typedef struct guest_unrelated guest_unrelated;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_unrelated *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(guest_unrelated *);
    ULONG   (STDMETHODCALLTYPE *Release)(guest_unrelated *);
} guest_unrelated_vtbl;
struct guest_unrelated {
    const guest_unrelated_vtbl *lpVtbl;
    LONG refs;
};
static HRESULT STDMETHODCALLTYPE gu_qi(guest_unrelated *s, REFIID r, void **o) {
    if (!o) return Z_E_POINTER;
    *o = NULL;
    if (guid_eq(r, &k_iid_iunknown)) {
        InterlockedIncrement(&s->refs);
        *o = s;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gu_addref(guest_unrelated *s) {
    return (ULONG)InterlockedIncrement(&s->refs);
}
static ULONG STDMETHODCALLTYPE gu_release(guest_unrelated *s) {
    return (ULONG)InterlockedDecrement(&s->refs);
}
static const guest_unrelated_vtbl k_gu_vtbl = {gu_qi, gu_addref, gu_release};

// Guest COM object implementing ICallingProcessInfo (slot 3: OpenCallerProcessHandle).
enum cpi_mode {
    CPI_SELF_OPEN_PROCESS = 0,
    CPI_BOGUS_HANDLE      = 1,
    CPI_DOWNGRADE_LOW     = 2,
    CPI_PROTECT_PPV_RO    = 3,
    CPI_REENTER           = 4,
};

typedef struct guest_cpi guest_cpi;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_cpi *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(guest_cpi *);
    ULONG   (STDMETHODCALLTYPE *Release)(guest_cpi *);
    HRESULT (STDMETHODCALLTYPE *OpenCallerProcessHandle)(guest_cpi *, DWORD, HANDLE *);
} guest_cpi_vtbl;
struct guest_cpi {
    const guest_cpi_vtbl *lpVtbl;
    LONG refs;
    int mode;
    int calls;
    void *protect_page;
    LPCWSTR reenter_path;
    HRESULT reenter_hr;
};
static HRESULT STDMETHODCALLTYPE gcpi_qi(guest_cpi *s, REFIID r, void **o) {
    if (!o) return Z_E_POINTER;
    *o = NULL;
    if (guid_eq(r, &k_iid_iunknown) || guid_eq(r, &k_iid_icalling_process_info)) {
        InterlockedIncrement(&s->refs);
        *o = s;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gcpi_addref(guest_cpi *s) {
    return (ULONG)InterlockedIncrement(&s->refs);
}
static ULONG STDMETHODCALLTYPE gcpi_release(guest_cpi *s) {
    return (ULONG)InterlockedDecrement(&s->refs);
}
static HRESULT STDMETHODCALLTYPE gcpi_open(guest_cpi *s, DWORD access, HANDLE *out) {
    if (!out) return Z_E_POINTER;
    *out = NULL;
    s->calls++;
    if (access != Z_PROC_QUERY_LIMITED) return Z_E_INVALIDARG;
    if (s->mode == CPI_BOGUS_HANDLE) {
        *out = (HANDLE)s->protect_page;
        return Z_S_OK;
    }
    if (s->mode == CPI_DOWNGRADE_LOW) {
        if (!impersonate_integrity(0x1000u)) return Z_E_FAIL;
    } else if (s->mode == CPI_PROTECT_PPV_RO) {
        DWORD old = 0;
        if (!VirtualProtect(s->protect_page, Z_PAGE_STRIDE, PAGE_READONLY, &old)) {
            return Z_E_FAIL;
        }
    } else if (s->mode == CPI_REENTER) {
        IUnknown *prev = NULL, *dummy = NULL;
        g_co_switch_ctx(NULL, &prev);
        IUnknown *inner_obj = NULL;
        s->reenter_hr = g_create_partial(
            s->reenter_path, 0, &k_iid_istorage_file, (void **)&inner_obj);
        if (s->reenter_hr == Z_S_OK && inner_obj) {
            inner_obj->lpVtbl->Release(inner_obj);
        }
        g_co_switch_ctx(prev, &dummy);
    }
    HANDLE hp = OpenProcess(Z_PROC_QUERY_LIMITED, FALSE, GetCurrentProcessId());
    if (!hp) return Z_E_FAIL;
    *out = hp;
    return Z_S_OK;
}
static const guest_cpi_vtbl k_gcpi_vtbl = {gcpi_qi, gcpi_addref, gcpi_release, gcpi_open};

static BOOL shell_item_path_equals(
    IShellItem *item, LPCWSTR expected, pfn_co_task_mem_free co_free) {
    LPWSTR got = NULL;
    if (item->lpVtbl->GetDisplayName(item, SIGDN_FILESYSPATH, &got) != Z_S_OK || !got) {
        return FALSE;
    }
    BOOL ok = (_wcsicmp(got, expected) == 0);
    co_free(got);
    return ok;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE ws      = LoadLibraryW(L"windows.storage.dll");
    HMODULE advapi  = LoadLibraryW(L"advapi32.dll");
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE ole32   = LoadLibraryW(L"ole32.dll");
    CHECK(ws && advapi && combase && ole32);
    CHECK(is_port_builtin(ws));

    pfn_create_partial p_partial = (pfn_create_partial)(void *)GetProcAddress(
        ws, "CreateStorageItemFromPath_PartialTrustCaller");
    pfn_create_partial p_storage_partial = (pfn_create_partial)(void *)GetProcAddress(
        ws, "STORAGE_CreateStorageItemFromPath_PartialTrustCaller");
    pfn_get_shell_item p_get_shell = (pfn_get_shell_item)(void *)GetProcAddress(
        ws, "STORAGE_GetShellItemFromStorageItem");
    pfn_win_get_raw_buf p_win_get_raw = (pfn_win_get_raw_buf)(void *)GetProcAddress(
        combase, "WindowsGetStringRawBuffer");
    pfn_win_delete_string p_win_del_str = (pfn_win_delete_string)(void *)GetProcAddress(
        combase, "WindowsDeleteString");
    pfn_co_task_mem_free p_co_free = (pfn_co_task_mem_free)(void *)GetProcAddress(
        ole32, "CoTaskMemFree");

    g_create_partial   = p_partial;
    g_co_switch_ctx    = (pfn_co_switch_ctx)(void *)GetProcAddress(combase, "CoSwitchCallContext");
    g_open_proc_tok    = (pfn_open_process_token)(void *)GetProcAddress(advapi, "OpenProcessToken");
    g_dup_token_ex     = (pfn_dup_token_ex)(void *)GetProcAddress(advapi, "DuplicateTokenEx");
    g_set_token_info   = (pfn_set_token_info)(void *)GetProcAddress(advapi, "SetTokenInformation");
    g_set_thread_token = (pfn_set_thread_token)(void *)GetProcAddress(advapi, "SetThreadToken");
    pfn_impersonate_self p_imp_self =
        (pfn_impersonate_self)(void *)GetProcAddress(advapi, "ImpersonateSelf");
    pfn_impersonate_anon p_imp_anon =
        (pfn_impersonate_anon)(void *)GetProcAddress(advapi, "ImpersonateAnonymousToken");
    pfn_revert_to_self p_revert =
        (pfn_revert_to_self)(void *)GetProcAddress(advapi, "RevertToSelf");
    pfn_create_restricted_token p_create_restricted =
        (pfn_create_restricted_token)(void *)GetProcAddress(advapi, "CreateRestrictedToken");

    CHECK(p_partial && p_storage_partial && p_get_shell);
    CHECK(p_win_get_raw && p_win_del_str && p_co_free && g_co_switch_ctx);
    CHECK(g_open_proc_tok && g_dup_token_ex && g_set_token_info && g_set_thread_token);
    CHECK(p_imp_self && p_imp_anon && p_revert && p_create_restricted);

    // Prepare isolated canonical local C: directory, subfolder, and file.
    WCHAR temp[MAX_PATH], root[MAX_PATH], sub[MAX_PATH], sub_trail[MAX_PATH + 4];
    WCHAR doc[MAX_PATH], doc_lower[MAX_PATH], future[MAX_PATH];
    WCHAR missing[MAX_PATH], missing_dir[MAX_PATH];
    WCHAR ext_doc[MAX_PATH + 8], fwd_doc[MAX_PATH], dotdot_doc[MAX_PATH + 32];
    WCHAR dbl_doc[MAX_PATH + 8], sub_dbl[MAX_PATH + 8], ads_doc[MAX_PATH + 16];
    WCHAR con_doc[MAX_PATH + 8];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n > 0 && n < MAX_PATH - 64 && GetTempFileNameW(temp, L"zt3", 0, root));
    CHECK(DeleteFileW(root) && CreateDirectoryW(root, NULL));
    CHECK((root[0] == L'C' || root[0] == L'c') && root[1] == L':' && root[2] == L'\\');
    wcscpy(sub, root);       wcscat(sub, L"\\SubDir");
    wcscpy(sub_trail, sub);  wcscat(sub_trail, L"\\");
    wcscpy(sub_dbl, sub);    wcscat(sub_dbl, L"\\\\");
    wcscpy(doc, root);       wcscat(doc, L"\\report.txt");
    wcscpy(doc_lower, doc);  doc_lower[0] = L'c';
    wcscpy(future, root);    wcscat(future, L"\\future.bin");
    wcscpy(missing, root);   wcscat(missing, L"\\absent.txt");
    wcscpy(missing_dir, root); wcscat(missing_dir, L"\\NoDir\\absent.txt");
    wcscpy(ext_doc, L"\\\\?\\"); wcscat(ext_doc, doc);
    wcscpy(fwd_doc, doc);
    for (WCHAR *p = fwd_doc; *p; ++p) {
        if (*p == L'\\') *p = L'/';
    }
    wcscpy(dotdot_doc, root); wcscat(dotdot_doc, L"\\SubDir\\..\\report.txt");
    wcscpy(dbl_doc, root);    wcscat(dbl_doc, L"\\\\report.txt");
    wcscpy(ads_doc, doc);     wcscat(ads_doc, L":stream");
    wcscpy(con_doc, root);    wcscat(con_doc, L"\\CON");

    CHECK(CreateDirectoryW(sub, NULL));
    HANDLE fh = CreateFileW(doc, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(fh != INVALID_HANDLE_VALUE && CloseHandle(fh));

    // 1. Canonical local C: file producer, unaligned output, COM identity, IShellItem roundtrip.
    uint8_t raw_out[12];
    memset(raw_out, 0x5A, sizeof(raw_out));
    CHECK(p_partial(doc, 0, &k_iid_istorage_file, (void **)(raw_out + 1)) == Z_S_OK);
    CHECK(raw_out[0] == 0x5A && raw_out[9] == 0x5A);
    storage_file_iface *sfile = NULL;
    memcpy(&sfile, raw_out + 1, sizeof(sfile));
    CHECK(sfile != NULL);

    HSTRING_VAL h_ext = NULL;
    CHECK(sfile->lpVtbl->get_FileType(sfile, &h_ext) == Z_S_OK);
    CHECK(wcscmp(p_win_get_raw(h_ext, NULL), L".txt") == 0);
    p_win_del_str(h_ext);

    storage_item_iface *sitem = NULL;
    CHECK(sfile->lpVtbl->QueryInterface(sfile, &k_iid_istorage_item, (void **)&sitem) == Z_S_OK);
    CHECK(sitem != NULL);

    IUnknown *unk_a = NULL, *unk_b = NULL;
    CHECK(sfile->lpVtbl->QueryInterface(sfile, &k_iid_iunknown, (void **)&unk_a) == Z_S_OK);
    CHECK(sitem->lpVtbl->QueryInterface(sitem, &k_iid_iunknown, (void **)&unk_b) == Z_S_OK);
    CHECK(unk_a == unk_b);
    unk_a->lpVtbl->Release(unk_a);
    unk_b->lpVtbl->Release(unk_b);

    HSTRING_VAL h_name = NULL, h_path = NULL;
    BYTE is_file = 0, is_folder = 1;
    CHECK(sitem->lpVtbl->get_Name(sitem, &h_name) == Z_S_OK);
    CHECK(sitem->lpVtbl->get_Path(sitem, &h_path) == Z_S_OK);
    CHECK(sitem->lpVtbl->IsOfType(sitem, 1, &is_file) == Z_S_OK && is_file == 1);
    CHECK(sitem->lpVtbl->IsOfType(sitem, 2, &is_folder) == Z_S_OK && is_folder == 0);
    CHECK(wcscmp(p_win_get_raw(h_name, NULL), L"report.txt") == 0);
    CHECK(_wcsicmp(p_win_get_raw(h_path, NULL), doc) == 0);
    p_win_del_str(h_name);
    p_win_del_str(h_path);

    IShellItem *sh_file = NULL;
    CHECK(p_get_shell((IUnknown *)sitem, &k_iid_ishell_item, (void **)&sh_file) == Z_S_OK && sh_file);
    CHECK(shell_item_path_equals(sh_file, doc, p_co_free));
    sh_file->lpVtbl->Release(sh_file);
    sitem->lpVtbl->Release(sitem);
    sfile->lpVtbl->Release(sfile);

    // Aliased riid == ppv + lowercase c:\ drive letter via STORAGE_ alias.
    GUID aliased = k_iid_istorage_file;
    CHECK(p_storage_partial(doc_lower, 0, &aliased, (void **)&aliased) == Z_S_OK);
    IUnknown *aliased_obj = NULL;
    memcpy(&aliased_obj, &aliased, sizeof(aliased_obj));
    CHECK(aliased_obj != NULL);
    aliased_obj->lpVtbl->Release(aliased_obj);

    // File rejects IID_IStorageFolder.
    void *wrong = (void *)(uintptr_t)1;
    CHECK(p_partial(doc, 0, &k_iid_istorage_folder, &wrong) == Z_E_NOINTERFACE && wrong == NULL);

    // Directory (with single trailing backslash) produces IStorageFolder and rejects IStorageFile.
    IUnknown *sfolder = NULL;
    CHECK(p_storage_partial(sub_trail, 0, &k_iid_istorage_folder, (void **)&sfolder) == Z_S_OK && sfolder);
    wrong = (void *)(uintptr_t)1;
    CHECK(p_storage_partial(sub, 0, &k_iid_istorage_file, &wrong) == Z_E_NOINTERFACE && wrong == NULL);
    IShellItem *sh_dir = NULL;
    CHECK(p_get_shell(sfolder, &k_iid_ishell_item, (void **)&sh_dir) == Z_S_OK && sh_dir);
    CHECK(shell_item_path_equals(sh_dir, sub, p_co_free));
    sh_dir->lpVtbl->Release(sh_dir);
    sfolder->lpVtbl->Release(sfolder);

    // SCF_USE_SIMPLE_PARSE on non-existent file with readable parent succeeds without creating file.
    IUnknown *simple_obj = NULL;
    CHECK(p_partial(future, Z_SCF_SIMPLE_PARSE, &k_iid_istorage_item, (void **)&simple_obj) == Z_S_OK);
    CHECK(simple_obj != NULL && GetFileAttributesW(future) == INVALID_FILE_ATTRIBUTES);
    IShellItem *sh_simple = NULL;
    CHECK(p_get_shell(simple_obj, &k_iid_ishell_item, (void **)&sh_simple) == Z_S_OK && sh_simple);
    CHECK(shell_item_path_equals(sh_simple, future, p_co_free));
    sh_simple->lpVtbl->Release(sh_simple);
    simple_obj->lpVtbl->Release(simple_obj);

    // 2. Actual token integrity, impersonation level, restricted SID, and anonymous token checks.
    CHECK(p_imp_self(2u)); // SecurityImpersonation (Medium)
    IUnknown *med_obj = NULL;
    CHECK(p_partial(doc, 0, &k_iid_istorage_file, (void **)&med_obj) == Z_S_OK && med_obj);
    med_obj->lpVtbl->Release(med_obj);
    CHECK(p_revert());

    // Low integrity (0x1000) -> E_ACCESSDENIED on both exports.
    CHECK(impersonate_integrity(0x1000u));
    void *denied = (void *)(uintptr_t)1;
    CHECK(p_partial(doc, 0, &k_iid_istorage_file, &denied) == Z_E_ACCESSDENIED && denied == NULL);
    denied = (void *)(uintptr_t)1;
    CHECK(p_storage_partial(sub, 0, &k_iid_istorage_folder, &denied) == Z_E_ACCESSDENIED && denied == NULL);
    CHECK(p_revert());

    // Untrusted integrity (0x0000) -> E_ACCESSDENIED.
    CHECK(impersonate_integrity(0x0000u));
    denied = (void *)(uintptr_t)1;
    CHECK(p_partial(doc, 0, &k_iid_istorage_file, &denied) == Z_E_ACCESSDENIED && denied == NULL);
    CHECK(p_revert());

    // Restricted token with restricting SID S-1-5-12 -> E_ACCESSDENIED.
    {
        HANDLE ptok = NULL, rtok = NULL, itok = NULL;
        CHECK(g_open_proc_tok(GetCurrentProcess(), 0x000F01FFu, &ptok));
        uint8_t rsid[12] = {1, 1, 0, 0, 0, 0, 0, 5, 12, 0, 0, 0};
        SID_AND_ATTRIBUTES saa;
        saa.Sid = rsid;
        saa.Attributes = 0;
        CHECK(p_create_restricted(ptok, 0, 0, NULL, 0, NULL, 1, &saa, &rtok));
        CHECK(g_dup_token_ex(rtok, 0x000F01FFu, NULL, 2u, 2u, &itok));
        CHECK(g_set_thread_token(NULL, itok));
        CloseHandle(itok);
        CloseHandle(rtok);
        CloseHandle(ptok);
        denied = (void *)(uintptr_t)1;
        CHECK(p_partial(doc, 0, &k_iid_istorage_file, &denied) == Z_E_ACCESSDENIED && denied == NULL);
        CHECK(p_revert());
    }

    // SecurityIdentification (1) -> ERROR_BAD_IMPERSONATION_LEVEL (0x80070542).
    CHECK(p_imp_self(1u));
    denied = (void *)(uintptr_t)1;
    CHECK(p_partial(doc, 0, &k_iid_istorage_file, &denied) == Z_HR_BAD_IMPERSONATION && denied == NULL);
    CHECK(p_revert());

    // Anonymous impersonation token -> ERROR_CANT_OPEN_ANONYMOUS (0x80070543).
    CHECK(p_imp_anon(GetCurrentThread()));
    denied = (void *)(uintptr_t)1;
    CHECK(p_partial(doc, 0, &k_iid_istorage_file, &denied) == Z_HR_CANT_OPEN_ANON && denied == NULL);
    CHECK(p_revert());

    // Verify access is restored after RevertToSelf.
    IUnknown *restored = NULL;
    CHECK(p_partial(doc, 0, &k_iid_istorage_file, (void **)&restored) == Z_S_OK && restored);
    restored->lpVtbl->Release(restored);

    // 3. CoSwitchCallContext + ICallingProcessInfo callbacks & invalidation safety.
    {
        guest_unrelated unrel = {&k_gu_vtbl, 1};
        IUnknown *prev = NULL, *dummy = NULL;
        CHECK(g_co_switch_ctx((IUnknown *)&unrel, &prev) == Z_S_OK);
        void *out = (void *)(uintptr_t)1;
        CHECK(p_partial(doc, 0, &k_iid_istorage_file, &out) == Z_E_NOINTERFACE && out == NULL);
        CHECK(g_co_switch_ctx(prev, &dummy) == Z_S_OK);
        CHECK(unrel.refs == 1);
    }
    {
        guest_cpi cpi = {&k_gcpi_vtbl, 1, CPI_SELF_OPEN_PROCESS, 0, NULL, NULL, Z_E_FAIL};
        IUnknown *prev = NULL, *dummy = NULL;
        CHECK(g_co_switch_ctx((IUnknown *)&cpi, &prev) == Z_S_OK);
        IUnknown *out = NULL;
        CHECK(p_partial(doc, 0, &k_iid_istorage_file, (void **)&out) == Z_S_OK && out);
        CHECK(cpi.calls == 1 && cpi.refs == 1);
        out->lpVtbl->Release(out);
        CHECK(g_co_switch_ctx(prev, &dummy) == Z_S_OK);
    }
    {
        HANDLE event = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(event != NULL);
        guest_cpi cpi = {&k_gcpi_vtbl, 1, CPI_BOGUS_HANDLE, 0, event, NULL, Z_E_FAIL};
        IUnknown *prev = NULL, *dummy = NULL;
        CHECK(g_co_switch_ctx((IUnknown *)&cpi, &prev) == Z_S_OK);
        void *out = (void *)(uintptr_t)1;
        CHECK(p_partial(doc, 0, &k_iid_istorage_file, &out) == Z_E_HANDLE && out == NULL);
        CHECK(SetEvent(event) && CloseHandle(event));
        CHECK(cpi.calls == 1 && cpi.refs == 1);
        guest_cpi_vtbl invalid = k_gcpi_vtbl;
        invalid.OpenCallerProcessHandle = NULL;
        cpi.lpVtbl = &invalid;
        CHECK(FAILED(p_partial(doc, 0, &k_iid_istorage_file, &out)) && !out);
        CHECK(cpi.calls == 1 && cpi.refs == 1);
        CHECK(g_co_switch_ctx(prev, &dummy) == Z_S_OK);
    }
    {
        guest_cpi cpi = {&k_gcpi_vtbl, 1, CPI_DOWNGRADE_LOW, 0, NULL, NULL, Z_E_FAIL};
        IUnknown *prev = NULL, *dummy = NULL;
        CHECK(g_co_switch_ctx((IUnknown *)&cpi, &prev) == Z_S_OK);
        void *out = (void *)(uintptr_t)1;
        CHECK(p_partial(doc, 0, &k_iid_istorage_file, &out) == Z_E_ACCESSDENIED && out == NULL);
        CHECK(p_revert());
        CHECK(g_co_switch_ctx(prev, &dummy) == Z_S_OK);
        CHECK(cpi.refs == 1);
    }
    {
        // Callback flips ppv page to PAGE_READONLY mid-call: must not write after invalidation.
        uint8_t *ro_page = (uint8_t *)VirtualAlloc(
            NULL, Z_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(ro_page != NULL);
        void **ppv_slot = (void **)ro_page;
        *ppv_slot = (void *)(uintptr_t)1;
        guest_cpi cpi = {&k_gcpi_vtbl, 1, CPI_PROTECT_PPV_RO, 0, ro_page, NULL, Z_E_FAIL};
        IUnknown *prev = NULL, *dummy = NULL;
        CHECK(g_co_switch_ctx((IUnknown *)&cpi, &prev) == Z_S_OK);
        CHECK(p_partial(doc, 0, &k_iid_istorage_file, ppv_slot) == Z_E_POINTER);
        CHECK(*ppv_slot == NULL && cpi.calls == 1 && cpi.refs == 1);
        CHECK(g_co_switch_ctx(prev, &dummy) == Z_S_OK);
        DWORD old = 0;
        CHECK(VirtualProtect(ro_page, Z_PAGE_STRIDE, PAGE_READWRITE, &old));
        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    }
    {
        guest_cpi cpi = {&k_gcpi_vtbl, 1, CPI_REENTER, 0, NULL, doc, Z_E_FAIL};
        IUnknown *prev = NULL, *dummy = NULL;
        CHECK(g_co_switch_ctx((IUnknown *)&cpi, &prev) == Z_S_OK);
        IUnknown *out = NULL;
        CHECK(p_partial(doc, 0, &k_iid_istorage_file, (void **)&out) == Z_S_OK && out);
        CHECK(cpi.reenter_hr == Z_S_OK && cpi.calls == 1 && cpi.refs == 1);
        out->lpVtbl->Release(out);
        CHECK(g_co_switch_ctx(prev, &dummy) == Z_S_OK);
    }

    // 4. 0x4000-stride guard-page boundary checks for ppv, riid, and path.
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    uint8_t *guard_page = guard_pair + Z_PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_page, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(p_partial(doc, 0, &k_iid_istorage_file, (void **)(guard_page - 4)) == Z_E_POINTER);
    void *neg_out = (void *)(uintptr_t)1;
    CHECK(p_partial(doc, 0, (const GUID *)(guard_page - 8), &neg_out) == Z_E_POINTER && neg_out == NULL);
    WCHAR *trunc_path = (WCHAR *)(guard_page - 6);
    trunc_path[0] = L'C';
    trunc_path[1] = L':';
    trunc_path[2] = L'\\';
    CHECK(p_partial(trunc_path, 0, &k_iid_istorage_item, &neg_out) == Z_E_INVALIDARG);
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE));

    // 5. Negative checks: null pointers, unsupported flags, non-canonical & inaccessible paths.
    CHECK(p_partial(doc, 0, &k_iid_istorage_file, NULL) == Z_E_POINTER);
    neg_out = (void *)(uintptr_t)1;
    CHECK(p_partial(doc, 0, NULL, &neg_out) == Z_E_POINTER && neg_out == NULL);
    CHECK(p_partial(doc, 0x1u, &k_iid_istorage_file, &neg_out) == Z_E_NOTIMPL);
    CHECK(p_storage_partial(doc, 0x40u, &k_iid_istorage_file, &neg_out) == Z_E_NOTIMPL);

    const LPCWSTR bad_paths[] = {
        NULL,
        L"",
        L"relative\\report.txt",
        L"C:report.txt",
        L"\\Windows\\Temp\\report.txt",
        L"\\\\server\\share\\report.txt",
        ext_doc,
        L"\\\\.\\C:\\Windows\\Temp\\report.txt",
        fwd_doc,
        dotdot_doc,
        dbl_doc,
        sub_dbl,
        L"C:\\Windows\\Temp\\bad*.txt",
        ads_doc,
        con_doc,
    };
    for (size_t i = 0; i < sizeof(bad_paths) / sizeof(bad_paths[0]); ++i) {
        CHECK(p_partial(bad_paths[i], 0, &k_iid_istorage_item, &neg_out) == Z_E_INVALIDARG);
    }
    CHECK(p_partial(missing, 0, &k_iid_istorage_item, &neg_out) == Z_HR_FILE_NOT_FOUND);
    CHECK(p_partial(missing_dir, 0, &k_iid_istorage_item, &neg_out) == Z_HR_PATH_NOT_FOUND);
    CHECK(p_partial(missing_dir, Z_SCF_SIMPLE_PARSE, &k_iid_istorage_item, &neg_out) ==
          Z_HR_PATH_NOT_FOUND);
    CHECK(p_partial(L"Z:\\absent.txt", 0, &k_iid_istorage_item, &neg_out) == Z_E_ACCESSDENIED);
    CHECK(p_partial(L"Q:\\absent.txt", 0, &k_iid_istorage_item, &neg_out) == Z_HR_PATH_NOT_FOUND);

    // Cleanup temporary filesystem fixtures.
    CHECK(DeleteFileW(doc));
    CHECK(RemoveDirectoryW(sub));
    CHECK(RemoveDirectoryW(root));
    puts("PASS zero_trust339");
    return 0;
}
