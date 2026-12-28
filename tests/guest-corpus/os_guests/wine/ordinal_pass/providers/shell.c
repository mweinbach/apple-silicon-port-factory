// Verified local shell32, shdocvw (ordinal-only) and urlmon helper replacements.
#undef _WIN32_WINNT
#include "check.h"
#include <commctrl.h>
#include <objbase.h>
#include <shlobj.h>
#include <urlmon.h>

typedef HRESULT (WINAPI *ie_get_attrs_fn)(LPCITEMIDLIST, SFGAOF *);
typedef HRESULT (WINAPI *ie_bind_fn)(LPCITEMIDLIST, REFIID, void **);
typedef HRESULT (WINAPI *ie_bind_ex_fn)(LPCITEMIDLIST, IBindCtx *, REFIID, void **);
typedef HRESULT (WINAPI *ie_name_flags_fn)(LPCITEMIDLIST, UINT, LPWSTR, UINT, SFGAOF *);
typedef HRESULT (WINAPI *ie_disp_name_fn)(LPCITEMIDLIST, LPWSTR, UINT);
typedef void (WINAPI *delete_pidl_dpa_fn)(HDPA);
typedef LPITEMIDLIST (WINAPI *ie_create_path_a_fn)(UINT, LPCSTR, IBindCtx *);
typedef LPITEMIDLIST (WINAPI *ie_create_path_w_fn)(UINT, LPCWSTR, IBindCtx *);

typedef HLOCAL (WINAPI *sh_local_alloc_fn)(UINT, SIZE_T);
typedef HLOCAL (WINAPI *sh_local_free_fn)(HLOCAL);
typedef HLOCAL (WINAPI *sh_local_realloc_fn)(HLOCAL, SIZE_T, UINT);
typedef BOOL (WINAPI *dad_set_lv_fn)(HWND, POINT);
typedef BOOL (WINAPI *dad_set_img_fn)(HIMAGELIST, POINT *);
typedef DWORD (WINAPI *she_chdir_a_fn)(LPSTR);
typedef DWORD (WINAPI *she_chdir_w_fn)(LPWSTR);

typedef HRESULT (WINAPI *get_comp_id_fn)(uCLSSPEC *, LPSTR *);
typedef HRESULT (WINAPI *async_class_bits_fn)(
    REFCLSID, LPCWSTR, LPCWSTR, DWORD, DWORD, LPCWSTR, IBindCtx *, DWORD, REFIID, DWORD);
typedef HDPA (WINAPI *dpa_create_fn)(int);
typedef int (WINAPI *dpa_insert_fn)(HDPA, int, void *);
typedef BOOL (WINAPI *dpa_destroy_fn)(HDPA);
typedef HIMAGELIST (WINAPI *il_create_fn)(int, int, UINT, int, int);
typedef int (WINAPI *il_add_icon_fn)(HIMAGELIST, HICON);
typedef HIMAGELIST (WINAPI *il_get_drag_fn)(POINT *, POINT *);
typedef void (WINAPI *cotask_free_fn)(void *);
typedef void (WINAPI *il_free_fn)(LPITEMIDLIST);

static const GUID k_iid_shell_folder = {
    0x000214e6, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_iid_class_factory = {
    0x00000001, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_test_comp_clsid = {
    0x5d8d7f3c, 0x3f2c, 0x4a12, {0x8e, 0x41, 0x77, 0x10, 0x22, 0x33, 0x44, 0x55}
};

static il_create_fn g_il_create;
static il_add_icon_fn g_il_add_icon;

static LRESULT CALLBACK mock_lv_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == LVM_GETNEXTITEM) {
        return (wp == (WPARAM)-1 && lp == LVNI_SELECTED) ? 1 : -1;
    }
    if (msg == LVM_CREATEDRAGIMAGE && wp == 1) {
        if (lp) {
            POINT origin = {12, 18};
            memcpy((void *)lp, &origin, sizeof(origin));
        }
        HIMAGELIST il = g_il_create(16, 16, ILC_COLOR32 | ILC_MASK, 1, 1);
        if (il) {
            HICON icon = LoadIconW(NULL, MAKEINTRESOURCEW(32512));
            if (icon) {
                g_il_add_icon(il, icon);
            }
        }
        return (LRESULT)il;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE urlmon = LoadLibraryW(L"urlmon.dll");
    HMODULE comctl = LoadLibraryW(L"comctl32.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(shdocvw && shell32 && urlmon && comctl && ole32);

    // Preserve ordinal-only visibility for SHDOCVW #145..#149, #171, #221..#222.
    CHECK(!GetProcAddress(shdocvw, "IEGetAttributesOf"));
    CHECK(!GetProcAddress(shdocvw, "IEBindToObject"));
    CHECK(!GetProcAddress(shdocvw, "IEGetNameAndFlags"));
    CHECK(!GetProcAddress(shdocvw, "IEGetDisplayName"));
    CHECK(!GetProcAddress(shdocvw, "IEBindToObjectEx"));
    CHECK(!GetProcAddress(shdocvw, "_DeletePidlDPA"));
    CHECK(!GetProcAddress(shdocvw, "IECreateFromPathCPWithBCA"));
    CHECK(!GetProcAddress(shdocvw, "IECreateFromPathCPWithBCW"));

    ie_get_attrs_fn p_ie_attrs = (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(145));
    ie_bind_fn p_ie_bind = (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(146));
    ie_name_flags_fn p_ie_name_flags = (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(147));
    ie_disp_name_fn p_ie_disp_name = (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(148));
    ie_bind_ex_fn p_ie_bind_ex = (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(149));
    delete_pidl_dpa_fn p_del_pidl_dpa = (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(171));
    ie_create_path_a_fn p_ie_path_a = (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(221));
    ie_create_path_w_fn p_ie_path_w = (void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(222));
    CHECK(p_ie_attrs && p_ie_bind && p_ie_name_flags && p_ie_disp_name);
    CHECK(p_ie_bind_ex && p_del_pidl_dpa && p_ie_path_a && p_ie_path_w);

    dpa_create_fn p_dpa_create = (void *)GetProcAddress(comctl, "DPA_Create");
    dpa_insert_fn p_dpa_insert = (void *)GetProcAddress(comctl, "DPA_InsertPtr");
    dpa_destroy_fn p_dpa_destroy = (void *)GetProcAddress(comctl, "DPA_Destroy");
    g_il_create = (void *)GetProcAddress(comctl, "ImageList_Create");
    g_il_add_icon = (void *)GetProcAddress(comctl, "ImageList_AddIcon");
    il_get_drag_fn p_il_get_drag = (void *)GetProcAddress(comctl, "ImageList_GetDragImage");
    cotask_free_fn p_cotask_free = (void *)GetProcAddress(ole32, "CoTaskMemFree");
    il_free_fn p_il_free = (void *)GetProcAddress(shell32, "ILFree");
    CHECK(p_dpa_create && p_dpa_insert && p_dpa_destroy && g_il_create && g_il_add_icon);
    CHECK(p_il_get_drag && p_cotask_free && p_il_free);

    // Create temporary guest directory for PIDL and SheChangeDirEx tests.
    WCHAR temp[MAX_PATH], dir[MAX_PATH], sub[MAX_PATH], saved_cwd[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH - 48 && GetTempFileNameW(temp, L"shg", 0, dir));
    CHECK(DeleteFileW(dir) && CreateDirectoryW(dir, NULL));
    wcscpy(sub, dir);
    wcscat(sub, L"\\sub");
    CHECK(CreateDirectoryW(sub, NULL));
    CHECK(GetCurrentDirectoryW(MAX_PATH, saved_cwd) > 0);

    // Exercise SHDOCVW #221/#222, #145..#149, and #171 (including unaligned buffers).
    LPITEMIDLIST pidl_w = p_ie_path_w(CP_UTF8, dir, NULL);
    CHECK(pidl_w != NULL);
    CHECK(p_ie_path_w(CP_UTF8, L"https://example.invalid/item", NULL) == NULL);
    CHECK(p_ie_path_a(CP_UTF8, NULL, NULL) == NULL);

    char dir_a[MAX_PATH];
    CHECK(WideCharToMultiByte(CP_UTF8, 0, dir, -1, dir_a, MAX_PATH, NULL, NULL) > 0);
    char file_url[MAX_PATH + 16];
    strcpy(file_url, "file:///");
    strcat(file_url, dir_a);
    for (char *q = file_url; *q; ++q) {
        if (*q == '\\') *q = '/';
    }
    LPITEMIDLIST pidl_a = p_ie_path_a(CP_UTF8, file_url, NULL);
    CHECK(pidl_a != NULL);

    BYTE attr_raw[12];
    memset(attr_raw, 0x5a, sizeof(attr_raw));
    SFGAOF req = SFGAO_FOLDER;
    memcpy(attr_raw + 1, &req, sizeof(req));
    CHECK(p_ie_attrs(NULL, (SFGAOF *)(attr_raw + 1)) == E_INVALIDARG);
    CHECK(p_ie_attrs(pidl_w, (SFGAOF *)(attr_raw + 1)) == S_OK);
    memcpy(&req, attr_raw + 1, sizeof(req));
    CHECK((req & SFGAO_FOLDER) != 0 && attr_raw[0] == 0x5a && attr_raw[5] == 0x5a);

    BYTE name_raw[560];
    memset(name_raw, 0xa5, sizeof(name_raw));
    req = SFGAO_FOLDER;
    memcpy(attr_raw + 1, &req, sizeof(req));
    CHECK(p_ie_name_flags(pidl_w, SHGDN_FORPARSING, (LPWSTR)(name_raw + 1), 260, (SFGAOF *)(attr_raw + 1)) == S_OK);
    WCHAR aligned_name[260];
    memcpy(aligned_name, name_raw + 1, sizeof(aligned_name));
    CHECK(_wcsicmp(aligned_name, dir) == 0 && name_raw[0] == 0xa5);
    WCHAR short_buf[2] = {0, 0};
    CHECK(FAILED(p_ie_name_flags(pidl_w, SHGDN_FORPARSING, short_buf, 2, NULL)));
    CHECK(p_ie_name_flags(pidl_w, SHGDN_FORPARSING, short_buf, 0, NULL) == E_INVALIDARG);

    WCHAR disp_name[MAX_PATH];
    memset(disp_name, 0, sizeof(disp_name));
    CHECK(p_ie_disp_name(pidl_w, disp_name, SHGDN_FORPARSING) == S_OK);
    CHECK(_wcsicmp(disp_name, dir) == 0);

    BYTE iid_raw[20], out_raw[16];
    memset(iid_raw, 0, sizeof(iid_raw));
    memset(out_raw, 0, sizeof(out_raw));
    memcpy(iid_raw + 1, &k_iid_shell_folder, sizeof(GUID));
    CHECK(p_ie_bind(pidl_w, (REFIID)(iid_raw + 1), (void **)(out_raw + 1)) == S_OK);
    IUnknown *f1 = NULL;
    memcpy(&f1, out_raw + 1, sizeof(f1));
    CHECK(f1 != NULL);
    f1->lpVtbl->Release(f1);

    CHECK(p_ie_bind_ex(pidl_w, NULL, (REFIID)(iid_raw + 1), (void **)(out_raw + 1)) == S_OK);
    IUnknown *f2 = NULL;
    memcpy(&f2, out_raw + 1, sizeof(f2));
    CHECK(f2 != NULL);
    f2->lpVtbl->Release(f2);

    p_del_pidl_dpa(NULL);
    HDPA dpa = p_dpa_create(4);
    CHECK(dpa != NULL);
    CHECK(p_dpa_insert(dpa, 0, pidl_w) == 0);
    CHECK(p_dpa_insert(dpa, 1, pidl_a) == 1);
    p_del_pidl_dpa(dpa);
    CHECK(!p_dpa_destroy(dpa));

    // Exercise SHELL32 SHLocalAlloc/Free/ReAlloc (#200..#202, name == ordinal).
    sh_local_alloc_fn p_sh_alloc = (void *)GetProcAddress(shell32, "SHLocalAlloc");
    sh_local_free_fn p_sh_free = (void *)GetProcAddress(shell32, "SHLocalFree");
    sh_local_realloc_fn p_sh_realloc = (void *)GetProcAddress(shell32, "SHLocalReAlloc");
    CHECK(p_sh_alloc && p_sh_alloc == (void *)GetProcAddress(shell32, MAKEINTRESOURCEA(200)));
    CHECK(p_sh_free && p_sh_free == (void *)GetProcAddress(shell32, MAKEINTRESOURCEA(201)));
    CHECK(p_sh_realloc && p_sh_realloc == (void *)GetProcAddress(shell32, MAKEINTRESOURCEA(202)));

    HLOCAL mem = p_sh_alloc(LPTR, 16);
    CHECK(mem && LocalSize(mem) == 16);
    ((BYTE *)mem)[0] = 0x3c;
    ((BYTE *)mem)[15] = 0xc3;
    HLOCAL grown = p_sh_realloc(mem, 40, LMEM_MOVEABLE | LMEM_ZEROINIT);
    CHECK(grown && LocalSize(grown) == 40);
    CHECK(((BYTE *)grown)[0] == 0x3c && ((BYTE *)grown)[15] == 0xc3 && ((BYTE *)grown)[39] == 0);
    CHECK(p_sh_free(grown) == NULL);

    // Exercise SHELL32 DAD_SetDragImageFromListView (#177, name == ordinal).
    dad_set_lv_fn p_dad_lv = (void *)GetProcAddress(shell32, "DAD_SetDragImageFromListView");
    dad_set_img_fn p_dad_set = (void *)GetProcAddress(shell32, "DAD_SetDragImage");
    CHECK(p_dad_lv && p_dad_lv == (void *)GetProcAddress(shell32, MAKEINTRESOURCEA(177)));
    CHECK(p_dad_set != NULL);
    POINT req_pt = {20, 31};
    CHECK(!p_dad_lv(NULL, req_pt));
    HWND lv = CreateWindowExW(0, L"Static", NULL, WS_POPUP, 0, 0, 64, 32, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(lv != NULL);
    SetWindowLongPtrW(lv, GWLP_WNDPROC, (LONG_PTR)mock_lv_proc);
    CHECK(p_dad_lv(lv, req_pt));
    POINT cur_pt = {0, 0}, hot = {0, 0};
    CHECK(p_il_get_drag(&cur_pt, &hot) != NULL);
    CHECK(hot.x == 8 && hot.y == 13);
    CHECK(p_dad_set((HIMAGELIST)(INT_PTR)-1, NULL));
    CHECK(DestroyWindow(lv));

    // Exercise SHELL32 SheChangeDirExA/W.
    she_chdir_a_fn p_chdir_a = (void *)GetProcAddress(shell32, "SheChangeDirExA");
    she_chdir_w_fn p_chdir_w = (void *)GetProcAddress(shell32, "SheChangeDirExW");
    CHECK(p_chdir_a && p_chdir_w);
    CHECK(p_chdir_w(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(p_chdir_w(sub) == ERROR_SUCCESS);
    WCHAR check_cwd[MAX_PATH];
    CHECK(GetCurrentDirectoryW(MAX_PATH, check_cwd) > 0 && _wcsicmp(check_cwd, sub) == 0);
    CHECK(p_chdir_a(dir_a) == ERROR_SUCCESS);
    CHECK(SetCurrentDirectoryW(saved_cwd));
    CHECK(RemoveDirectoryW(sub) && RemoveDirectoryW(dir));

    // Exercise URLMON GetComponentIDFromCLSSPEC and AsyncGetClassBits.
    get_comp_id_fn p_comp_id = (void *)GetProcAddress(urlmon, "GetComponentIDFromCLSSPEC");
    async_class_bits_fn p_async_bits = (void *)GetProcAddress(urlmon, "AsyncGetClassBits");
    CHECK(p_comp_id && p_async_bits);

    BYTE spec_raw[48], comp_out_raw[16];
    memset(spec_raw, 0x22, sizeof(spec_raw));
    memset(comp_out_raw, 0x66, sizeof(comp_out_raw));
    DWORD tyspec = TYSPEC_CLSID;
    memcpy(spec_raw + 1, &tyspec, sizeof(tyspec));
    memcpy(spec_raw + 9, &k_test_comp_clsid, sizeof(GUID));

    CHECK(p_comp_id((uCLSSPEC *)(spec_raw + 1), NULL) == E_POINTER);
    CHECK(p_comp_id(NULL, (LPSTR *)(comp_out_raw + 1)) == E_INVALIDARG);
    CHECK(p_comp_id((uCLSSPEC *)(spec_raw + 1), (LPSTR *)(comp_out_raw + 1)) == S_FALSE);

    const WCHAR *comp_key =
        L"Software\\Microsoft\\Active Setup\\Installed Components\\{5d8d7f3c-3f2c-4a12-8e41-771022334455}";
    HKEY hkey = NULL;
    CHECK(RegCreateKeyExW(HKEY_LOCAL_MACHINE, comp_key, 0, NULL, 0, KEY_WRITE, NULL, &hkey, NULL) == ERROR_SUCCESS);
    const WCHAR *comp_val = L"GuestShellTestComp";
    CHECK(RegSetValueExW(hkey, L"ComponentID", 0, REG_SZ, (const BYTE *)comp_val,
                         (DWORD)((wcslen(comp_val) + 1) * sizeof(WCHAR))) == ERROR_SUCCESS);
    RegCloseKey(hkey);

    CHECK(p_comp_id((uCLSSPEC *)(spec_raw + 1), (LPSTR *)(comp_out_raw + 1)) == S_OK);
    LPSTR comp_str = NULL;
    memcpy(&comp_str, comp_out_raw + 1, sizeof(comp_str));
    CHECK(comp_str != NULL && strcmp(comp_str, "GuestShellTestComp") == 0);
    CHECK(comp_out_raw[0] == 0x66 && comp_out_raw[9] == 0x66);
    p_cotask_free(comp_str);
    RegDeleteKeyW(HKEY_LOCAL_MACHINE, comp_key);

    CHECK(p_async_bits(&k_test_comp_clsid, NULL, NULL, 0, 0, L"https://site.invalid/pkg.cab", NULL,
                       CLSCTX_INPROC_SERVER, NULL, 0) == E_INVALIDARG);
    CHECK(p_async_bits(&k_test_comp_clsid, NULL, NULL, 0, 0, NULL, NULL,
                       CLSCTX_INPROC_SERVER, &k_iid_class_factory, 0) == CS_E_PACKAGE_NOTFOUND);
    CHECK(p_async_bits(&k_test_comp_clsid, NULL, NULL, 0, 0, L"https://site.invalid/pkg.cab", NULL,
                       CLSCTX_INPROC_SERVER, &k_iid_class_factory, 0) == INET_E_CODE_INSTALL_SUPPRESSED);

    puts("PASS shell");
    return 0;
}
