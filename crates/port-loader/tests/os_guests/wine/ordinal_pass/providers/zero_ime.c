// Win64 guest test for verified msctf.dll (TF_GetMlngIconIndex,
// TF_InatExtractIcon) and imm32.dll (ImmGetImeInfoEx, ImmLoadLayout,
// ImmSetActiveContextConsoleIME, ImmSystemHandler,
// ImmPutImeMenuItemsIntoMappedFile) providers.
// Strictly guest-local; uses check.h, dynamic GetProcAddress imports, unaligned
// guest buffers, WndProc callbacks, and positive/negative coverage.
#undef _WIN32_WINNT
#include "check.h"
#include <imm.h>
#include <stddef.h>

#define GET(mod, type, name) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define IMEINFOEX_SIZE        352u
#define IMEINFOEX_LOAD_OFF    0x04Cu
#define IMEINFOEX_PRODVER_OFF 0x050u
#define IMEINFOEX_WINVER_OFF  0x054u
#define IMEINFOEX_DESC_OFF    0x058u
#define IMEINFOEX_FILE_OFF    0x0BCu

#ifndef IMEVER_0400
#define IMEVER_0400           0x00040000u
#endif

#define IME_INFO_EX_KBD       0u
#define IME_INFO_EX_KBD_TFS   1u
#define IME_INFO_EX_WINDOW    2u
#define IME_INFO_EX_FILENAME  3u

#define IMS_SENDNOTIFICATION  0x1Fu
#define IMS_COMPLETECOMPSTR   0x20u
#define IMS_SETLANGBAND       0x23u
#define IMS_UNSETLANGBAND     0x24u
#define WM_USER_LANGBAND      (WM_USER + 0x105u)

typedef struct {
    DWORD     dwVersion;
    DWORD     dwBufferSize;
    DWORD     dwFlags;
    DWORD     dwType;
    ULONG_PTR dwParentOffset;
    ULONG_PTR dwItemsOffset;
    DWORD     dwCount;
    DWORD     dwPad;
    ULONG_PTR dwBitmapListOffset;
    ULONG_PTR dwEndOffset;
} IMEMENUINFO_W64;

_Static_assert(sizeof(IMEMENUINFO_W64) == 56, "Win64 IMEMENUINFO size");
_Static_assert(offsetof(IMEMENUINFO_W64, dwParentOffset) == 16, "dwParentOffset");
_Static_assert(offsetof(IMEMENUINFO_W64, dwItemsOffset) == 24, "dwItemsOffset");
_Static_assert(offsetof(IMEMENUINFO_W64, dwCount) == 32, "dwCount");
_Static_assert(offsetof(IMEMENUINFO_W64, dwBitmapListOffset) == 40, "dwBitmapListOffset");
_Static_assert(offsetof(IMEMENUINFO_W64, dwEndOffset) == 48, "dwEndOffset");

typedef HRESULT (WINAPI *fn_TF_InitMlngInfo)(void);
typedef int     (WINAPI *fn_TF_MlngInfoCount)(void);
typedef BOOL    (WINAPI *fn_TF_GetMlngHKL)(int, HKL *, LPWSTR, int);
typedef int     (WINAPI *fn_TF_GetMlngIconIndex)(int);
typedef HICON   (WINAPI *fn_TF_InatExtractIcon)(int);
typedef HRESULT (WINAPI *fn_TF_InvalidAssemblyListCache)(void);

typedef BOOL    (WINAPI *fn_ImmGetImeInfoEx)(void *, DWORD, const void *);
typedef BOOL    (WINAPI *fn_ImmLoadLayout)(HKL, void *);
typedef BOOL    (WINAPI *fn_ImmSetActiveContextConsoleIME)(HWND, BOOL);
typedef LRESULT (WINAPI *fn_ImmSystemHandler)(HIMC, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_ImmPutImeMenuItemsIntoMappedFile)(HIMC);
typedef HIMC    (WINAPI *fn_ImmGetContext)(HWND);
typedef BOOL    (WINAPI *fn_ImmReleaseContext)(HWND, HIMC);
typedef BOOL    (WINAPI *fn_ImmSetCompositionStringW)(HIMC, DWORD, LPCVOID, DWORD, LPCVOID, DWORD);
typedef LONG    (WINAPI *fn_ImmGetCompositionStringW)(HIMC, DWORD, LPVOID, DWORD);

typedef BOOL    (WINAPI *fn_NtUserSetImeInfoEx)(const void *);
typedef BOOL    (WINAPI *fn_DeleteObject)(HGDIOBJ);
typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);

static int g_setctx_on = 0;
static int g_setctx_off = 0;
static int g_endcomp = 0;
static int g_langband_on = 0;
static int g_langband_off = 0;

static LRESULT CALLBACK zero_ime_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_IME_SETCONTEXT) {
        if (wp) g_setctx_on++;
        else g_setctx_off++;
        return 0;
    }
    if (msg == WM_IME_ENDCOMPOSITION) {
        g_endcomp++;
        return 0;
    }
    if (msg == WM_USER_LANGBAND) {
        if (lp) {
            g_langband_on++;
            return 0x2468;
        }
        g_langband_off++;
        return 0x1357;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

static void wr16(BYTE *p, WORD v) { memcpy(p, &v, 2); }
static void wr32(BYTE *p, DWORD v) { memcpy(p, &v, 4); }

static size_t append_ver_node(
    BYTE *dst,
    const WCHAR *key,
    WORD wtype,
    const BYTE *val,
    size_t val_bytes,
    WORD val_len_field,
    const BYTE *children,
    size_t child_bytes
) {
    size_t pos = 6;
    size_t key_bytes = (wcslen(key) + 1) * sizeof(WCHAR);
    memcpy(dst + pos, key, key_bytes);
    pos += key_bytes;
    while (pos & 3u) dst[pos++] = 0;
    if (val_bytes > 0) {
        memcpy(dst + pos, val, val_bytes);
        pos += val_bytes;
    }
    while (pos & 3u) dst[pos++] = 0;
    if (child_bytes > 0) {
        memcpy(dst + pos, children, child_bytes);
        pos += child_bytes;
    }
    wr16(dst + 0, (WORD)pos);
    wr16(dst + 2, val_len_field);
    wr16(dst + 4, wtype);
    return pos;
}

static BOOL write_staged_pe_with_version(
    LPCWSTR path,
    DWORD file_type,
    DWORD file_subtype,
    DWORD prod_ver_ms,
    const WCHAR *desc
) {
    BYTE fixed[52];
    memset(fixed, 0, sizeof(fixed));
    wr32(fixed + 0, 0xFEEF04BDu);
    wr32(fixed + 16, prod_ver_ms);
    wr32(fixed + 36, file_type);
    wr32(fixed + 40, file_subtype);

    BYTE trans_val[4] = { 0x11, 0x04, 0xB0, 0x04 };
    BYTE trans_node[64], vfi_node[128];
    size_t trans_len = append_ver_node(trans_node, L"Translation", 0, trans_val, 4, 4, NULL, 0);
    size_t vfi_len = append_ver_node(vfi_node, L"VarFileInfo", 1, NULL, 0, 0, trans_node, trans_len);

    size_t desc_chars = wcslen(desc) + 1;
    BYTE desc_node[192], lang_node[256], sfi_node[320];
    size_t desc_len = append_ver_node(
        desc_node,
        L"FileDescription",
        1,
        (const BYTE *)desc,
        desc_chars * sizeof(WCHAR),
        (WORD)desc_chars,
        NULL,
        0
    );
    size_t lang_len = append_ver_node(lang_node, L"041104B0", 1, NULL, 0, 0, desc_node, desc_len);
    size_t sfi_len = append_ver_node(sfi_node, L"StringFileInfo", 1, NULL, 0, 0, lang_node, lang_len);

    BYTE children[512];
    size_t child_pos = 0;
    memcpy(children + child_pos, vfi_node, vfi_len);
    child_pos += vfi_len;
    while (child_pos & 3u) children[child_pos++] = 0;
    memcpy(children + child_pos, sfi_node, sfi_len);
    child_pos += sfi_len;

    BYTE vs_block[768];
    size_t vs_len = append_ver_node(vs_block, L"VS_VERSION_INFO", 0, fixed, sizeof(fixed), 52, children, child_pos);

    BYTE pe[2048];
    memset(pe, 0, sizeof(pe));
    pe[0] = 'M';
    pe[1] = 'Z';
    wr32(pe + 0x3C, 0x40u);
    memcpy(pe + 0x40, "PE\0\0", 4);
    wr16(pe + 0x44, 0x8664u);
    wr16(pe + 0x46, 1u);
    wr16(pe + 0x54, 240u);
    wr16(pe + 0x56, 0x2002u); // IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE

    // OptionalHeader PE32+ at 0x58
    DWORD rsrc_size = (DWORD)(0x58u + vs_len);
    wr16(pe + 0x58, 0x020Bu);
    wr32(pe + 0x58 + 108, 16u);
    wr32(pe + 0x58 + 112 + 16, 0x1000u);
    wr32(pe + 0x58 + 112 + 20, rsrc_size);

    // Section #0 ".rsrc" at 0x148
    memcpy(pe + 0x148, ".rsrc", 5);
    wr32(pe + 0x148 + 12, 0x1000u);
    wr32(pe + 0x148 + 16, rsrc_size);
    wr32(pe + 0x148 + 20, 0x200u);

    // .rsrc at 0x200
    BYTE *rsrc = pe + 0x200;
    wr16(rsrc + 14, 1u);
    wr32(rsrc + 16, 16u);          // RT_VERSION
    wr32(rsrc + 20, 0x80000018u);
    wr16(rsrc + 0x18 + 14, 1u);
    wr32(rsrc + 0x18 + 16, 1u);    // Name ID 1
    wr32(rsrc + 0x18 + 20, 0x80000030u);
    wr16(rsrc + 0x30 + 14, 1u);
    wr32(rsrc + 0x30 + 16, 0x0411u);
    wr32(rsrc + 0x30 + 20, 0x0048u);
    wr32(rsrc + 0x48, 0x1058u);    // Data RVA
    wr32(rsrc + 0x4C, (DWORD)vs_len);
    memcpy(rsrc + 0x58, vs_block, vs_len);

    HANDLE hf = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(hf, pe, 0x200u + rsrc_size, &written, NULL) && written == 0x200u + rsrc_size;
    CloseHandle(hf);
    return ok;
}

int main(void) {
    HMODULE ctf = LoadLibraryW(L"msctf.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    HMODULE w32 = LoadLibraryW(L"win32u.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(ctf && imm && w32 && adv && gdi);

    GET(ctf, fn_TF_InitMlngInfo, TF_InitMlngInfo);
    GET(ctf, fn_TF_MlngInfoCount, TF_MlngInfoCount);
    GET(ctf, fn_TF_GetMlngHKL, TF_GetMlngHKL);
    GET(ctf, fn_TF_GetMlngIconIndex, TF_GetMlngIconIndex);
    GET(ctf, fn_TF_InatExtractIcon, TF_InatExtractIcon);
    GET(ctf, fn_TF_InvalidAssemblyListCache, TF_InvalidAssemblyListCache);

    GET(imm, fn_ImmGetImeInfoEx, ImmGetImeInfoEx);
    GET(imm, fn_ImmLoadLayout, ImmLoadLayout);
    GET(imm, fn_ImmSetActiveContextConsoleIME, ImmSetActiveContextConsoleIME);
    GET(imm, fn_ImmSystemHandler, ImmSystemHandler);
    GET(imm, fn_ImmPutImeMenuItemsIntoMappedFile, ImmPutImeMenuItemsIntoMappedFile);
    GET(imm, fn_ImmGetContext, ImmGetContext);
    GET(imm, fn_ImmReleaseContext, ImmReleaseContext);
    GET(imm, fn_ImmSetCompositionStringW, ImmSetCompositionStringW);
    GET(imm, fn_ImmGetCompositionStringW, ImmGetCompositionStringW);

    GET(w32, fn_NtUserSetImeInfoEx, NtUserSetImeInfoEx);
    GET(gdi, fn_DeleteObject, DeleteObject);
    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteKeyW, RegDeleteKeyW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    // ------------------------------------------------------------------
    // 1. msctf.dll: TF_GetMlngIconIndex, TF_InatExtractIcon
    // ------------------------------------------------------------------
    CHECK(pTF_InvalidAssemblyListCache() == S_OK);
    CHECK(pTF_MlngInfoCount() == 0);
    CHECK(pTF_GetMlngIconIndex(0) == -1);
    CHECK(pTF_GetMlngIconIndex(-1) == -1);
    CHECK(pTF_InatExtractIcon(0) == NULL);
    CHECK(pTF_InatExtractIcon(-1) == NULL);

    CHECK(pTF_InitMlngInfo() == S_OK);
    int mlng_count = pTF_MlngInfoCount();
    CHECK(mlng_count > 0);
    BYTE hkl_raw[16];
    memset(hkl_raw, 0xCC, sizeof(hkl_raw));
    CHECK(pTF_GetMlngHKL(0, (HKL *)(hkl_raw + 1), NULL, 0));
    HKL mlng_hkl = NULL;
    memcpy(&mlng_hkl, hkl_raw + 1, sizeof(mlng_hkl));
    CHECK(mlng_hkl != NULL && hkl_raw[0] == 0xCC && hkl_raw[1 + sizeof(HKL)] == 0xCC);
    CHECK(pTF_GetMlngIconIndex(-1) == -1);
    CHECK(pTF_GetMlngIconIndex(mlng_count) == -1);

    int icon_idx = pTF_GetMlngIconIndex(0);
    CHECK(icon_idx >= 0);
    CHECK(pTF_GetMlngIconIndex(0) == icon_idx);

    HICON ic1 = pTF_InatExtractIcon(icon_idx);
    HICON ic2 = pTF_InatExtractIcon(icon_idx);
    CHECK(ic1 != NULL && ic2 != NULL && ic1 != ic2);
    ICONINFO ii;
    memset(&ii, 0, sizeof(ii));
    CHECK(GetIconInfo(ic1, &ii));
    CHECK(ii.fIcon == TRUE);
    if (ii.hbmMask) CHECK(pDeleteObject(ii.hbmMask));
    if (ii.hbmColor) CHECK(pDeleteObject(ii.hbmColor));
    CHECK(DestroyIcon(ic1));
    CHECK(DestroyIcon(ic2));
    CHECK(pTF_InatExtractIcon(-1) == NULL);
    CHECK(pTF_InatExtractIcon(icon_idx + 100) == NULL);

    // Cache invalidation tears down icon list cleanly.
    CHECK(pTF_InvalidAssemblyListCache() == S_OK);
    CHECK(pTF_InatExtractIcon(icon_idx) == NULL);
    CHECK(pTF_GetMlngIconIndex(0) == -1);

    // ------------------------------------------------------------------
    // 2. imm32.dll: ImmLoadLayout + ImmGetImeInfoEx (staged PE + registry)
    // ------------------------------------------------------------------
    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(L"C:\\Windows\\System32", NULL);
    const WCHAR *good_ime_path = L"C:\\Windows\\System32\\zeroime_drv.ime";
    const WCHAR *bad_dll_path = L"C:\\Windows\\System32\\zeroime_bad.dll";
    CHECK(write_staged_pe_with_version(good_ime_path, 3u, 0x0Bu, 0x00030005u, L"Zero IME Driver"));
    CHECK(write_staged_pe_with_version(bad_dll_path, 2u, 0u, 0x00010000u, L"Plain DLL"));

    const WCHAR *good_key = L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\e0f50411";
    const WCHAR *bad_key  = L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\e0f60411";
    HKL good_hkl = (HKL)(ULONG_PTR)0xE0F50411u;
    HKL bad_hkl  = (HKL)(ULONG_PTR)0xE0F60411u;
    HKL miss_hkl = (HKL)(ULONG_PTR)0xE0F70411u;

    HKEY hk = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, good_key, 0, NULL, 0, KEY_WRITE, NULL, &hk, &disp) == 0);
    static const WCHAR good_file[] = L"zeroime_drv.ime";
    static const WCHAR good_label[] = L"Fallback Label";
    CHECK(pRegSetValueExW(hk, L"Ime File", 0, REG_SZ, (const BYTE *)good_file, sizeof(good_file)) == 0);
    CHECK(pRegSetValueExW(hk, L"Layout Text", 0, REG_SZ, (const BYTE *)good_label, sizeof(good_label)) == 0);
    CHECK(pRegCloseKey(hk) == 0);

    hk = NULL;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, bad_key, 0, NULL, 0, KEY_WRITE, NULL, &hk, &disp) == 0);
    static const WCHAR bad_file[] = L"zeroime_bad.dll";
    CHECK(pRegSetValueExW(hk, L"Ime File", 0, REG_SZ, (const BYTE *)bad_file, sizeof(bad_file)) == 0);
    CHECK(pRegCloseKey(hk) == 0);

    BYTE info_raw[IMEINFOEX_SIZE + 8];
    memset(info_raw, 0xAA, sizeof(info_raw));
    CHECK(!pImmLoadLayout(NULL, NULL));
    CHECK(!pImmLoadLayout(good_hkl, NULL));
    CHECK(!pImmLoadLayout(miss_hkl, info_raw + 1));
    CHECK(!pImmLoadLayout(bad_hkl, info_raw + 1)); // VFT_DLL rejected
    CHECK(pImmLoadLayout(good_hkl, info_raw + 1));
    CHECK(info_raw[0] == 0xAA && info_raw[1 + IMEINFOEX_SIZE] == 0xAA);

    HKL out_hkl = NULL;
    DWORD out_load = 1u, out_prod = 0u, out_winver = 0u;
    WCHAR out_desc[50], out_file[80];
    memcpy(&out_hkl, info_raw + 1 + 0, sizeof(out_hkl));
    memcpy(&out_load, info_raw + 1 + IMEINFOEX_LOAD_OFF, 4);
    memcpy(&out_prod, info_raw + 1 + IMEINFOEX_PRODVER_OFF, 4);
    memcpy(&out_winver, info_raw + 1 + IMEINFOEX_WINVER_OFF, 4);
    memcpy(out_desc, info_raw + 1 + IMEINFOEX_DESC_OFF, sizeof(out_desc));
    memcpy(out_file, info_raw + 1 + IMEINFOEX_FILE_OFF, sizeof(out_file));
    CHECK(out_hkl == good_hkl);
    CHECK(out_load == 0u);
    CHECK(out_prod == 0x00030005u);
    CHECK(out_winver == IMEVER_0400);
    CHECK(wcscmp(out_desc, L"Zero IME Driver") == 0);
    CHECK(wcscmp(out_file, L"zeroime_drv.ime") == 0);

    // Publish into win32u IMEINFOEX table and query via ImmGetImeInfoEx.
    CHECK(pNtUserSetImeInfoEx(info_raw + 1));
    BYTE key_raw[16];
    memset(key_raw, 0x33, sizeof(key_raw));
    memcpy(key_raw + 1, &good_hkl, sizeof(good_hkl));

    BYTE query_raw[IMEINFOEX_SIZE + 8];
    memset(query_raw, 0x55, sizeof(query_raw));
    CHECK(!pImmGetImeInfoEx(NULL, IME_INFO_EX_KBD, key_raw + 1));
    CHECK(!pImmGetImeInfoEx(query_raw + 1, IME_INFO_EX_KBD, NULL));
    CHECK(!pImmGetImeInfoEx(query_raw + 1, IME_INFO_EX_WINDOW, key_raw + 1));
    CHECK(!pImmGetImeInfoEx(query_raw + 1, 99u, key_raw + 1));
    CHECK(!pImmGetImeInfoEx(query_raw + 1, IME_INFO_EX_FILENAME, L"missing_zero.ime"));

    CHECK(pImmGetImeInfoEx(query_raw + 1, IME_INFO_EX_KBD, key_raw + 1));
    CHECK(query_raw[0] == 0x55 && query_raw[1 + IMEINFOEX_SIZE] == 0x55);
    DWORD q_prod = 0u;
    memcpy(&q_prod, query_raw + 1 + IMEINFOEX_PRODVER_OFF, 4);
    CHECK(q_prod == 0x00030005u);

    memset(query_raw, 0x66, sizeof(query_raw));
    CHECK(pImmGetImeInfoEx(query_raw + 1, IME_INFO_EX_KBD_TFS, key_raw + 1));
    memcpy(&out_hkl, query_raw + 1, sizeof(out_hkl));
    CHECK(out_hkl == good_hkl);

    memset(query_raw, 0x77, sizeof(query_raw));
    CHECK(pImmGetImeInfoEx(query_raw + 1, IME_INFO_EX_FILENAME, L"ZEROIME_DRV.IME"));
    memcpy(&out_hkl, query_raw + 1, sizeof(out_hkl));
    CHECK(out_hkl == good_hkl);

    // ------------------------------------------------------------------
    // 3. imm32.dll: ImmSetActiveContextConsoleIME + ImmSystemHandler
    //               + ImmPutImeMenuItemsIntoMappedFile
    // ------------------------------------------------------------------
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = zero_ime_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroImeTestWnd";
    CHECK(RegisterClassW(&wc) != 0);

    HWND hwnd = CreateWindowExW(0, wc.lpszClassName, L"ZeroIme", 0, 0, 0, 16, 16, HWND_MESSAGE, NULL, wc.hInstance, NULL);
    CHECK(hwnd != NULL);

    CHECK(!pImmSetActiveContextConsoleIME(NULL, TRUE));
    CHECK(pImmSetActiveContextConsoleIME(hwnd, TRUE));
    CHECK(g_setctx_on == 1);

    HIMC himc = pImmGetContext(hwnd);
    CHECK(himc != NULL);
    CHECK(pImmSetCompositionStringW(himc, SCS_SETSTR, L"hi", 4, NULL, 0));
    CHECK(pImmGetCompositionStringW(himc, GCS_COMPSTR, NULL, 0) == 4);

    CHECK(pImmSystemHandler(himc, IMS_COMPLETECOMPSTR, 0) == 0);
    CHECK(pImmGetCompositionStringW(himc, GCS_COMPSTR, NULL, 0) == 0);
    WCHAR res_buf[8];
    memset(res_buf, 0, sizeof(res_buf));
    CHECK(pImmGetCompositionStringW(himc, GCS_RESULTSTR, res_buf, sizeof(res_buf)) == 4);
    CHECK(res_buf[0] == L'h' && res_buf[1] == L'i');
    CHECK(g_endcomp >= 1);

    CHECK(pImmSystemHandler(himc, IMS_SETLANGBAND, (LPARAM)hwnd) == 0x2468);
    CHECK(pImmSystemHandler(himc, IMS_UNSETLANGBAND, (LPARAM)hwnd) == 0x1357);
    CHECK(g_langband_on == 1 && g_langband_off == 1);
    CHECK(pImmSystemHandler(himc, IMS_SETLANGBAND, 0) == 0);
    CHECK(pImmSystemHandler(himc, IMS_SENDNOTIFICATION, 0) == 0);
    CHECK(pImmSystemHandler(himc, 0x777u, 0) == 0);

    // Mapped-file IME menu serialization (negative + positive).
    CHECK(!pImmPutImeMenuItemsIntoMappedFile(NULL));
    CHECK(!pImmPutImeMenuItemsIntoMappedFile(himc));
    HANDLE hmap = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096, L"ImmMenuInfo");
    CHECK(hmap != NULL);
    IMEMENUINFO_W64 *view = (IMEMENUINFO_W64 *)MapViewOfFile(hmap, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    CHECK(view != NULL);
    memset(view, 0, sizeof(*view));
    view->dwVersion = 2;
    view->dwBufferSize = 4096;
    CHECK(!pImmPutImeMenuItemsIntoMappedFile(himc));
    view->dwVersion = 1;
    view->dwBufferSize = 4096;
    view->dwEndOffset = 0;
    CHECK(pImmPutImeMenuItemsIntoMappedFile(himc));
    CHECK(view->dwCount == 0 && view->dwEndOffset == sizeof(IMEMENUINFO_W64));
    CHECK(UnmapViewOfFile(view));
    CHECK(CloseHandle(hmap));

    CHECK(pImmReleaseContext(hwnd, himc));
    CHECK(pImmSetActiveContextConsoleIME(hwnd, FALSE));
    CHECK(g_setctx_off == 1);

    // Cleanup all temporary state.
    CHECK(DestroyWindow(hwnd));
    CHECK(UnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, good_key) == 0);
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, bad_key) == 0);
    CHECK(DeleteFileW(good_ime_path));
    CHECK(DeleteFileW(bad_dll_path));

    puts("PASS zero_ime");
    return 0;
}
