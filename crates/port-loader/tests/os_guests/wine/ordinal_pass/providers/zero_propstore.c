// Positive and negative Win64 guest checks for the new shcore.dll and
// windows.storage.dll providers:
// - shcore.dll: DllGetActivationFactory (Windows.Storage.Streams.RandomAccessStream),
//               #127 (QuerySourceCreateFromKeyEx, ordinal-only)
// - windows.storage.dll: SHKnownFolderFromCSIDL, SHKnownFolderToCSIDL,
//   STORAGE_SHAddToRecentDocs, STORAGE_SHCreateDirectory,
//   STORAGE_SHCreateDirectoryExA, STORAGE_SHCreateShellItemArray,
//   STORAGE_SHCreateShellItemArrayFromDataObject,
//   STORAGE_SHCreateShellItemArrayFromIDLists,
//   STORAGE_SHCreateShellItemArrayFromShellItem,
//   STORAGE_SHFileOperationA, STORAGE_SHFreeNameMappings,
//   STORAGE_SHOpenFolderAndSelectItems, STORAGE_SHPathPrepareForWriteA,
//   STORAGE_SHPathPrepareForWriteW.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <shellapi.h>
#include <shlobj.h>
#include <stddef.h>

typedef struct com_iface {
    void **vt;
} com_iface;

// Standard COM / WinRT function pointer types
typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG (WINAPI *release_fn)(void *);
typedef HRESULT (WINAPI *hstr_create_fn)(LPCWSTR, UINT32, void **);
typedef HRESULT (WINAPI *hstr_delete_fn)(void *);
typedef HRESULT (WINAPI *dll_get_act_fac_fn)(void *, void **);
typedef HRESULT (WINAPI *activate_inst_fn)(void *, void **);
typedef HRESULT (WINAPI *ras_copy_fn)(void *, void *, void *, void **);
typedef HRESULT (WINAPI *ras_copy_size_fn)(void *, void *, void *, UINT64, void **);
typedef HRESULT (WINAPI *async_get_status_fn)(void *, int *);
typedef HRESULT (WINAPI *async_get_u64_fn)(void *, UINT64 *);
typedef HRESULT (WINAPI *ras_get_u64_fn)(void *, UINT64 *);
typedef HRESULT (WINAPI *ras_seek_fn)(void *, UINT64);
typedef HRESULT (WINAPI *istream_read_fn)(void *, void *, ULONG, ULONG *);
typedef HRESULT (WINAPI *istream_seek_fn)(void *, LARGE_INTEGER, DWORD, ULARGE_INTEGER *);
typedef void *(WINAPI *create_mem_stream_fn)(const BYTE *, UINT);
typedef HRESULT (WINAPI *create_ras_over_stream_fn)(void *, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *create_stream_over_ras_fn)(void *, const GUID *, void **);

// SHCORE #127 QuerySourceCreateFromKeyEx + IQuerySource / IObjectWithRegistryKey
typedef HRESULT (WINAPI *query_source_ex_fn)(HKEY, LPCWSTR, BOOL, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *qs_query_str_fn)(void *, LPCWSTR, LPCWSTR, LPWSTR *);
typedef HRESULT (WINAPI *owrk_get_key_fn)(void *, DWORD, HKEY *);

// windows.storage.dll provider types
typedef HRESULT (WINAPI *kf_from_csidl_fn)(int, GUID *);
typedef HRESULT (WINAPI *kf_to_csidl_fn)(const GUID *, int *);
typedef void (WINAPI *add_recent_fn)(UINT, LPCVOID);
typedef int (WINAPI *create_dir_fn)(HWND, LPCWSTR);
typedef int (WINAPI *create_dir_ex_a_fn)(HWND, LPCSTR, const SECURITY_ATTRIBUTES *);
typedef HRESULT (WINAPI *create_sia_fn)(PCIDLIST_ABSOLUTE, void *, UINT, PCUITEMID_CHILD_ARRAY, void **);
typedef HRESULT (WINAPI *create_sia_do_fn)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *create_sia_idls_fn)(UINT, PCIDLIST_ABSOLUTE_ARRAY, void **);
typedef HRESULT (WINAPI *create_sia_item_fn)(void *, const GUID *, void **);
typedef int (WINAPI *file_op_a_fn)(LPSHFILEOPSTRUCTA);
typedef void (WINAPI *free_mappings_fn)(HANDLE);
typedef HRESULT (WINAPI *open_select_fn)(PCIDLIST_ABSOLUTE, UINT, PCUITEMID_CHILD_ARRAY, DWORD);
typedef HRESULT (WINAPI *prep_write_a_fn)(HWND, void *, LPCSTR, DWORD);
typedef HRESULT (WINAPI *prep_write_w_fn)(HWND, void *, LPCWSTR, DWORD);

// Helper DLL imports
typedef HRESULT (WINAPI *co_init_ex_fn)(LPVOID, DWORD);
typedef void (WINAPI *co_uninit_fn)(void);
typedef void (WINAPI *cotask_free_fn)(void *);
typedef HRESULT (WINAPI *sh_il_from_path_fn)(LPCWSTR, PIDLIST_ABSOLUTE *, DWORD *);
typedef PUITEMID_CHILD (WINAPI *il_find_child_fn)(PCIDLIST_ABSOLUTE, PCIDLIST_ABSOLUTE);
typedef void (WINAPI *il_free_fn)(PIDLIST_RELATIVE);
typedef HRESULT (WINAPI *sh_create_item_fn)(LPCWSTR, void *, const GUID *, void **);
typedef HRESULT (WINAPI *sh_create_do_fn)(PCIDLIST_ABSOLUTE, UINT, PCUITEMID_CHILD_ARRAY, void *, const GUID *, void **);
typedef HRESULT (WINAPI *sia_get_count_fn)(void *, DWORD *);
typedef LSTATUS (WINAPI *reg_create_w_fn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *reg_set_val_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *reg_close_fn)(HKEY);
typedef LSTATUS (WINAPI *reg_del_tree_w_fn)(HKEY, LPCWSTR);

static const GUID k_iid_ras_statics = {
    0x524cedcf, 0x6e29, 0x4ce5, {0x95, 0x73, 0x6b, 0x75, 0x3d, 0xb6, 0x6c, 0x3a}
};
static const GUID k_iid_ras = {
    0x905a0fe1, 0xbc53, 0x11df, {0x8c, 0x49, 0x00, 0x1e, 0x4f, 0xc6, 0x86, 0xda}
};
static const GUID k_iid_input_stream = {
    0x905a0fe2, 0xbc53, 0x11df, {0x8c, 0x49, 0x00, 0x1e, 0x4f, 0xc6, 0x86, 0xda}
};
static const GUID k_iid_output_stream = {
    0x905a0fe6, 0xbc53, 0x11df, {0x8c, 0x49, 0x00, 0x1e, 0x4f, 0xc6, 0x86, 0xda}
};
static const GUID k_iid_async_info = {
    0x00000036, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_iid_async_u64_u64 = {
    0x8f1db6e3, 0x6556, 0x5516, {0x82, 0x5c, 0x10, 0x21, 0xee, 0x27, 0xcd, 0x0c}
};
static const GUID k_iid_istream = {
    0x0000000c, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_iid_query_source_vista = {
    0x7bc28ac2, 0x0d9c, 0x4941, {0xbb, 0x9a, 0x72, 0xbe, 0xcb, 0x18, 0x4f, 0xac}
};
static const GUID k_iid_obj_with_reg_key_vista = {
    0xd960050c, 0xf4e1, 0x4294, {0xac, 0x4b, 0x59, 0x89, 0x13, 0x60, 0x59, 0x23}
};
static const GUID k_iid_ishell_item = {
    0x43826d1e, 0xe718, 0x42ee, {0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe}
};
static const GUID k_iid_ishell_item_array = {
    0xb63ea76d, 0x1f85, 0x456f, {0xa1, 0x9c, 0x48, 0x15, 0x9e, 0xfa, 0x85, 0x8b}
};
static const GUID k_iid_idata_object = {
    0x0000010e, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_folderid_windows = {
    0xf38bf404, 0x1d43, 0x42f2, {0x93, 0x05, 0x67, 0xde, 0x0b, 0x28, 0xfc, 0x23}
};
static const GUID k_folderid_documents = {
    0xfdd39ad0, 0x238f, 0x46af, {0xad, 0xb4, 0x6c, 0x85, 0x48, 0x03, 0x69, 0xc7}
};
static const GUID k_folderid_desktop = {
    0xb4bfcc3a, 0xdb2c, 0x424c, {0xb0, 0x29, 0x7f, 0xe9, 0x9a, 0x87, 0xc6, 0x41}
};
static const GUID k_folderid_downloads = {
    0x374de290, 0x123f, 0x4565, {0x91, 0x64, 0x39, 0xc4, 0x92, 0x5e, 0x46, 0x7b}
};

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    com_iface *ci = (com_iface *)obj;
    return ((qi_fn)ci->vt[0])(obj, iid, out);
}

static ULONG com_release(void *obj) {
    com_iface *ci = (com_iface *)obj;
    return ((release_fn)ci->vt[2])(obj);
}

static int check_async_u64(void *op, UINT64 expected) {
    void *info = NULL;
    void *typed = NULL;
    int status = -1;
    UINT64 got = 0;
    CHECK(op != NULL);
    CHECK(com_qi(op, &k_iid_async_info, &info) == S_OK && info != NULL);
    CHECK(((async_get_status_fn)((com_iface *)info)->vt[7])(info, &status) == S_OK);
    CHECK(status == 1);
    com_release(info);
    CHECK(com_qi(op, &k_iid_async_u64_u64, &typed) == S_OK && typed != NULL);
    CHECK(((async_get_u64_fn)((com_iface *)typed)->vt[10])(typed, &got) == S_OK);
    CHECK(got == expected);
    com_release(typed);
    com_release(op);
    return 0;
}

static int test_shcore_providers(HMODULE shcore, HMODULE combase, HMODULE advapi, HMODULE ole32, HMODULE ws) {
    dll_get_act_fac_fn p_shcore_af = (dll_get_act_fac_fn)(void *)GetProcAddress(shcore, "DllGetActivationFactory");
    query_source_ex_fn p_qs_ex = (query_source_ex_fn)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(127));
    create_mem_stream_fn p_mem_stm = (create_mem_stream_fn)(void *)GetProcAddress(shcore, "SHCreateMemStream");
    create_ras_over_stream_fn p_ras_over = (create_ras_over_stream_fn)(void *)GetProcAddress(shcore, "CreateRandomAccessStreamOverStream");
    create_stream_over_ras_fn p_stm_over = (create_stream_over_ras_fn)(void *)GetProcAddress(shcore, "CreateStreamOverRandomAccessStream");
    dll_get_act_fac_fn p_ws_af = (dll_get_act_fac_fn)(void *)GetProcAddress(ws, "DllGetActivationFactory");
    hstr_create_fn p_hstr_new = (hstr_create_fn)(void *)GetProcAddress(combase, "WindowsCreateString");
    hstr_delete_fn p_hstr_del = (hstr_delete_fn)(void *)GetProcAddress(combase, "WindowsDeleteString");
    cotask_free_fn p_free = (cotask_free_fn)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    reg_create_w_fn p_reg_create = (reg_create_w_fn)(void *)GetProcAddress(advapi, "RegCreateKeyExW");
    reg_set_val_w_fn p_reg_set = (reg_set_val_w_fn)(void *)GetProcAddress(advapi, "RegSetValueExW");
    reg_close_fn p_reg_close = (reg_close_fn)(void *)GetProcAddress(advapi, "RegCloseKey");
    reg_del_tree_w_fn p_reg_del = (reg_del_tree_w_fn)(void *)GetProcAddress(advapi, "RegDeleteTreeW");

    CHECK(p_shcore_af && p_qs_ex && p_mem_stm && p_ras_over && p_stm_over && p_ws_af);
    CHECK(p_hstr_new && p_hstr_del && p_free && p_reg_create && p_reg_set && p_reg_close && p_reg_del);

    // Preserve ordinal-only visibility for SHCORE #127.
    CHECK(GetProcAddress(shcore, "QuerySourceCreateFromKeyEx") == NULL);

    // 1. shcore.dll!DllGetActivationFactory negative & positive tests.
    void *fac = (void *)0x1;
    CHECK(p_shcore_af(NULL, NULL) == E_POINTER);
    CHECK(p_shcore_af(NULL, &fac) == E_INVALIDARG && fac == NULL);

    void *bad_cls = NULL;
    CHECK(p_hstr_new(L"Windows.Storage.Streams.NonexistentClass", 40, &bad_cls) == S_OK);
    CHECK(p_shcore_af(bad_cls, &fac) == CLASS_E_CLASSNOTAVAILABLE && fac == NULL);
    CHECK(p_hstr_del(bad_cls) == S_OK);

    const WCHAR *ras_name = L"Windows.Storage.Streams.RandomAccessStream";
    void *ras_cls = NULL;
    CHECK(p_hstr_new(ras_name, (UINT32)wcslen(ras_name), &ras_cls) == S_OK);
    BYTE unaligned_fac[10];
    memset(unaligned_fac, 0x5a, sizeof(unaligned_fac));
    CHECK(p_shcore_af(ras_cls, (void **)(unaligned_fac + 1)) == S_OK);
    CHECK(unaligned_fac[0] == 0x5a && unaligned_fac[9] == 0x5a);
    memcpy(&fac, unaligned_fac + 1, sizeof(fac));
    CHECK(fac != NULL);
    CHECK(p_hstr_del(ras_cls) == S_OK);

    void *inst = (void *)0x1;
    CHECK(((activate_inst_fn)((com_iface *)fac)->vt[6])(fac, &inst) == E_NOTIMPL && inst == NULL);

    void *statics = NULL;
    CHECK(com_qi(fac, &k_iid_ras_statics, &statics) == S_OK && statics != NULL);
    com_release(fac);

    // Negative statics calls.
    void *op = NULL;
    CHECK(((ras_copy_fn)((com_iface *)statics)->vt[6])(statics, NULL, NULL, NULL) == E_POINTER);
    CHECK(((ras_copy_fn)((com_iface *)statics)->vt[6])(statics, NULL, NULL, &op) == E_INVALIDARG && op == NULL);

    // Build source IInputStream over SHCreateMemStream("0123456789AB").
    const BYTE payload[12] = {'0','1','2','3','4','5','6','7','8','9','A','B'};
    void *src_stm = p_mem_stm(payload, 12);
    CHECK(src_stm != NULL);
    void *src_ras = NULL;
    CHECK(p_ras_over(src_stm, 0, &k_iid_ras, &src_ras) == S_OK && src_ras != NULL);
    void *src_in = NULL;
    CHECK(com_qi(src_ras, &k_iid_input_stream, &src_in) == S_OK && src_in != NULL);

    // Destination 1: InMemoryRandomAccessStream via windows.storage.dll.
    const WCHAR *imras_name = L"Windows.Storage.Streams.InMemoryRandomAccessStream";
    void *imras_cls = NULL;
    void *imras_fac = NULL;
    void *dst1_ras = NULL;
    void *dst1_out = NULL;
    CHECK(p_hstr_new(imras_name, (UINT32)wcslen(imras_name), &imras_cls) == S_OK);
    CHECK(p_ws_af(imras_cls, &imras_fac) == S_OK && imras_fac != NULL);
    CHECK(p_hstr_del(imras_cls) == S_OK);
    CHECK(((activate_inst_fn)((com_iface *)imras_fac)->vt[6])(imras_fac, &dst1_ras) == S_OK && dst1_ras != NULL);
    CHECK(com_qi(dst1_ras, &k_iid_output_stream, &dst1_out) == S_OK && dst1_out != NULL);

    // CopySizeAsync (slot 7): copy 5 bytes.
    CHECK(((ras_copy_size_fn)((com_iface *)statics)->vt[7])(statics, src_in, dst1_out, 5, &op) == S_OK);
    CHECK(check_async_u64(op, 5) == 0);

    // Read back destination 1 via CreateStreamOverRandomAccessStream.
    CHECK(((ras_seek_fn)((com_iface *)dst1_ras)->vt[11])(dst1_ras, 0) == S_OK);
    void *dst1_classic = NULL;
    CHECK(p_stm_over(dst1_ras, &k_iid_istream, &dst1_classic) == S_OK && dst1_classic != NULL);
    BYTE buf1[8] = {0};
    ULONG got1 = 0;
    CHECK(((istream_read_fn)((com_iface *)dst1_classic)->vt[3])(dst1_classic, buf1, 5, &got1) == S_OK);
    CHECK(got1 == 5 && memcmp(buf1, "01234", 5) == 0);
    com_release(dst1_classic);
    com_release(dst1_out);
    com_release(dst1_ras);

    // CopyAsync (slot 6): copy remaining 7 bytes into destination 2.
    void *dst2_ras = NULL;
    void *dst2_out = NULL;
    CHECK(((activate_inst_fn)((com_iface *)imras_fac)->vt[6])(imras_fac, &dst2_ras) == S_OK && dst2_ras != NULL);
    CHECK(com_qi(dst2_ras, &k_iid_output_stream, &dst2_out) == S_OK && dst2_out != NULL);
    CHECK(((ras_copy_fn)((com_iface *)statics)->vt[6])(statics, src_in, dst2_out, &op) == S_OK);
    CHECK(check_async_u64(op, 7) == 0);
    CHECK(((ras_seek_fn)((com_iface *)dst2_ras)->vt[11])(dst2_ras, 0) == S_OK);
    void *dst2_classic = NULL;
    CHECK(p_stm_over(dst2_ras, &k_iid_istream, &dst2_classic) == S_OK && dst2_classic != NULL);
    BYTE buf2[8] = {0};
    ULONG got2 = 0;
    CHECK(((istream_read_fn)((com_iface *)dst2_classic)->vt[3])(dst2_classic, buf2, 7, &got2) == S_OK);
    CHECK(got2 == 7 && memcmp(buf2, "56789AB", 7) == 0);
    com_release(dst2_classic);
    com_release(dst2_out);
    com_release(dst2_ras);
    com_release(imras_fac);
    com_release(src_in);
    com_release(src_ras);
    com_release(src_stm);

    // CopyAndCloseAsync (slot 8): copy 9 bytes and verify destination adapter is closed.
    const BYTE close_payload[9] = {'c','l','o','s','e','-','m','e','!'};
    void *src3_stm = p_mem_stm(close_payload, 9);
    void *dst3_stm = p_mem_stm(NULL, 0);
    void *src3_ras = NULL;
    void *dst3_ras = NULL;
    void *src3_in = NULL;
    void *dst3_out = NULL;
    CHECK(src3_stm && dst3_stm);
    CHECK(p_ras_over(src3_stm, 0, &k_iid_ras, &src3_ras) == S_OK);
    CHECK(p_ras_over(dst3_stm, 0, &k_iid_ras, &dst3_ras) == S_OK);
    CHECK(com_qi(src3_ras, &k_iid_input_stream, &src3_in) == S_OK);
    CHECK(com_qi(dst3_ras, &k_iid_output_stream, &dst3_out) == S_OK);
    CHECK(((ras_copy_fn)((com_iface *)statics)->vt[8])(statics, src3_in, dst3_out, &op) == S_OK);
    CHECK(check_async_u64(op, 9) == 0);

    // Destination adapter must report RO_E_CLOSED (0x80000013), while underlying IStream has data.
    UINT64 closed_sz = 0;
    CHECK(((ras_get_u64_fn)((com_iface *)dst3_ras)->vt[6])(dst3_ras, &closed_sz) == (HRESULT)0x80000013u);
    LARGE_INTEGER zero = {{0, 0}};
    CHECK(((istream_seek_fn)((com_iface *)dst3_stm)->vt[5])(dst3_stm, zero, 0, NULL) == S_OK);
    BYTE buf3[9] = {0};
    ULONG got3 = 0;
    CHECK(((istream_read_fn)((com_iface *)dst3_stm)->vt[3])(dst3_stm, buf3, 9, &got3) == S_OK);
    CHECK(got3 == 9 && memcmp(buf3, close_payload, 9) == 0);

    com_release(dst3_out);
    com_release(src3_in);
    com_release(dst3_ras);
    com_release(src3_ras);
    com_release(dst3_stm);
    com_release(src3_stm);
    com_release(statics);

    // 2. shcore.dll!#127 (QuerySourceCreateFromKeyEx) positive & negative checks.
    const WCHAR *root_sub = L"Software\\ZeroPropStoreTest_127";
    p_reg_del(HKEY_CURRENT_USER, root_sub);
    HKEY root_key = NULL;
    CHECK(p_reg_create(HKEY_CURRENT_USER, root_sub, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &root_key, NULL) == ERROR_SUCCESS);

    void *qs = (void *)0x1;
    CHECK(p_qs_ex(root_key, L"Missing", FALSE, KEY_READ, &k_iid_query_source_vista, &qs) ==
          HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND) && qs == NULL);
    CHECK(p_qs_ex(root_key, NULL, FALSE, 0, &k_iid_query_source_vista, NULL) == E_POINTER);
    CHECK(p_qs_ex(root_key, NULL, FALSE, 0, NULL, &qs) == E_POINTER);
    CHECK(p_qs_ex(root_key, NULL, TRUE, 0, &k_iid_query_source_vista, &qs) == E_INVALIDARG);

    // Create subkey via #127 with explicit KEY_READ|KEY_WRITE and unaligned IID/out.
    BYTE unaligned_iid[18];
    BYTE unaligned_qs[10];
    memset(unaligned_iid, 0x33, sizeof(unaligned_iid));
    memset(unaligned_qs, 0x77, sizeof(unaligned_qs));
    memcpy(unaligned_iid + 1, &k_iid_query_source_vista, sizeof(GUID));
    CHECK(p_qs_ex(root_key, L"Child", TRUE, KEY_READ | KEY_WRITE,
                  (const GUID *)(unaligned_iid + 1), (void **)(unaligned_qs + 1)) == S_OK);
    CHECK(unaligned_qs[0] == 0x77 && unaligned_qs[9] == 0x77);
    memcpy(&qs, unaligned_qs + 1, sizeof(qs));
    CHECK(qs != NULL);

    // Use IObjectWithRegistryKey::GetKey to obtain a handle and write a test value.
    void *owrk = NULL;
    HKEY child_key = NULL;
    CHECK(com_qi(qs, &k_iid_obj_with_reg_key_vista, &owrk) == S_OK && owrk != NULL);
    CHECK(((owrk_get_key_fn)((com_iface *)owrk)->vt[4])(owrk, KEY_WRITE, &child_key) == S_OK && child_key != NULL);
    const WCHAR *msg = L"PropStoreExValue";
    CHECK(p_reg_set(child_key, L"Title", 0, REG_SZ, (const BYTE *)msg, (DWORD)((wcslen(msg) + 1) * sizeof(WCHAR))) == ERROR_SUCCESS);
    p_reg_close(child_key);
    com_release(owrk);
    com_release(qs);

    // Reopen with amDesired == 0 (default KEY_READ) and query the written string.
    CHECK(p_qs_ex(root_key, L"Child", FALSE, 0, &k_iid_query_source_vista, &qs) == S_OK && qs != NULL);
    LPWSTR val = NULL;
    CHECK(((qs_query_str_fn)((com_iface *)qs)->vt[4])(qs, NULL, L"Title", &val) == S_OK && val != NULL);
    CHECK(wcscmp(val, msg) == 0);
    p_free(val);
    com_release(qs);

    p_reg_close(root_key);
    p_reg_del(HKEY_CURRENT_USER, root_sub);
    return 0;
}

static int test_windows_storage_providers(HMODULE ws, HMODULE ole32) {
    kf_from_csidl_fn p_from_csidl = (kf_from_csidl_fn)(void *)GetProcAddress(ws, "SHKnownFolderFromCSIDL");
    kf_to_csidl_fn p_to_csidl = (kf_to_csidl_fn)(void *)GetProcAddress(ws, "SHKnownFolderToCSIDL");
    add_recent_fn p_add_recent = (add_recent_fn)(void *)GetProcAddress(ws, "STORAGE_SHAddToRecentDocs");
    create_dir_fn p_create_dir = (create_dir_fn)(void *)GetProcAddress(ws, "STORAGE_SHCreateDirectory");
    create_dir_ex_a_fn p_create_dir_a = (create_dir_ex_a_fn)(void *)GetProcAddress(ws, "STORAGE_SHCreateDirectoryExA");
    create_sia_fn p_sia = (create_sia_fn)(void *)GetProcAddress(ws, "STORAGE_SHCreateShellItemArray");
    create_sia_do_fn p_sia_do = (create_sia_do_fn)(void *)GetProcAddress(ws, "STORAGE_SHCreateShellItemArrayFromDataObject");
    create_sia_idls_fn p_sia_idls = (create_sia_idls_fn)(void *)GetProcAddress(ws, "STORAGE_SHCreateShellItemArrayFromIDLists");
    create_sia_item_fn p_sia_item = (create_sia_item_fn)(void *)GetProcAddress(ws, "STORAGE_SHCreateShellItemArrayFromShellItem");
    file_op_a_fn p_file_op_a = (file_op_a_fn)(void *)GetProcAddress(ws, "STORAGE_SHFileOperationA");
    free_mappings_fn p_free_map = (free_mappings_fn)(void *)GetProcAddress(ws, "STORAGE_SHFreeNameMappings");
    open_select_fn p_open_sel = (open_select_fn)(void *)GetProcAddress(ws, "STORAGE_SHOpenFolderAndSelectItems");
    prep_write_a_fn p_prep_a = (prep_write_a_fn)(void *)GetProcAddress(ws, "STORAGE_SHPathPrepareForWriteA");
    prep_write_w_fn p_prep_w = (prep_write_w_fn)(void *)GetProcAddress(ws, "STORAGE_SHPathPrepareForWriteW");

    sh_il_from_path_fn p_il_from_path = (sh_il_from_path_fn)(void *)GetProcAddress(ws, "SHILCreateFromPath");
    il_find_child_fn p_il_child = (il_find_child_fn)(void *)GetProcAddress(ws, "ILFindChild");
    il_free_fn p_il_free = (il_free_fn)(void *)GetProcAddress(ws, "ILFree");
    sh_create_item_fn p_create_item = (sh_create_item_fn)(void *)GetProcAddress(ws, "SHCreateItemFromParsingName");
    sh_create_do_fn p_create_do = (sh_create_do_fn)(void *)GetProcAddress(ws, "SHCreateDataObject");
    co_init_ex_fn p_co_init = (co_init_ex_fn)(void *)GetProcAddress(ole32, "CoInitializeEx");
    co_uninit_fn p_co_uninit = (co_uninit_fn)(void *)GetProcAddress(ole32, "CoUninitialize");

    CHECK(p_from_csidl && p_to_csidl && p_add_recent && p_create_dir && p_create_dir_a);
    CHECK(p_sia && p_sia_do && p_sia_idls && p_sia_item);
    CHECK(p_file_op_a && p_free_map && p_open_sel && p_prep_a && p_prep_w);
    CHECK(p_il_from_path && p_il_child && p_il_free && p_create_item && p_create_do);
    CHECK(p_co_init && p_co_uninit);

    // 1. SHKnownFolderFromCSIDL & SHKnownFolderToCSIDL (positive, unaligned, alias, negative).
    BYTE fid_raw[18];
    BYTE csidl_raw[6];
    memset(fid_raw, 0x5a, sizeof(fid_raw));
    memset(csidl_raw, 0xa5, sizeof(csidl_raw));
    CHECK(p_from_csidl(CSIDL_WINDOWS, (GUID *)(fid_raw + 1)) == S_OK);
    CHECK(fid_raw[0] == 0x5a && fid_raw[17] == 0x5a);
    CHECK(memcmp(fid_raw + 1, &k_folderid_windows, sizeof(GUID)) == 0);

    CHECK(p_to_csidl((const GUID *)(fid_raw + 1), (int *)(csidl_raw + 1)) == S_OK);
    CHECK(csidl_raw[0] == 0xa5 && csidl_raw[5] == 0xa5);
    int out_csidl = 0;
    memcpy(&out_csidl, csidl_raw + 1, sizeof(out_csidl));
    CHECK(out_csidl == CSIDL_WINDOWS);

    GUID fid = {0};
    CHECK(p_from_csidl(CSIDL_PERSONAL | CSIDL_FLAG_CREATE, &fid) == S_OK);
    CHECK(memcmp(&fid, &k_folderid_documents, sizeof(GUID)) == 0);
    CHECK(p_from_csidl(CSIDL_DESKTOPDIRECTORY, &fid) == S_OK);
    CHECK(memcmp(&fid, &k_folderid_desktop, sizeof(GUID)) == 0);
    CHECK(p_to_csidl(&fid, &out_csidl) == S_OK && out_csidl == CSIDL_DESKTOP);

    CHECK(p_from_csidl(CSIDL_WINDOWS, NULL) == E_POINTER);
    CHECK(p_to_csidl(&k_folderid_windows, NULL) == E_POINTER);
    out_csidl = 99;
    CHECK(p_to_csidl(NULL, &out_csidl) == E_INVALIDARG && out_csidl == -1);
    out_csidl = 99;
    CHECK(p_to_csidl(&k_folderid_downloads, &out_csidl) == E_INVALIDARG && out_csidl == -1);
    fid = k_folderid_windows;
    CHECK(p_from_csidl(0x00ff, &fid) == E_INVALIDARG);
    CHECK(p_from_csidl(-1, &fid) == E_INVALIDARG);
    CHECK(p_from_csidl(0x0124, &fid) == E_INVALIDARG);

    // 2. Temporary workspace for directory, path prep, file op, and shell item arrays.
    WCHAR temp_w[MAX_PATH], base_w[MAX_PATH], sub_w[MAX_PATH], file_w[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp_w);
    CHECK(n > 0 && n < MAX_PATH - 80);
    CHECK(GetTempFileNameW(temp_w, L"zps", 0, base_w) != 0);
    CHECK(DeleteFileW(base_w));

    // STORAGE_SHCreateDirectory (positive, duplicate, negative).
    CHECK(p_create_dir(NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(p_create_dir(NULL, base_w) == ERROR_SUCCESS);
    CHECK((GetFileAttributesW(base_w) & FILE_ATTRIBUTE_DIRECTORY) != 0);
    CHECK(p_create_dir(NULL, base_w) == ERROR_ALREADY_EXISTS);

    // STORAGE_SHCreateDirectoryExA (positive, duplicate, negative).
    char base_a[MAX_PATH], sub_a[MAX_PATH], prep_a[MAX_PATH];
    CHECK(WideCharToMultiByte(CP_ACP, 0, base_w, -1, base_a, MAX_PATH, NULL, NULL) > 0);
    snprintf(sub_a, sizeof(sub_a), "%s\\ansi_sub", base_a);
    CHECK(p_create_dir_a(NULL, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(p_create_dir_a(NULL, sub_a, NULL) == ERROR_SUCCESS);
    CHECK((GetFileAttributesA(sub_a) & FILE_ATTRIBUTE_DIRECTORY) != 0);
    CHECK(p_create_dir_a(NULL, sub_a, NULL) == ERROR_ALREADY_EXISTS);

    // STORAGE_SHPathPrepareForWriteW / A (positive creation + negative missing without DIRCREATE).
    swprintf(sub_w, MAX_PATH, L"%ls\\prep_w", base_w);
    CHECK(FAILED(p_prep_w(NULL, NULL, NULL, 0)));
    CHECK(FAILED(p_prep_w(NULL, NULL, sub_w, SHPPFW_NONE)));
    CHECK(p_prep_w(NULL, NULL, sub_w, SHPPFW_DIRCREATE) == S_OK);
    CHECK((GetFileAttributesW(sub_w) & FILE_ATTRIBUTE_DIRECTORY) != 0);

    snprintf(prep_a, sizeof(prep_a), "%s\\prep_a", base_a);
    CHECK(FAILED(p_prep_a(NULL, NULL, NULL, 0)));
    CHECK(FAILED(p_prep_a(NULL, NULL, prep_a, SHPPFW_NONE)));
    CHECK(p_prep_a(NULL, NULL, prep_a, SHPPFW_DIRCREATE) == S_OK);
    CHECK((GetFileAttributesA(prep_a) & FILE_ATTRIBUTE_DIRECTORY) != 0);

    // Create sample file inside base_w.
    swprintf(file_w, MAX_PATH, L"%ls\\sample.txt", base_w);
    HANDLE hf = CreateFileW(file_w, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(hf, "propstore", 9, &written, NULL) && written == 9);
    CloseHandle(hf);

    // STORAGE_SHFileOperationA + STORAGE_SHFreeNameMappings (positive copy + delete, negative NULL).
    CHECK(p_file_op_a(NULL) != 0);
    p_free_map(NULL);

    char from_zz[MAX_PATH + 2], to_zz[MAX_PATH + 2];
    memset(from_zz, 0, sizeof(from_zz));
    memset(to_zz, 0, sizeof(to_zz));
    snprintf(from_zz, MAX_PATH, "%s\\sample.txt", base_a);
    snprintf(to_zz, MAX_PATH, "%s\\copied.txt", base_a);
    SHFILEOPSTRUCTA fop;
    memset(&fop, 0, sizeof(fop));
    fop.wFunc = FO_COPY;
    fop.pFrom = from_zz;
    fop.pTo = to_zz;
    fop.fFlags = FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_WANTMAPPINGHANDLE;
    CHECK(p_file_op_a(&fop) == 0);
    CHECK(GetFileAttributesA(to_zz) != INVALID_FILE_ATTRIBUTES);
    if (fop.hNameMappings) {
        p_free_map(fop.hNameMappings);
    }

    // Delete copied.txt via STORAGE_SHFileOperationA.
    memset(&fop, 0, sizeof(fop));
    fop.wFunc = FO_DELETE;
    fop.pFrom = to_zz;
    fop.fFlags = FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI;
    CHECK(p_file_op_a(&fop) == 0);
    CHECK(GetFileAttributesA(to_zz) == INVALID_FILE_ATTRIBUTES);

    // Build PIDLs for IShellItemArray and selection tests.
    PIDLIST_ABSOLUTE dir_pidl = NULL;
    PIDLIST_ABSOLUTE file_pidl = NULL;
    CHECK(p_il_from_path(base_w, &dir_pidl, NULL) == S_OK && dir_pidl != NULL);
    CHECK(p_il_from_path(file_w, &file_pidl, NULL) == S_OK && file_pidl != NULL);
    PUITEMID_CHILD child_pidl = p_il_child(dir_pidl, file_pidl);
    CHECK(child_pidl != NULL);

    // STORAGE_SHCreateShellItemArray (positive + negative).
    void *arr = NULL;
    DWORD count = 0;
    PCUITEMID_CHILD child_list[1] = {child_pidl};
    CHECK(p_sia(dir_pidl, NULL, 1, child_list, NULL) == E_POINTER);
    CHECK(p_sia(dir_pidl, NULL, 1, NULL, &arr) == E_INVALIDARG && arr == NULL);
    CHECK(p_sia(dir_pidl, NULL, 1, child_list, &arr) == S_OK && arr != NULL);
    CHECK(((sia_get_count_fn)((com_iface *)arr)->vt[7])(arr, &count) == S_OK && count == 1);
    com_release(arr);

    // STORAGE_SHCreateShellItemArrayFromIDLists (positive + negative).
    PCIDLIST_ABSOLUTE abs_list[1] = {file_pidl};
    arr = NULL;
    count = 0;
    CHECK(p_sia_idls(1, abs_list, NULL) == E_POINTER);
    CHECK(FAILED(p_sia_idls(0, abs_list, &arr)));
    CHECK(p_sia_idls(1, abs_list, &arr) == S_OK && arr != NULL);
    CHECK(((sia_get_count_fn)((com_iface *)arr)->vt[7])(arr, &count) == S_OK && count == 1);
    com_release(arr);

    // STORAGE_SHCreateShellItemArrayFromShellItem (positive + negative).
    void *item = NULL;
    CHECK(p_create_item(file_w, NULL, &k_iid_ishell_item, &item) == S_OK && item != NULL);
    arr = NULL;
    count = 0;
    CHECK(p_sia_item(item, &k_iid_ishell_item_array, NULL) == E_POINTER);
    CHECK(p_sia_item(NULL, &k_iid_ishell_item_array, &arr) == E_INVALIDARG && arr == NULL);
    CHECK(p_sia_item(item, &k_iid_ishell_item_array, &arr) == S_OK && arr != NULL);
    CHECK(((sia_get_count_fn)((com_iface *)arr)->vt[7])(arr, &count) == S_OK && count == 1);
    com_release(arr);
    com_release(item);

    // STORAGE_SHCreateShellItemArrayFromDataObject (positive + negative).
    void *dobj = NULL;
    CHECK(p_create_do(dir_pidl, 1, child_list, NULL, &k_iid_idata_object, &dobj) == S_OK && dobj != NULL);
    arr = NULL;
    count = 0;
    CHECK(p_sia_do(dobj, &k_iid_ishell_item_array, NULL) == E_POINTER);
    CHECK(p_sia_do(NULL, &k_iid_ishell_item_array, &arr) == E_INVALIDARG && arr == NULL);
    CHECK(p_sia_do(dobj, &k_iid_ishell_item_array, &arr) == S_OK && arr != NULL);
    CHECK(((sia_get_count_fn)((com_iface *)arr)->vt[7])(arr, &count) == S_OK && count == 1);
    com_release(arr);
    com_release(dobj);

    // STORAGE_SHAddToRecentDocs (positive path + clear, negative bad kind).
    SetLastError(0);
    p_add_recent(SHARD_PATHW, file_w);
    p_add_recent(0, NULL);
    SetLastError(0);
    p_add_recent(0xdeadbeefu, file_w);
    CHECK(GetLastError() != 0);

    // STORAGE_SHOpenFolderAndSelectItems (invalid args, uninitialized COM, initialized COM).
    CHECK(p_open_sel(NULL, 0, NULL, 0) == E_INVALIDARG);
    CHECK(p_open_sel(dir_pidl, 0, NULL, 0x80000000u) == E_INVALIDARG);
    CHECK(p_open_sel(dir_pidl, 1, child_list, 0) == CO_E_NOTINITIALIZED);
    CHECK(p_co_init(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    CHECK(p_open_sel(dir_pidl, 1, child_list, 2 /* OFASI_OPENDESKTOP */) == E_NOTIMPL);
    CHECK(p_open_sel(dir_pidl, 1, child_list, 0) == REGDB_E_CLASSNOTREG);
    p_co_uninit();

    // Clean up temporary files and directories.
    p_il_free(file_pidl);
    p_il_free(dir_pidl);
    DeleteFileW(file_w);
    RemoveDirectoryW(sub_w);
    RemoveDirectoryA(prep_a);
    RemoveDirectoryA(sub_a);
    RemoveDirectoryW(base_w);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE shcore = LoadLibraryW(L"shcore.dll");
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    CHECK(shcore && combase && advapi && ole32 && ws);

    CHECK(test_shcore_providers(shcore, combase, advapi, ole32, ws) == 0);
    CHECK(test_windows_storage_providers(ws, ole32) == 0);

    puts("PASS zero_propstore");
    return 0;
}
