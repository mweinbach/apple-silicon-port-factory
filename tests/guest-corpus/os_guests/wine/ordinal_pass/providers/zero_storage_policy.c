// Dynamic Win64 guest checks for windows.storage.dll item-classification,
// junction-interface, and registry-verb multi-select exports:
// - CFSFolder_IsCommonItem
// - NeverProvidedByJunction
// - RegistryVerbs_GetHandlerMultiSelectModel
// ABI and behavior verified read-only against Windows x64 windows.storage.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef BOOL (WINAPI *pfn_is_common_item)(const void *pidl);
typedef BOOL (WINAPI *pfn_never_provided_by_junction)(const GUID *riid);
typedef int  (WINAPI *pfn_get_multiselect_model)(HKEY hkey, int default_type);

typedef HRESULT (WINAPI *pfn_sh_parse_display_name)(
    LPCWSTR name, void *pbc, void **ppidl, ULONG sfgao_in, ULONG *psfgao_out);
typedef void *  (WINAPI *pfn_il_find_last_id)(const void *pidl);
typedef void    (WINAPI *pfn_il_free)(void *pidl);

typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_delete_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

static const GUID k_never_junction_iids[13] = {
    {0x3017056Du, 0x9A91u, 0x4E90u, {0x93, 0x7D, 0x74, 0x6C, 0x72, 0xAB, 0xBF, 0x4F}},
    {0xA39EE748u, 0x6A27u, 0x4817u, {0xA6, 0xF2, 0x13, 0x91, 0x4B, 0xEF, 0x58, 0x90}},
    {0x10DF43C8u, 0x1DBEu, 0x11D3u, {0x8B, 0x34, 0x00, 0x60, 0x97, 0xDF, 0x5B, 0xD4}},
    {0x9D264146u, 0xA94Fu, 0x4195u, {0x9F, 0x9F, 0x3B, 0xB1, 0x2C, 0xE0, 0xC9, 0x55}},
    {0x388EED6Au, 0xDF36u, 0x4009u, {0xB5, 0xEA, 0x60, 0x9D, 0x33, 0x09, 0xCC, 0x5D}},
    {0x36149969u, 0x0A8Fu, 0x49C8u, {0x8B, 0x00, 0x4A, 0xEC, 0xB2, 0x02, 0x22, 0xFB}},
    {0x973810AEu, 0x9599u, 0x4B88u, {0x9E, 0x4D, 0x6E, 0xE9, 0x8C, 0x95, 0x52, 0xDA}},
    {0x886D8EEBu, 0x8CF2u, 0x4446u, {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99}},
    {0xBC110B6Du, 0x57E8u, 0x4148u, {0xA9, 0xC6, 0x91, 0x01, 0x5A, 0xB2, 0xF3, 0xA5}},
    {0x0000000Cu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}},
    {0x86187C37u, 0xE662u, 0x4D1Eu, {0xA1, 0x22, 0x74, 0x78, 0x67, 0x6D, 0x7E, 0x6E}},
    {0xD774A009u, 0x5A9Au, 0x4B52u, {0x80, 0xB9, 0xDA, 0xA2, 0xDE, 0xAF, 0x9B, 0xB3}},
    {0xF8BC0F33u, 0xBD7Cu, 0x4872u, {0xA6, 0xFE, 0x8D, 0xAB, 0x9E, 0xD2, 0xCF, 0x44}},
};

static const GUID k_other_iids[5] = {
    {0x00000000u, 0x0000u, 0x0000u, {0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00}},
    {0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}},
    {0x000214E6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}},
    {0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}},
    {0x7E9FB0D3u, 0x919Fu, 0x4307u, {0xAB, 0x2E, 0x9B, 0x18, 0x60, 0x31, 0x0C, 0x93}},
};

static int set_reg_sz(
    pfn_reg_set_w p_set, HKEY hkey, LPCWSTR name, LPCWSTR value) {
    DWORD bytes = (DWORD)((wcslen(value) + 1u) * sizeof(WCHAR));
    return p_set(hkey, name, 0, REG_SZ, (const BYTE *)value, bytes) == ERROR_SUCCESS;
}

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(ws && shell && advapi);

    pfn_is_common_item p_common =
        (pfn_is_common_item)(void *)GetProcAddress(ws, "CFSFolder_IsCommonItem");
    pfn_never_provided_by_junction p_never_junc =
        (pfn_never_provided_by_junction)(void *)GetProcAddress(ws, "NeverProvidedByJunction");
    pfn_get_multiselect_model p_msm =
        (pfn_get_multiselect_model)(void *)GetProcAddress(
            ws, "RegistryVerbs_GetHandlerMultiSelectModel");
    CHECK(p_common && p_never_junc && p_msm);

    pfn_sh_parse_display_name p_parse =
        (pfn_sh_parse_display_name)(void *)GetProcAddress(shell, "SHParseDisplayName");
    pfn_il_find_last_id p_last_id =
        (pfn_il_find_last_id)(void *)GetProcAddress(shell, "ILFindLastID");
    pfn_il_free p_il_free =
        (pfn_il_free)(void *)GetProcAddress(shell, "ILFree");
    CHECK(p_parse && p_last_id && p_il_free);

    pfn_reg_create_w p_reg_create =
        (pfn_reg_create_w)(void *)GetProcAddress(advapi, "RegCreateKeyExW");
    pfn_reg_set_w p_reg_set =
        (pfn_reg_set_w)(void *)GetProcAddress(advapi, "RegSetValueExW");
    pfn_reg_delete_tree_w p_reg_del_tree =
        (pfn_reg_delete_tree_w)(void *)GetProcAddress(advapi, "RegDeleteTreeW");
    pfn_reg_close p_reg_close =
        (pfn_reg_close)(void *)GetProcAddress(advapi, "RegCloseKey");
    CHECK(p_reg_create && p_reg_set && p_reg_del_tree && p_reg_close);

    // 1. CFSFolder_IsCommonItem: real parsed PIDL, positive/negative tags, unaligned, guard page.
    WCHAR temp_base[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_base);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64u);
    while (tlen > 0 && temp_base[tlen - 1u] == L'\\') {
        temp_base[--tlen] = 0;
    }
    WCHAR root_dir[MAX_PATH];
    WCHAR file_path[MAX_PATH];
    DWORD pid = GetCurrentProcessId();
    swprintf(root_dir, MAX_PATH, L"%ls\\ws_policy_%lu", temp_base, (unsigned long)pid);
    swprintf(file_path, MAX_PATH, L"%ls\\item.txt", root_dir);
    CHECK(CreateDirectoryW(root_dir, NULL));
    HANDLE hf = CreateFileW(
        file_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE && CloseHandle(hf));

    void *parsed_pidl = NULL;
    CHECK(p_parse(file_path, NULL, &parsed_pidl, 0, NULL) == S_OK && parsed_pidl != NULL);
    void *last = p_last_id(parsed_pidl);
    CHECK(last != NULL && p_common(last) == FALSE);
    p_il_free(parsed_pidl);
    CHECK(DeleteFileW(file_path) && RemoveDirectoryW(root_dir));

    static const BYTE k_pos_flags[] = {0x38, 0x39, 0x3A, 0x3D, 0x3E, 0x3F, 0xB8, 0xB9, 0xBA, 0xBF};
    for (size_t i = 0; i < sizeof(k_pos_flags); ++i) {
        BYTE raw[8];
        memset(raw, 0xAA, sizeof(raw));
        raw[1] = 4;
        raw[2] = 0;
        raw[3] = k_pos_flags[i];
        raw[4] = 0;
        CHECK(p_common(raw + 1) == TRUE);
    }

    static const BYTE k_neg_flags[] = {0x00, 0x1F, 0x2F, 0x30, 0x31, 0x32, 0x34, 0x48, 0x78, 0xB1, 0xB2};
    for (size_t i = 0; i < sizeof(k_neg_flags); ++i) {
        BYTE item[4] = {4, 0, k_neg_flags[i], 0};
        CHECK(p_common(item) == FALSE);
    }
    BYTE empty_item[4] = {0, 0, 0x39, 0};
    BYTE short_item[4] = {2, 0, 0x39, 0};
    CHECK(p_common(empty_item) == FALSE);
    CHECK(p_common(short_item) == FALSE);
    CHECK(p_common(NULL) == FALSE);

    const SIZE_T k_stride = 0x4000u;
    BYTE *region = (BYTE *)VirtualAlloc(NULL, k_stride * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region != NULL);
    DWORD old_prot = 0;
    BYTE *guard = region + k_stride;
    CHECK(VirtualProtect(guard, k_stride, PAGE_NOACCESS, &old_prot));

    // Empty terminator right before guard -> valid 2-byte read returns FALSE safely.
    guard[-2] = 0;
    guard[-1] = 0;
    CHECK(p_common(guard - 2) == FALSE);
    // Non-zero cb at -2 would read byte +2 in guard page -> rejected safely.
    guard[-2] = 6;
    guard[-1] = 0;
    CHECK(p_common(guard - 2) == FALSE);
    // Valid 3-byte common item ending at guard page boundary -> TRUE.
    guard[-3] = 3;
    guard[-2] = 0;
    guard[-1] = 0x3A;
    CHECK(p_common(guard - 3) == TRUE);
    CHECK(p_common(guard) == FALSE);

    // 2. NeverProvidedByJunction: all 13 corroborated IIDs (aligned & unaligned), negatives, guard.
    CHECK(p_never_junc(NULL) == FALSE);
    for (size_t i = 0; i < sizeof(k_never_junction_iids) / sizeof(k_never_junction_iids[0]); ++i) {
        CHECK(p_never_junc(&k_never_junction_iids[i]) == TRUE);
        BYTE unaligned[sizeof(GUID) + 2u];
        memset(unaligned, 0x5A, sizeof(unaligned));
        memcpy(unaligned + 1, &k_never_junction_iids[i], sizeof(GUID));
        CHECK(p_never_junc((const GUID *)(const void *)(unaligned + 1)) == TRUE);
        CHECK(unaligned[0] == 0x5A && unaligned[sizeof(GUID) + 1u] == 0x5A);
    }
    for (size_t i = 0; i < sizeof(k_other_iids) / sizeof(k_other_iids[0]); ++i) {
        CHECK(p_never_junc(&k_other_iids[i]) == FALSE);
    }
    CHECK(p_never_junc((const GUID *)(const void *)(guard - 8)) == FALSE);
    memcpy(guard - sizeof(GUID), &k_never_junction_iids[9], sizeof(GUID));
    CHECK(p_never_junc((const GUID *)(const void *)(guard - sizeof(GUID))) == TRUE);
    CHECK(VirtualFree(region, 0, MEM_RELEASE));

    // 3. RegistryVerbs_GetHandlerMultiSelectModel: fallback, values, case, length cap, type check.
    CHECK(p_msm(NULL, 0) == 1);
    CHECK(p_msm(NULL, 1) == 2);
    CHECK(p_msm(NULL, 2) == 1);
    CHECK(p_msm(NULL, -1) == 1);

    WCHAR subkey[128];
    swprintf(subkey, 128, L"Software\\PortFactoryGuest\\StoragePolicy_%lu", (unsigned long)pid);
    HKEY hkey = NULL;
    CHECK(p_reg_create(
              HKEY_CURRENT_USER, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, NULL) ==
          ERROR_SUCCESS);
    CHECK(hkey != NULL);

    CHECK(p_msm(hkey, 0) == 1);
    CHECK(p_msm(hkey, 1) == 2);
    CHECK(p_msm(hkey, 2) == 1);

    CHECK(set_reg_sz(p_reg_set, hkey, L"MultiSelectModel", L"Single"));
    CHECK(p_msm(hkey, 1) == 0);
    CHECK(set_reg_sz(p_reg_set, hkey, L"MultiSelectModel", L"sInGlE"));
    CHECK(p_msm(hkey, 1) == 0);

    CHECK(set_reg_sz(p_reg_set, hkey, L"MultiSelectModel", L"Player"));
    CHECK(p_msm(hkey, 0) == 2);
    CHECK(set_reg_sz(p_reg_set, hkey, L"MultiSelectModel", L"PLAYER"));
    CHECK(p_msm(hkey, 0) == 2);

    CHECK(set_reg_sz(p_reg_set, hkey, L"MultiSelectModel", L"Document"));
    CHECK(p_msm(hkey, 1) == 1);
    CHECK(set_reg_sz(p_reg_set, hkey, L"MultiSelectModel", L"UnrecognizedModel"));
    CHECK(p_msm(hkey, 1) == 1);

    // >48 bytes (28 WCHARs incl. NUL = 56 bytes) -> RegGetValueW fails -> fallback.
    CHECK(set_reg_sz(p_reg_set, hkey, L"MultiSelectModel", L"TooLongMultiSelectModelName"));
    CHECK(p_msm(hkey, 0) == 1);
    CHECK(p_msm(hkey, 1) == 2);

    // Non-REG_SZ value -> RRF_RT_REG_SZ fails -> fallback.
    DWORD dw = 0;
    CHECK(p_reg_set(hkey, L"MultiSelectModel", 0, REG_DWORD, (const BYTE *)&dw, sizeof(dw)) ==
          ERROR_SUCCESS);
    CHECK(p_msm(hkey, 0) == 1);
    CHECK(p_msm(hkey, 1) == 2);

    CHECK(p_reg_close(hkey) == ERROR_SUCCESS);
    CHECK(p_reg_del_tree(HKEY_CURRENT_USER, subkey) == ERROR_SUCCESS);

    puts("PASS zero_storage_policy");
    return 0;
}
