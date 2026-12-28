// Dynamic Win64 guest checks for windows.storage.dll path, find-data,
// thread-flag, registry-list, and ordinal-only (#850, #913) exports.
// ABI and behavior verified read-only against Windows x64 windows.storage.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define FIND_DATA_EX_SIZE 0x268u
#define C_FILE_NAME_OFF   0x2cu
#define FILE_ID_OFF       0x250u
#define RES_GUID_OFF      0x258u

#define SSF_SHOWEXTENSIONS 0x0002u
#define CSIDL_WINDOWS_VAL  0x0024u
#define CSIDL_DONT_VERIFY  0x4000u

#define PCP_FAIL       0x1u
#define PCP_EQUAL      0x2u
#define PCP_CHILD      0x4u
#define PCP_DESCENDANT 0x8u

#define HR_FILE_NOT_FOUND        ((HRESULT)0x80070002L)
#define HR_PATH_NOT_FOUND        ((HRESULT)0x80070003L)
#define HR_FILENAME_EXCED_RANGE  ((HRESULT)0x800700CEL)

typedef HRESULT (WINAPI *pfn_get_find_data_path)(LPCWSTR, DWORD, void *);
typedef HRESULT (WINAPI *pfn_get_find_data_handle)(LPCWSTR, HANDLE *, void *);
typedef HRESULT (WINAPI *pfn_hide_extension)(LPWSTR);
typedef HRESULT (WINAPI *pfn_get_thread_flags)(DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_set_thread_flags)(DWORD, DWORD);
typedef BOOL    (WINAPI *pfn_is_name_listed)(LPCWSTR, LPCWSTR);
typedef DWORD   (WINAPI *pfn_path_compare_paths)(LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *pfn_create_unique_name)(void *, LPCWSTR, DWORD, UINT, LPWSTR *);

typedef void    (WINAPI *pfn_sh_get_set_settings)(void *, DWORD, BOOL);
typedef HRESULT (WINAPI *pfn_sh_get_folder_path_w)(HWND, int, HANDLE, DWORD, LPWSTR);
typedef HRESULT (WINAPI *pfn_sh_create_item_parse)(LPCWSTR, void *, const GUID *, void **);
typedef void *  (WINAPI *pfn_cotask_alloc)(SIZE_T);
typedef void    (WINAPI *pfn_cotask_free)(void *);

typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_delete_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

static const GUID k_iid_ishellitem = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_bhid_unique_name = {
    0xD5E346A1u, 0xF753u, 0x4932u, {0xB4, 0x03, 0x45, 0x74, 0x80, 0x0E, 0x24, 0x98}};
static const GUID k_iid_unique_name = {
    0x42339A50u, 0x7A91u, 0x44F9u, {0x87, 0xAC, 0x37, 0xE6, 0xEC, 0x1B, 0x1A, 0x88}};

static pfn_cotask_alloc g_cotask_alloc = NULL;
static pfn_get_thread_flags g_get_tf = NULL;
static pfn_set_thread_flags g_set_tf = NULL;

typedef struct {
    DWORD observed_init;
    DWORD observed_after;
    HRESULT hr1;
    HRESULT hr2;
    HRESULT hr3;
} thread_flag_probe;

static DWORD WINAPI thread_flag_worker(LPVOID arg) {
    thread_flag_probe *p = (thread_flag_probe *)arg;
    p->observed_init = 0xDEADBEEFu;
    p->hr1 = g_get_tf(0xFFFFFFFFu, &p->observed_init);
    p->hr2 = g_set_tf(0xF0u, 0xA0u);
    p->observed_after = 0;
    p->hr3 = g_get_tf(0xFFu, &p->observed_after);
    return 0;
}

typedef struct {
    void **vtbl;
    LONG refs;
    int calls;
} guest_unique_handler;

typedef struct {
    void **vtbl;
    LONG refs;
    guest_unique_handler *handler;
} guest_parent_item;

static HRESULT WINAPI guest_qi(void *self, const GUID *riid, void **out) {
    (void)self; (void)riid;
    if (out) *out = NULL;
    return E_NOINTERFACE;
}
static ULONG WINAPI guest_addref(void *self) {
    guest_unique_handler *o = (guest_unique_handler *)self;
    return (ULONG)InterlockedIncrement(&o->refs);
}
static ULONG WINAPI guest_release(void *self) {
    guest_unique_handler *o = (guest_unique_handler *)self;
    return (ULONG)InterlockedDecrement(&o->refs);
}
static HRESULT WINAPI guest_handler_create(
    void *self, LPCWSTR base, LPCWSTR ext, LPCWSTR tmpl, LPWSTR *out) {
    guest_unique_handler *h = (guest_unique_handler *)self;
    (void)tmpl;
    if (!out || !base || !ext) return E_POINTER;
    h->calls++;
    WCHAR buf[260];
    size_t blen = wcslen(base);
    size_t elen = wcslen(ext);
    const WCHAR suffix[] = L"_guest";
    size_t slen = wcslen(suffix);
    if (blen + slen + elen + 1 > 260) return E_FAIL;
    memcpy(buf, base, blen * sizeof(WCHAR));
    memcpy(buf + blen, suffix, slen * sizeof(WCHAR));
    memcpy(buf + blen + slen, ext, (elen + 1) * sizeof(WCHAR));
    size_t bytes = (blen + slen + elen + 1) * sizeof(WCHAR);
    LPWSTR mem = (LPWSTR)g_cotask_alloc(bytes);
    if (!mem) return E_OUTOFMEMORY;
    memcpy(mem, buf, bytes);
    *out = mem;
    return S_OK;
}
static HRESULT WINAPI guest_parent_bind(
    void *self, void *pbc, const GUID *bhid, const GUID *iid, void **out) {
    guest_parent_item *p = (guest_parent_item *)self;
    (void)pbc;
    if (!out) return E_POINTER;
    *out = NULL;
    if (p->handler && bhid && iid &&
        memcmp(bhid, &k_bhid_unique_name, sizeof(GUID)) == 0 &&
        memcmp(iid, &k_iid_unique_name, sizeof(GUID)) == 0) {
        InterlockedIncrement(&p->handler->refs);
        *out = p->handler;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static HRESULT WINAPI guest_parent_get_display(void *self, DWORD sigdn, LPWSTR *out) {
    (void)self; (void)sigdn;
    if (out) *out = NULL;
    return E_FAIL;
}

static void *g_handler_vtbl[7] = {
    (void *)guest_qi,
    (void *)guest_addref,
    (void *)guest_release,
    NULL,
    NULL,
    NULL,
    (void *)guest_handler_create,
};
static void *g_parent_vtbl[6] = {
    (void *)guest_qi,
    (void *)guest_addref,
    (void *)guest_release,
    (void *)guest_parent_bind,
    NULL,
    (void *)guest_parent_get_display,
};

static void com_release_raw(void *obj) {
    typedef ULONG (WINAPI *rel_fn)(void *);
    void **vtbl = *(void ***)obj;
    ((rel_fn)vtbl[2])(obj);
}

static int set_reg_sz(
    pfn_reg_create_w p_create,
    pfn_reg_set_w p_set,
    pfn_reg_close p_close,
    HKEY root,
    LPCWSTR subkey,
    LPCWSTR name,
    LPCWSTR val) {
    HKEY hk = NULL;
    if (p_create(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk, NULL) != ERROR_SUCCESS)
        return 0;
    DWORD bytes = (DWORD)((wcslen(val) + 1) * sizeof(WCHAR));
    LONG st = p_set(hk, name, 0, REG_SZ, (const BYTE *)val, bytes);
    p_close(hk);
    return st == ERROR_SUCCESS;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ws && adv && ole);
    CHECK(is_port_builtin(ws) && is_port_builtin(adv) && is_port_builtin(ole));

    // Resolve all 6 named exports and 2 ordinal-only exports (#850, #913).
    pfn_get_find_data_path p_find_path =
        (pfn_get_find_data_path)(void *)GetProcAddress(ws, "GetFindDataForPath");
    pfn_get_find_data_handle p_find_handle =
        (pfn_get_find_data_handle)(void *)GetProcAddress(ws, "GetFindDataFromFileInformationByHandle");
    pfn_hide_extension p_hide_ext =
        (pfn_hide_extension)(void *)GetProcAddress(ws, "HideExtension");
    g_get_tf = (pfn_get_thread_flags)(void *)GetProcAddress(ws, "GetThreadFlags");
    g_set_tf = (pfn_set_thread_flags)(void *)GetProcAddress(ws, "SetThreadFlags");
    pfn_is_name_listed p_is_listed =
        (pfn_is_name_listed)(void *)GetProcAddress(ws, "IsNameListedUnderKey");
    pfn_path_compare_paths p_cmp_paths =
        (pfn_path_compare_paths)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(850));
    pfn_create_unique_name p_unique_name =
        (pfn_create_unique_name)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(913));
    CHECK(p_find_path && p_find_handle && p_hide_ext && g_get_tf && g_set_tf && p_is_listed);
    CHECK(p_cmp_paths && p_unique_name);

    // #850 and #913 must remain ordinal-only (no named export exposure).
    CHECK(!GetProcAddress(ws, "PathComparePaths") && !GetProcAddress(ws, "#850"));
    CHECK(!GetProcAddress(ws, "CreateUniqueName") && !GetProcAddress(ws, "#913"));

    pfn_sh_get_set_settings p_sh_settings =
        (pfn_sh_get_set_settings)(void *)GetProcAddress(ws, "SHGetSetSettings");
    pfn_sh_get_folder_path_w p_sh_folder =
        (pfn_sh_get_folder_path_w)(void *)GetProcAddress(ws, "SHGetFolderPathW");
    pfn_sh_create_item_parse p_sh_parse =
        (pfn_sh_create_item_parse)(void *)GetProcAddress(ws, "SHCreateItemFromParsingName");
    g_cotask_alloc = (pfn_cotask_alloc)(void *)GetProcAddress(ole, "CoTaskMemAlloc");
    pfn_cotask_free p_cotask_free =
        (pfn_cotask_free)(void *)GetProcAddress(ole, "CoTaskMemFree");
    pfn_reg_create_w p_reg_create =
        (pfn_reg_create_w)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    pfn_reg_set_w p_reg_set =
        (pfn_reg_set_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    pfn_reg_delete_tree_w p_reg_del_tree =
        (pfn_reg_delete_tree_w)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    pfn_reg_close p_reg_close =
        (pfn_reg_close)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(p_sh_settings && p_sh_folder && p_sh_parse && g_cotask_alloc && p_cotask_free);
    CHECK(p_reg_create && p_reg_set && p_reg_del_tree && p_reg_close);

    // 1. GetThreadFlags / SetThreadFlags: negative, masked update, unaligned out, thread isolation.
    {
        CHECK(g_get_tf(0xFFu, NULL) == E_POINTER);
        DWORD orig = 0;
        CHECK(g_get_tf(0xFFFFFFFFu, &orig) == S_OK);
        CHECK(g_set_tf(0x0Fu, 0x05u) == S_OK);

        BYTE raw_tf[6];
        memset(raw_tf, 0xAA, sizeof(raw_tf));
        CHECK(g_get_tf(0x0Fu, (DWORD *)(void *)(raw_tf + 1)) == S_OK);
        CHECK(raw_tf[0] == 0xAA && raw_tf[5] == 0xAA);
        DWORD val = 0;
        memcpy(&val, raw_tf + 1, sizeof(val));
        CHECK(val == 0x05u);

        CHECK(g_set_tf(0x03u, 0x02u) == S_OK);
        CHECK(g_get_tf(0x0Fu, &val) == S_OK && val == 0x06u);

        thread_flag_probe probe = {0};
        HANDLE th = CreateThread(NULL, 0, thread_flag_worker, &probe, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
        CHECK(CloseHandle(th));
        CHECK(probe.hr1 == S_OK && probe.observed_init == 0);
        CHECK(probe.hr2 == S_OK && probe.hr3 == S_OK && probe.observed_after == 0xA0u);

        CHECK(g_get_tf(0xFFu, &val) == S_OK && (val & 0x0Fu) == 0x06u);
        CHECK(g_set_tf(0xFFFFFFFFu, orig) == S_OK);
    }

    // Create an isolated temporary directory, file, and subdirectory under GetTempPathW.
    WCHAR temp[MAX_PATH], root[MAX_PATH], file_w[MAX_PATH], sub_w[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);
    CHECK(GetTempFileNameW(temp, L"wsp", 0, root));
    CHECK(DeleteFileW(root) && CreateDirectoryW(root, NULL));
    swprintf(file_w, MAX_PATH, L"%ls\\MixedCase.dat", root);
    swprintf(sub_w, MAX_PATH, L"%ls\\SubDir", root);
    CHECK(CreateDirectoryW(sub_w, NULL));
    {
        HANDLE fh = CreateFileW(file_w, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(fh != INVALID_HANDLE_VALUE);
        DWORD written = 0;
        CHECK(WriteFile(fh, "hello world!", 12, &written, NULL) && written == 12);
        CHECK(CloseHandle(fh));
    }

    // 2. GetFindDataForPath & GetFindDataFromFileInformationByHandle.
    {
        CHECK(p_find_path(file_w, 0, NULL) == E_POINTER);
        CHECK(p_find_handle(file_w, NULL, NULL) == E_POINTER);

        BYTE fd_raw[FIND_DATA_EX_SIZE + 2];
        memset(fd_raw, 0x5A, sizeof(fd_raw));
        BYTE *fd = fd_raw + 1;
        CHECK(p_find_path(NULL, 0, fd) == E_INVALIDARG);

        WCHAR missing[MAX_PATH], bad_parent[MAX_PATH], spaced_lower[MAX_PATH];
        swprintf(missing, MAX_PATH, L"%ls\\missing.dat", root);
        swprintf(bad_parent, MAX_PATH, L"%ls\\no_parent\\x.dat", root);
        swprintf(spaced_lower, MAX_PATH, L"  %ls\\mixedcase.dat   ", root);
        CHECK(p_find_path(missing, 0, fd) == HR_FILE_NOT_FOUND);
        CHECK(p_find_path(bad_parent, 0, fd) == HR_PATH_NOT_FOUND);

        HANDLE h_miss = (HANDLE)(UINT_PTR)0x1234;
        CHECK(p_find_handle(missing, &h_miss, fd) < 0 && h_miss == NULL);

        memset(fd_raw, 0x5A, sizeof(fd_raw));
        CHECK(p_find_path(spaced_lower, 0, fd) == S_OK);
        CHECK(fd_raw[0] == 0x5A && fd_raw[FIND_DATA_EX_SIZE + 1] == 0x5A);
        DWORD attrs = 0, sz_lo = 0;
        uint64_t fid1 = 0;
        WCHAR cname[MAX_PATH];
        memcpy(&attrs, fd, sizeof(attrs));
        memcpy(&sz_lo, fd + 32, sizeof(sz_lo));
        memcpy(&fid1, fd + FILE_ID_OFF, sizeof(fid1));
        memcpy(cname, fd + C_FILE_NAME_OFF, sizeof(cname));
        CHECK((attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 && sz_lo == 12u && fid1 != 0);
        CHECK(wcscmp(cname, L"MixedCase.dat") == 0);
        BYTE zeros[16] = {0};
        CHECK(memcmp(fd + RES_GUID_OFF, zeros, 16) == 0);

        // Directory lookup sets FILE_ATTRIBUTE_DIRECTORY.
        CHECK(p_find_path(sub_w, 0, fd) == S_OK);
        memcpy(&attrs, fd, sizeof(attrs));
        memcpy(cname, fd + C_FILE_NAME_OFF, sizeof(cname));
        CHECK((attrs & FILE_ATTRIBUTE_DIRECTORY) != 0 && wcscmp(cname, L"SubDir") == 0);

        // By-handle variant with unaligned HANDLE* out returns valid handle and matching FileId.
        BYTE h_raw[sizeof(HANDLE) + 2];
        memset(h_raw, 0x77, sizeof(h_raw));
        CHECK(p_find_handle(file_w, (HANDLE *)(void *)(h_raw + 1), fd) == S_OK);
        CHECK(h_raw[0] == 0x77 && h_raw[sizeof(HANDLE) + 1] == 0x77);
        HANDLE out_h = NULL;
        memcpy(&out_h, h_raw + 1, sizeof(out_h));
        CHECK(out_h != NULL && out_h != INVALID_HANDLE_VALUE);
        uint64_t fid2 = 0;
        memcpy(&fid2, fd + FILE_ID_OFF, sizeof(fid2));
        CHECK(fid2 == fid1);
        BY_HANDLE_FILE_INFORMATION bhfi;
        memset(&bhfi, 0, sizeof(bhfi));
        CHECK(GetFileInformationByHandle(out_h, &bhfi) && bhfi.nFileSizeLow == 12u);
        CHECK(CloseHandle(out_h));
    }

    // 3. HideExtension: SHELLSTATE, NeverShowExt, AlwaysShowExt, unknown, dot-only, unaligned.
    {
        CHECK(p_hide_ext(NULL) == E_INVALIDARG);

        DWORD saved_ss[8] = {0};
        p_sh_settings(saved_ss, SSF_SHOWEXTENSIONS, FALSE);

        DWORD pid = GetCurrentProcessId();
        WCHAR ek[32], pk[32], en[32], pn[32], ea[32], pa[32], sub[128];
        swprintf(ek, 32, L".wszk%lu", (unsigned long)pid);
        swprintf(pk, 32, L"WszkFile%lu", (unsigned long)pid);
        swprintf(en, 32, L".wszn%lu", (unsigned long)pid);
        swprintf(pn, 32, L"WsznFile%lu", (unsigned long)pid);
        swprintf(ea, 32, L".wsza%lu", (unsigned long)pid);
        swprintf(pa, 32, L"WszaFile%lu", (unsigned long)pid);

        swprintf(sub, 128, L"Software\\Classes\\%ls", ek);
        CHECK(set_reg_sz(p_reg_create, p_reg_set, p_reg_close, HKEY_CURRENT_USER, sub, NULL, pk));
        swprintf(sub, 128, L"Software\\Classes\\%ls", pk);
        CHECK(set_reg_sz(p_reg_create, p_reg_set, p_reg_close, HKEY_CURRENT_USER, sub, NULL, L"Known"));
        swprintf(sub, 128, L"Software\\Classes\\%ls", en);
        CHECK(set_reg_sz(p_reg_create, p_reg_set, p_reg_close, HKEY_CURRENT_USER, sub, NULL, pn));
        swprintf(sub, 128, L"Software\\Classes\\%ls", pn);
        CHECK(set_reg_sz(p_reg_create, p_reg_set, p_reg_close, HKEY_CURRENT_USER, sub, L"NeverShowExt", L""));
        swprintf(sub, 128, L"Software\\Classes\\%ls", ea);
        CHECK(set_reg_sz(p_reg_create, p_reg_set, p_reg_close, HKEY_CURRENT_USER, sub, NULL, pa));
        swprintf(sub, 128, L"Software\\Classes\\%ls", pa);
        CHECK(set_reg_sz(p_reg_create, p_reg_set, p_reg_close, HKEY_CURRENT_USER, sub, L"AlwaysShowExt", L""));

        // Hide known extensions (fShowExtensions = 0).
        DWORD ss_hide[8] = {0};
        p_sh_settings(ss_hide, SSF_SHOWEXTENSIONS, TRUE);

        WCHAR tmp_name[64];
        swprintf(tmp_name, 64, L"report%ls", ek);
        BYTE unaligned_w[1 + 64 * sizeof(WCHAR) + 1];
        memset(unaligned_w, 0xCC, sizeof(unaligned_w));
        memcpy(unaligned_w + 1, tmp_name, (wcslen(tmp_name) + 1) * sizeof(WCHAR));
        CHECK(p_hide_ext((LPWSTR)(void *)(unaligned_w + 1)) == S_OK);
        CHECK(unaligned_w[0] == 0xCC && unaligned_w[sizeof(unaligned_w) - 1] == 0xCC);
        WCHAR got_name[64];
        memcpy(got_name, unaligned_w + 1, sizeof(got_name));
        CHECK(wcscmp(got_name, L"report") == 0);

        // AlwaysShowExt preserved, unknown preserved, dot-only preserved.
        WCHAR buf_a[64], buf_u[64], buf_d[64], exp_a[64], exp_u[64];
        swprintf(buf_a, 64, L"keep%ls", ea);
        wcscpy(exp_a, buf_a);
        CHECK(p_hide_ext(buf_a) == S_OK && wcscmp(buf_a, exp_a) == 0);

        swprintf(buf_u, 64, L"mystery.wszunreg%lu", (unsigned long)pid);
        wcscpy(exp_u, buf_u);
        CHECK(p_hide_ext(buf_u) == S_OK && wcscmp(buf_u, exp_u) == 0);

        wcscpy(buf_d, en);
        CHECK(p_hide_ext(buf_d) == S_OK && wcscmp(buf_d, en) == 0);

        // Show known extensions (fShowExtensions = 1): NeverShowExt still hides.
        DWORD ss_show[8] = {0};
        ss_show[0] = SSF_SHOWEXTENSIONS;
        p_sh_settings(ss_show, SSF_SHOWEXTENSIONS, TRUE);

        WCHAR buf_k2[64], exp_k2[64], buf_n[64];
        swprintf(buf_k2, 64, L"report%ls", ek);
        wcscpy(exp_k2, buf_k2);
        CHECK(p_hide_ext(buf_k2) == S_OK && wcscmp(buf_k2, exp_k2) == 0);

        swprintf(buf_n, 64, L"shortcut%ls", en);
        CHECK(p_hide_ext(buf_n) == S_OK && wcscmp(buf_n, L"shortcut") == 0);

        // Restore SHELLSTATE and clean up temporary HKCU\Software\Classes entries.
        p_sh_settings(saved_ss, SSF_SHOWEXTENSIONS, TRUE);
        LPCWSTR cleanup[6] = {ek, pk, en, pn, ea, pa};
        for (int i = 0; i < 6; ++i) {
            swprintf(sub, 128, L"Software\\Classes\\%ls", cleanup[i]);
            p_reg_del_tree(HKEY_CURRENT_USER, sub);
        }
    }

    // 4. IsNameListedUnderKey: value data match, indirect fallback, negative checks.
    {
        WCHAR subkey[96];
        swprintf(subkey, 96, L"Software\\WinStorageGuestList_%lu", (unsigned long)GetCurrentProcessId());
        CHECK(set_reg_sz(p_reg_create, p_reg_set, p_reg_close, HKEY_CURRENT_USER, subkey, L"Entry1", L"AlphaTool.exe"));
        CHECK(set_reg_sz(p_reg_create, p_reg_set, p_reg_close, HKEY_CURRENT_USER, subkey, L"Entry2", L"@missing_guest_res.dll,-7"));

        CHECK(p_is_listed(L"ALPHATOOL.EXE", subkey) == TRUE);
        CHECK(p_is_listed(L"@MISSING_GUEST_RES.DLL,-7", subkey) == TRUE);
        CHECK(p_is_listed(L"Entry1", subkey) == FALSE);
        CHECK(p_is_listed(L"Absent.exe", subkey) == FALSE);
        CHECK(p_is_listed(L"AlphaTool.exe", L"Software\\WinStorageGuestList_Missing") == FALSE);
        CHECK(p_is_listed(NULL, subkey) == FALSE);
        CHECK(p_is_listed(L"AlphaTool.exe", NULL) == FALSE);

        p_reg_del_tree(HKEY_CURRENT_USER, subkey);
    }

    // 5. #850 PathComparePaths: equal, child, descendant, prefix mismatch, CSIDL.
    {
        CHECK(p_cmp_paths(L"C:\\Alpha\\", L"c:\\alpha") == PCP_EQUAL);
        CHECK(p_cmp_paths(L"C:\\Alpha", L"C:\\Alpha\\Beta") == (PCP_DESCENDANT | PCP_CHILD));
        CHECK(p_cmp_paths(L"C:\\Alpha\\", L"C:\\Alpha\\Beta\\") == (PCP_DESCENDANT | PCP_CHILD));
        CHECK(p_cmp_paths(L"C:\\Alpha", L"C:\\Alpha\\Beta\\Gamma.txt") == PCP_DESCENDANT);
        CHECK(p_cmp_paths(L"C:\\Alpha", L"C:\\AlphaBeta") == PCP_FAIL);
        CHECK(p_cmp_paths(L"C:\\Alpha\\Beta", L"C:\\Alpha") == PCP_FAIL);
        CHECK(p_cmp_paths(L"C:\\Alpha", NULL) == PCP_FAIL);

        WCHAR win_dir[MAX_PATH] = {0}, win_sub[MAX_PATH] = {0};
        CHECK(p_sh_folder(NULL, (int)(CSIDL_WINDOWS_VAL | CSIDL_DONT_VERIFY), NULL, 0, win_dir) == S_OK);
        swprintf(win_sub, MAX_PATH, L"%ls\\System32", win_dir);
        CHECK(p_cmp_paths((LPCWSTR)(UINT_PTR)CSIDL_WINDOWS_VAL, win_dir) == PCP_EQUAL);
        CHECK(p_cmp_paths((LPCWSTR)(UINT_PTR)CSIDL_WINDOWS_VAL, win_sub) == (PCP_DESCENDANT | PCP_CHILD));
        CHECK(p_cmp_paths((LPCWSTR)(UINT_PTR)0x00FFu, win_dir) == PCP_FAIL);
    }

    // 6. #913 CreateUniqueName: filesystem collision, templates, dirs, CLSID dirs, guest COM handler.
    {
        void *parent = NULL;
        CHECK(p_sh_parse(root, NULL, &k_iid_ishellitem, &parent) == S_OK && parent != NULL);

        LPWSTR out = (LPWSTR)(UINT_PTR)0x1234;
        CHECK(p_unique_name(parent, L"note.txt", 0, 2, NULL) == E_POINTER);
        CHECK(p_unique_name(NULL, L"note.txt", 0, 2, &out) == E_INVALIDARG && out == NULL);
        CHECK(p_unique_name(parent, L"", 0, 2, &out) == E_INVALIDARG && out == NULL);

        WCHAR too_long[262];
        for (int i = 0; i < 260; ++i) too_long[i] = L'a';
        too_long[260] = 0;
        CHECK(p_unique_name(parent, too_long, 0, 2, &out) == HR_FILENAME_EXCED_RANGE && out == NULL);

        // No collision -> desired name verbatim.
        CHECK(p_unique_name(parent, L"note.txt", 0, 2, &out) == S_OK && out != NULL);
        CHECK(wcscmp(out, L"note.txt") == 0);
        p_cotask_free(out);

        // Create note.txt -> collision skips 1 and yields "note (2).txt" (unaligned out slot).
        WCHAR note1[MAX_PATH], note2[MAX_PATH], rel_dir[MAX_PATH], clsid_dir[MAX_PATH];
        swprintf(note1, MAX_PATH, L"%ls\\note.txt", root);
        swprintf(note2, MAX_PATH, L"%ls\\note (2).txt", root);
        swprintf(rel_dir, MAX_PATH, L"%ls\\Rel.1", root);
        swprintf(clsid_dir, MAX_PATH, L"%ls\\Tools.{ED7BA470-8E54-465E-825C-99712043E01C}", root);

        HANDLE h1 = CreateFileW(note1, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h1 != INVALID_HANDLE_VALUE && CloseHandle(h1));

        BYTE out_raw[sizeof(LPWSTR) + 2];
        memset(out_raw, 0x3C, sizeof(out_raw));
        CHECK(p_unique_name(parent, L"note.txt", 0, 2, (LPWSTR *)(void *)(out_raw + 1)) == S_OK);
        CHECK(out_raw[0] == 0x3C && out_raw[sizeof(LPWSTR) + 1] == 0x3C);
        memcpy(&out, out_raw + 1, sizeof(out));
        CHECK(out != NULL && wcscmp(out, L"note (2).txt") == 0);
        p_cotask_free(out);

        HANDLE h2 = CreateFileW(note2, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h2 != INVALID_HANDLE_VALUE && CloseHandle(h2));
        CHECK(p_unique_name(parent, L"note.txt", 0, 2, &out) == S_OK && wcscmp(out, L"note (3).txt") == 0);
        p_cotask_free(out);

        // Copy template (type 1).
        CHECK(p_unique_name(parent, L"note.txt", 0, 1, &out) == S_OK && wcscmp(out, L"note - Copy (2).txt") == 0);
        p_cotask_free(out);

        // Directory with dot vs directory with CLSID extension.
        CHECK(CreateDirectoryW(rel_dir, NULL));
        CHECK(p_unique_name(parent, L"Rel.1", FILE_ATTRIBUTE_DIRECTORY, 2, &out) == S_OK);
        CHECK(wcscmp(out, L"Rel.1 (2)") == 0);
        p_cotask_free(out);

        CHECK(CreateDirectoryW(clsid_dir, NULL));
        CHECK(p_unique_name(
            parent,
            L"Tools.{ED7BA470-8E54-465E-825C-99712043E01C}",
            FILE_ATTRIBUTE_DIRECTORY,
            2,
            &out) == S_OK);
        CHECK(wcscmp(out, L"Tools (2).{ED7BA470-8E54-465E-825C-99712043E01C}") == 0);
        p_cotask_free(out);

        // Guest COM BindToHandler unique-name provider delegation + failing non-FS parent.
        guest_unique_handler gh = {g_handler_vtbl, 1, 0};
        guest_parent_item gp = {g_parent_vtbl, 1, &gh};
        CHECK(p_unique_name(&gp, L"note.txt", 0, 2, &out) == S_OK && out != NULL);
        CHECK(wcscmp(out, L"note_guest.txt") == 0 && gh.calls == 1 && gh.refs == 1);
        p_cotask_free(out);

        guest_parent_item bad_gp = {g_parent_vtbl, 1, NULL};
        out = (LPWSTR)(UINT_PTR)0x1234;
        CHECK(p_unique_name(&bad_gp, L"note.txt", 0, 2, &out) == E_FAIL && out == NULL);

        com_release_raw(parent);
        CHECK(DeleteFileW(note1) && DeleteFileW(note2));
        CHECK(RemoveDirectoryW(rel_dir) && RemoveDirectoryW(clsid_dir));
    }

    CHECK(DeleteFileW(file_w) && RemoveDirectoryW(sub_w) && RemoveDirectoryW(root));
    puts("PASS zero_storage_path");
    return 0;
}
