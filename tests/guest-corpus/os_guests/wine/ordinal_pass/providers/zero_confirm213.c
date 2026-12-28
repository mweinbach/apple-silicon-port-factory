// Dynamic Win64 guest test for windows.storage.dll!SHSysErrorMessageBox (confirm213).
//
// Exercises:
//   - Named-only resolution in Wine 12 windows.storage.spec (must not hijack retail #527)
//   - Verified 6-argument Win64 ABI (int return) & unaligned (+1) pszTitle/pszParam
//   - Shared bounded guest PE/MUI RT_STRING loading for %SystemRoot%\System32\en-US\shell32.dll.mui
//     and flat %SystemRoot%\System32\shell32.dll.mui (both PE32+ 0x20B and PE32 0x10B)
//   - Guard & negative cases:
//       * missing / corrupt / language-neutral / truncated shell32.dll.mui (zero invented strings;
//         unknown error with missing 0x1084 returns IDCANCEL == 2 per retail 0x180568cbd)
//       * headless without guest hook fails honestly with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION
//         (1459) even for MB_OK (zero headless auto-acceptance)
//       * invalid hwnd, invalid fuStyle, unsupported fuStyle (MB_HELP/MB_USERICON),
//         missing idTemplate, hostile %3 insert
//       * 0x4000 PAGE_NOACCESS guard boundaries for pszTitle and pszParam (rejected on fault,
//         accepted on exact-fit NUL-terminated strings ending right at guard)
//   - Positive interactive modal dialog tests via real guest WH_CALLWNDPROC hook + real Button
//     BM_CLICK / WM_CLOSE / WM_COMMAND interaction (zero host UI opened):
//       * FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM) error text + 0x1086 with non-matching param
//       * 0x1086 -> 0x1087 replacement when pszParam == NULL or already contained in szErr
//       * 0x1086 NOT replaced when pszParam == L"" (StrStrW empty-needle behavior) or when
//         high bits are set in idTemplate (0x00011086 compared before movzx ebx, bx)
//       * Unknown error falling back to _LoadErrMsg(0x1084) StringCchPrintfW formatting
//       * pszTitle resolution: explicit string, MAKEINTRESOURCEW(0x80c4), missing resource ->
//         owner text fallback, NULL -> owner text fallback, NULL with NULL owner -> empty caption
//       * Button styles (MB_OK, MB_OKCANCEL, MB_YESNO|MB_DEFBUTTON2, MB_ABORTRETRYIGNORE,
//         MB_RETRYCANCEL, MB_CANCELTRYCONTINUE|MB_ICONERROR), focus verification, owner
//         disable/re-enable across modality, MB_OK WM_CLOSE -> IDOK, MB_YESNO WM_CLOSE ignored
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_ERROR_NOT_SUPPORTED                    50u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_INVALID_FLAGS                    1004u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u
#define G_ERROR_RESOURCE_NAME_NOT_FOUND          1814u

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_SHOWWINDOW                          0x0018u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u

#define G_IDICON                                 20
#define G_IDTEXT                                 0xFFFF

#define G_MB_OK                                  0x00000000u
#define G_MB_OKCANCEL                            0x00000001u
#define G_MB_ABORTRETRYIGNORE                    0x00000002u
#define G_MB_YESNO                               0x00000004u
#define G_MB_RETRYCANCEL                         0x00000005u
#define G_MB_CANCELTRYCONTINUE                   0x00000006u
#define G_MB_ICONERROR                           0x00000010u
#define G_MB_USERICON                            0x00000080u
#define G_MB_DEFBUTTON2                          0x00000100u
#define G_MB_SYSTEMMODAL                         0x00001000u
#define G_MB_TASKMODAL                           0x00002000u
#define G_MB_HELP                                0x00004000u

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");

typedef int (WINAPI *fn_SHSysErrorMessageBox)(
    HWND    hwnd,
    LPCWSTR pszTitle,
    UINT    idTemplate,
    DWORD   err,
    LPCWSTR pszParam,
    UINT    fuStyle
);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetDlgCtrlID)(HWND);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef HWND    (WINAPI *fn_GetFocus)(void);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);

static fn_CallNextHookEx  g_CallNextHookEx  = NULL;
static fn_GetDlgItem      g_GetDlgItem      = NULL;
static fn_GetDlgCtrlID    g_GetDlgCtrlID    = NULL;
static fn_GetWindowTextW  g_GetWindowTextW  = NULL;
static fn_GetFocus        g_GetFocus        = NULL;
static fn_PostMessageW    g_PostMessageW    = NULL;
static fn_IsWindowEnabled g_IsWindowEnabled = NULL;

typedef struct _ResStr {
    uint16_t       id;
    const wchar_t *text;
} ResStr;

static void put16(BYTE *buf, size_t off, uint16_t v) {
    buf[off]     = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put32(BYTE *buf, size_t off, uint32_t v) {
    buf[off]     = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
    buf[off + 2] = (BYTE)((v >> 16) & 0xFFu);
    buf[off + 3] = (BYTE)((v >> 24) & 0xFFu);
}

/* Builds a valid synthetic PE32 or PE32+ resource-only MUI with real RT_STRING blocks. */
static size_t build_synthetic_mui_pe(
    int pe32_plus,
    uint16_t lang_id,
    const ResStr *entries,
    size_t entry_count,
    BYTE *out,
    size_t out_cap
) {
    enum { MAX_BLOCKS = 16, RSRC_RVA = 0x1000u, RSRC_RAW_OFF = 0x200u };
    uint16_t block_ids[MAX_BLOCKS];
    const wchar_t *block_strs[MAX_BLOCKS][16];
    size_t block_count = 0;

    for (size_t i = 0; i < entry_count; i++) {
        uint16_t bid = (uint16_t)((entries[i].id >> 4) + 1u);
        size_t slot = (size_t)(entries[i].id & 0x0Fu);
        size_t bi = block_count;
        for (size_t j = 0; j < block_count; j++) {
            if (block_ids[j] == bid) {
                bi = j;
                break;
            }
        }
        if (bi == block_count) {
            if (block_count >= MAX_BLOCKS) return 0;
            block_ids[block_count] = bid;
            for (size_t s = 0; s < 16; s++) block_strs[block_count][s] = NULL;
            block_count++;
        }
        block_strs[bi][slot] = entries[i].text;
    }
    if (block_count == 0) return 0;

    for (size_t i = 0; i < block_count; i++) {
        for (size_t j = i + 1; j < block_count; j++) {
            if (block_ids[j] < block_ids[i]) {
                uint16_t tmp_id = block_ids[i];
                block_ids[i] = block_ids[j];
                block_ids[j] = tmp_id;
                for (size_t s = 0; s < 16; s++) {
                    const wchar_t *tmp_s = block_strs[i][s];
                    block_strs[i][s] = block_strs[j][s];
                    block_strs[j][s] = tmp_s;
                }
            }
        }
    }

    size_t name_dir_off      = 16u + 8u;
    size_t lang_dirs_base    = name_dir_off + 16u + block_count * 8u;
    size_t data_entries_base = lang_dirs_base + block_count * 24u;
    size_t rsrc_pos          = (data_entries_base + block_count * 16u + 3u) & ~(size_t)3u;

    static BYTE rsrc[16384];
    if (rsrc_pos >= sizeof(rsrc)) return 0;
    memset(rsrc, 0, sizeof(rsrc));

    put16(rsrc, 14u, 1u);
    put32(rsrc, 16u, 6u); /* RT_STRING */
    put32(rsrc, 20u, 0x80000000u | (uint32_t)name_dir_off);

    put16(rsrc, name_dir_off + 14u, (uint16_t)block_count);

    for (size_t i = 0; i < block_count; i++) {
        size_t lang_dir_off   = lang_dirs_base + i * 24u;
        size_t data_entry_off = data_entries_base + i * 16u;

        put32(rsrc, name_dir_off + 16u + i * 8u, (uint32_t)block_ids[i]);
        put32(rsrc, name_dir_off + 20u + i * 8u, 0x80000000u | (uint32_t)lang_dir_off);

        put16(rsrc, lang_dir_off + 14u, 1u);
        put32(rsrc, lang_dir_off + 16u, (uint32_t)lang_id);
        put32(rsrc, lang_dir_off + 20u, (uint32_t)data_entry_off);

        rsrc_pos = (rsrc_pos + 3u) & ~(size_t)3u;
        size_t blob_off = rsrc_pos;
        for (size_t s = 0; s < 16; s++) {
            const wchar_t *w = block_strs[i][s];
            size_t len = w ? wcslen(w) : 0u;
            if (rsrc_pos + 2u + len * 2u > sizeof(rsrc)) return 0;
            put16(rsrc, rsrc_pos, (uint16_t)len);
            rsrc_pos += 2u;
            for (size_t k = 0; k < len; k++) {
                put16(rsrc, rsrc_pos, (uint16_t)w[k]);
                rsrc_pos += 2u;
            }
        }
        size_t blob_len = rsrc_pos - blob_off;
        put32(rsrc, data_entry_off,      (uint32_t)(RSRC_RVA + blob_off));
        put32(rsrc, data_entry_off + 4u, (uint32_t)blob_len);
    }

    uint32_t rsrc_vsize    = (uint32_t)rsrc_pos;
    uint32_t rsrc_raw_size = (uint32_t)((rsrc_pos + 0x1FFu) & ~(size_t)0x1FFu);
    uint32_t size_of_image = RSRC_RVA + ((rsrc_vsize + 0xFFFu) & ~0xFFFu);
    size_t total_size      = (size_t)RSRC_RAW_OFF + (size_t)rsrc_raw_size;
    if (total_size > out_cap) return 0;

    memset(out, 0, total_size);
    out[0] = 'M';
    out[1] = 'Z';
    put32(out, 0x3Cu, 0x40u);
    out[0x40] = 'P';
    out[0x41] = 'E';

    uint16_t machine     = pe32_plus ? 0x8664u : 0x014Cu;
    uint16_t opt_size    = pe32_plus ? 240u    : 224u;
    uint16_t opt_magic   = pe32_plus ? 0x020Bu : 0x010Bu;
    size_t   num_rva_rel = pe32_plus ? 108u    : 92u;
    size_t   dd_rel      = pe32_plus ? 112u    : 96u;

    put16(out, 0x44u, machine);
    put16(out, 0x46u, 1u);
    put16(out, 0x54u, opt_size);
    put16(out, 0x56u, 0x2102u);

    size_t opt_off = 0x58u;
    put16(out, opt_off, opt_magic);
    put32(out, opt_off + 56u, size_of_image);
    put32(out, opt_off + 60u, RSRC_RAW_OFF);
    put32(out, opt_off + num_rva_rel, 16u);
    put32(out, opt_off + dd_rel + 16u, RSRC_RVA);
    put32(out, opt_off + dd_rel + 20u, rsrc_vsize);

    size_t sec_off = opt_off + opt_size;
    memcpy(out + sec_off, ".rsrc", 5);
    put32(out, sec_off + 8u,  rsrc_vsize);
    put32(out, sec_off + 12u, RSRC_RVA);
    put32(out, sec_off + 16u, rsrc_raw_size);
    put32(out, sec_off + 20u, RSRC_RAW_OFF);
    put32(out, sec_off + 36u, 0x40000040u);

    memcpy(out + RSRC_RAW_OFF, rsrc, rsrc_pos);
    return total_size;
}

static int write_exact_file(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

/* WH_CALLWNDPROC driver for genuine modal dialog inspection & button interaction. */
enum {
    ACT_CLICK_BUTTON = 0,
    ACT_CLOSE        = 1,
    ACT_CLOSE_THEN_CLICK = 2,
    ACT_COMMAND_ID   = 3
};

static volatile BOOL g_hook_armed         = FALSE;
static volatile BOOL g_hook_fired         = FALSE;
static int           g_hook_action        = ACT_CLICK_BUTTON;
static int           g_hook_button_id     = IDOK;
static HWND          g_hook_owner_check   = NULL;
static BOOL          g_cap_owner_disabled = FALSE;
static BOOL          g_cap_has_icon       = FALSE;
static int           g_cap_focus_id       = 0;
static WCHAR         g_cap_title[256];
static WCHAR         g_cap_body[1024];

static void arm_hook(int action, int button_id, HWND owner_check) {
    g_hook_fired         = FALSE;
    g_hook_action        = action;
    g_hook_button_id     = button_id;
    g_hook_owner_check   = owner_check;
    g_cap_owner_disabled = FALSE;
    g_cap_has_icon       = FALSE;
    g_cap_focus_id       = 0;
    g_cap_title[0]       = 0;
    g_cap_body[0]        = 0;
    g_hook_armed         = TRUE;
}

static LRESULT CALLBACK guest_callwndproc_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_hook_armed && !g_hook_fired) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            HWND htxt = g_GetDlgItem(hdlg, G_IDTEXT);
            if (htxt != NULL) {
                g_hook_fired = TRUE;
                g_GetWindowTextW(hdlg, g_cap_title, 255);
                g_GetWindowTextW(htxt, g_cap_body, 1023);
                g_cap_has_icon = (g_GetDlgItem(hdlg, G_IDICON) != NULL);
                HWND hfocus = g_GetFocus();
                g_cap_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;
                if (g_hook_owner_check != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_hook_owner_check);
                }

                if (g_hook_action == ACT_CLICK_BUTTON) {
                    HWND hbtn = g_GetDlgItem(hdlg, g_hook_button_id);
                    if (hbtn != NULL) {
                        g_PostMessageW(hbtn, G_BM_CLICK, 0, 0);
                    }
                } else if (g_hook_action == ACT_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (g_hook_action == ACT_CLOSE_THEN_CLICK) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                    HWND hbtn = g_GetDlgItem(hdlg, g_hook_button_id);
                    if (hbtn != NULL) {
                        g_PostMessageW(hbtn, G_BM_CLICK, 0, 0);
                    }
                } else if (g_hook_action == ACT_COMMAND_ID) {
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)g_hook_button_id, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE ws  = LoadLibraryW(L"windows.storage.dll");
    CHECK(k32 != NULL && u32 != NULL && ws != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(ws));

    GET(ws, fn_SHSysErrorMessageBox, SHSysErrorMessageBox);

    /* Named-only in Wine 12 windows.storage.spec; must not alias retail ordinal #527. */
    FARPROC ord527 = GetProcAddress(ws, MAKEINTRESOURCEA(527));
    CHECK((void *)ord527 != (void *)pSHSysErrorMessageBox);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);

    g_CallNextHookEx  = pCallNextHookEx;
    g_GetDlgItem      = pGetDlgItem;
    g_GetDlgCtrlID    = pGetDlgCtrlID;
    g_GetWindowTextW  = pGetWindowTextW;
    g_GetFocus        = pGetFocus;
    g_PostMessageW    = pPostMessageW;
    g_IsWindowEnabled = pIsWindowEnabled;

    /* Prepare guest %SystemRoot%\System32\en-US\shell32.dll.mui and flat fallback, backing up existing files. */
    WCHAR sys_dir[MAX_PATH] = {0};
    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    CHECK(sys_len > 0 && sys_len < MAX_PATH - 64);
    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(sys_dir, NULL);

    WCHAR en_dir[MAX_PATH]   = {0};
    WCHAR en_mui[MAX_PATH]   = {0};
    WCHAR en_bak[MAX_PATH]   = {0};
    WCHAR flat_mui[MAX_PATH] = {0};
    WCHAR flat_bak[MAX_PATH] = {0};
    swprintf(en_dir,   MAX_PATH, L"%ls\\en-US", sys_dir);
    swprintf(en_mui,   MAX_PATH, L"%ls\\en-US\\shell32.dll.mui", sys_dir);
    swprintf(en_bak,   MAX_PATH, L"%ls\\en-US\\shell32.dll.mui.confirm213_bak", sys_dir);
    swprintf(flat_mui, MAX_PATH, L"%ls\\shell32.dll.mui", sys_dir);
    swprintf(flat_bak, MAX_PATH, L"%ls\\shell32.dll.mui.confirm213_bak", sys_dir);
    CreateDirectoryW(en_dir, NULL);

    BOOL had_en   = (GetFileAttributesW(en_mui) != INVALID_FILE_ATTRIBUTES);
    BOOL had_flat = (GetFileAttributesW(flat_mui) != INVALID_FILE_ATTRIBUTES);
    if (had_en) {
        DeleteFileW(en_bak);
        CHECK(MoveFileW(en_mui, en_bak));
    }
    if (had_flat) {
        DeleteFileW(flat_bak);
        CHECK(MoveFileW(flat_mui, flat_bak));
    }

    /* --------------------------------------------------------------------- */
    /* 1. Negative, missing/corrupt MUI, headless-refusal & guard cases      */
    /* --------------------------------------------------------------------- */
    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_RESOURCE_NAME_NOT_FOUND);

    /* Unknown error when 0x1084 cannot be loaded -> IDCANCEL (2), matching retail 0x180568cbd. */
    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, 0x12345678u, NULL, G_MB_OK) == IDCANCEL);

    /* Non-PE garbage rejected cleanly. */
    const BYTE garbage[] = "not a PE resource mui";
    CHECK(write_exact_file(en_mui, garbage, (DWORD)sizeof(garbage)));
    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_RESOURCE_NAME_NOT_FOUND);

    const ResStr pe64_entries[] = {
        { 0x1084u, L"Unknown shell error %u %%" },
        { 0x1086u, L"Cannot access %2: %1" },
        { 0x1087u, L"Operation failed: %1" },
        { 0x2218u, L"Custom template [%1] for [%2!s!]" },
        { 0x80C4u, L"Resource Title" },
        { 0x2220u, L"Hostile %3 insert" },
    };

    static BYTE pe_buf[32768];
    size_t pe64_len = build_synthetic_mui_pe(
        1, 0x0409u, pe64_entries, sizeof(pe64_entries) / sizeof(pe64_entries[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe64_len > 0x240u);

    /* Truncated PE rejected cleanly. */
    CHECK(write_exact_file(en_mui, pe_buf, 0x220u));
    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_RESOURCE_NAME_NOT_FOUND);

    /* Language-neutral PE without RT_STRING (root type patched to 16) rejected cleanly. */
    put32(pe_buf, 0x200u + 16u, 16u);
    CHECK(write_exact_file(en_mui, pe_buf, (DWORD)pe64_len));
    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_RESOURCE_NAME_NOT_FOUND);
    put32(pe_buf, 0x200u + 16u, 6u);

    /* Stage valid PE32+ shell32.dll.mui fixture. */
    CHECK(write_exact_file(en_mui, pe_buf, (DWORD)pe64_len));

    /* Headless without any guest hook MUST refuse even MB_OK (zero headless acceptance). */
    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_YESNO) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* Invalid owner, invalid/unsupported flags, missing template, hostile %3. */
    CHECK(pSHSysErrorMessageBox((HWND)(uintptr_t)0xDEADBEEFu, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, 7u) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_FLAGS);

    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_SYSTEMMODAL | G_MB_TASKMODAL) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_FLAGS);

    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_HELP) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_USERICON) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x2299u, ERROR_ACCESS_DENIED, NULL, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_RESOURCE_NAME_NOT_FOUND);

    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x2220u, ERROR_ACCESS_DENIED, NULL, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 0x4000 PAGE_NOACCESS guard boundaries for pszTitle and pszParam. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(pSHSysErrorMessageBox(NULL, (LPCWSTR)(void *)guard, 0x1086u, ERROR_ACCESS_DENIED, NULL, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, (LPCWSTR)(void *)guard, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    WCHAR *unterm = (WCHAR *)(void *)(guard - 6);
    unterm[0] = L'A';
    unterm[1] = L'B';
    unterm[2] = L'C';
    CHECK(pSHSysErrorMessageBox(NULL, NULL, 0x1086u, ERROR_ACCESS_DENIED, unterm, G_MB_OK) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    /* --------------------------------------------------------------------- */
    /* 2. Positive interactive tests via real guest modal dialog interaction */
    /* --------------------------------------------------------------------- */
    HWND owner = pCreateWindowExW(
        0, L"Static", L"Owner Caption", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_callwndproc_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. 0x1086 with non-matching pszParam + explicit title + MB_OKCANCEL|MB_ICONERROR -> Cancel. */
    arm_hook(ACT_CLICK_BUTTON, IDCANCEL, owner);
    int r = pSHSysErrorMessageBox(
        owner, L"Explicit Title", 0x1086u, ERROR_ACCESS_DENIED, L"C:\\secret.dat",
        G_MB_OKCANCEL | G_MB_ICONERROR
    );
    g_hook_armed = FALSE;
    CHECK(r == IDCANCEL);
    CHECK(g_hook_fired && g_cap_has_icon && g_cap_owner_disabled);
    CHECK(pIsWindowEnabled(owner));
    CHECK(wcscmp(g_cap_title, L"Explicit Title") == 0);
    CHECK(wcsncmp(g_cap_body, L"Cannot access C:\\secret.dat: Access is denied.", 46) == 0);

    /* 2b. 0x1086 -> 0x1087 when pszParam == NULL; NULL title falls back to owner window text. */
    arm_hook(ACT_CLICK_BUTTON, IDOK, owner);
    r = pSHSysErrorMessageBox(owner, NULL, 0x1086u, ERROR_FILE_NOT_FOUND, NULL, G_MB_OK);
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Owner Caption") == 0);
    CHECK(wcsncmp(g_cap_body, L"Operation failed: The system cannot find the file specified.", 60) == 0);

    /* 2c. 0x1086 -> 0x1087 when pszParam is already in szErr ("denied"); MAKEINTRESOURCEW(0x80c4) title;
     *     WM_CLOSE on MB_OK normalizes to IDOK per retail ShellMessageBoxW (0x18000feaf). */
    arm_hook(ACT_CLOSE, 0, owner);
    r = pSHSysErrorMessageBox(
        owner, MAKEINTRESOURCEW(0x80C4u), 0x1086u, ERROR_ACCESS_DENIED, L"denied", G_MB_OK
    );
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Resource Title") == 0);
    CHECK(wcsncmp(g_cap_body, L"Operation failed: Access is denied.", 35) == 0);

    /* 2d. 0x1086 NOT replaced when pszParam == L"" (StrStrW returns NULL for empty needle). */
    arm_hook(ACT_CLICK_BUTTON, IDOK, owner);
    r = pSHSysErrorMessageBox(
        owner, MAKEINTRESOURCEW(0x80C4u), 0x1086u, ERROR_ACCESS_DENIED, L"", G_MB_OK
    );
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(wcsncmp(g_cap_body, L"Cannot access : Access is denied.", 33) == 0);

    /* 2e. High bits in idTemplate (0x00011086) skip 0x1086->0x1087 before movzx ebx, bx truncation. */
    arm_hook(ACT_CLICK_BUTTON, IDOK, owner);
    r = pSHSysErrorMessageBox(
        owner, MAKEINTRESOURCEW(0x80C4u), 0x00011086u, ERROR_ACCESS_DENIED, NULL, G_MB_OK
    );
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(wcsncmp(g_cap_body, L"Cannot access : Access is denied.", 33) == 0);

    /* 2f. Unknown error -> _LoadErrMsg(0x1084); missing MAKEINTRESOURCEW title -> owner caption;
     *     MB_YESNO | MB_DEFBUTTON2 focuses IDNO and ignores WM_CLOSE until IDNO is clicked. */
    arm_hook(ACT_CLOSE_THEN_CLICK, IDNO, owner);
    r = pSHSysErrorMessageBox(
        owner, MAKEINTRESOURCEW(0x9999u), 0x2218u, 9999u, L"C:\\secret.dat",
        G_MB_YESNO | G_MB_DEFBUTTON2
    );
    g_hook_armed = FALSE;
    CHECK(r == IDNO && g_hook_fired);
    CHECK(g_cap_focus_id == IDNO);
    CHECK(wcscmp(g_cap_title, L"Owner Caption") == 0);
    CHECK(wcscmp(g_cap_body, L"Custom template [Unknown shell error 9999 %] for [C:\\secret.dat]") == 0);

    /* 2g. MB_ABORTRETRYIGNORE, MB_RETRYCANCEL, MB_CANCELTRYCONTINUE button sets + MB_TASKMODAL. */
    arm_hook(ACT_CLICK_BUTTON, IDRETRY, owner);
    r = pSHSysErrorMessageBox(NULL, NULL, 0x1087u, ERROR_ACCESS_DENIED, NULL, G_MB_ABORTRETRYIGNORE | G_MB_TASKMODAL);
    g_hook_armed = FALSE;
    CHECK(r == IDRETRY && g_hook_fired && g_cap_owner_disabled);
    CHECK(pIsWindowEnabled(owner));
    CHECK(g_cap_title[0] == 0);

    arm_hook(ACT_CLOSE, 0, NULL);
    r = pSHSysErrorMessageBox(NULL, NULL, 0x1087u, ERROR_ACCESS_DENIED, NULL, G_MB_RETRYCANCEL);
    g_hook_armed = FALSE;
    CHECK(r == IDCANCEL && g_hook_fired);

    arm_hook(ACT_CLICK_BUTTON, IDCONTINUE, NULL);
    r = pSHSysErrorMessageBox(NULL, NULL, 0x1087u, ERROR_ACCESS_DENIED, NULL, G_MB_CANCELTRYCONTINUE);
    g_hook_armed = FALSE;
    CHECK(r == IDCONTINUE && g_hook_fired);

    /* 2h. Unaligned (+1 byte offset) pszTitle & pszParam + WM_COMMAND(IDCANCEL) on MB_OK -> IDOK. */
    BYTE raw_title[40];
    BYTE raw_param[40];
    memset(raw_title, 0xAA, sizeof(raw_title));
    memset(raw_param, 0xBB, sizeof(raw_param));
    memcpy(raw_title + 1, L"OddTitle", (wcslen(L"OddTitle") + 1u) * sizeof(WCHAR));
    memcpy(raw_param + 1, L"OddParam", (wcslen(L"OddParam") + 1u) * sizeof(WCHAR));
    arm_hook(ACT_COMMAND_ID, IDCANCEL, NULL);
    r = pSHSysErrorMessageBox(
        NULL,
        (LPCWSTR)(void *)(raw_title + 1),
        0x1086u,
        ERROR_ACCESS_DENIED,
        (LPCWSTR)(void *)(raw_param + 1),
        G_MB_OK
    );
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(raw_title[0] == 0xAA && raw_param[0] == 0xBB);
    CHECK(wcscmp(g_cap_title, L"OddTitle") == 0);
    CHECK(wcsncmp(g_cap_body, L"Cannot access OddParam: Access is denied.", 41) == 0);

    /* 2i. Exact-fit NUL-terminated pszTitle & pszParam ending right at PAGE_NOACCESS guard. */
    WCHAR *exact_title = (WCHAR *)(void *)(guard - 8);
    exact_title[0] = L'C';
    exact_title[1] = L'a';
    exact_title[2] = L'p';
    exact_title[3] = 0;
    WCHAR *exact_param = (WCHAR *)(void *)(guard - 16);
    exact_param[0] = L'A';
    exact_param[1] = L'r';
    exact_param[2] = L'g';
    exact_param[3] = 0;
    arm_hook(ACT_CLICK_BUTTON, IDOK, NULL);
    r = pSHSysErrorMessageBox(NULL, exact_title, 0x1086u, ERROR_ACCESS_DENIED, exact_param, G_MB_OK);
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Cap") == 0);
    CHECK(wcsncmp(g_cap_body, L"Cannot access Arg: Access is denied.", 36) == 0);

    /* --------------------------------------------------------------------- */
    /* 3. PE32 (0x10B) flat shell32.dll.mui fallback when en-US is absent    */
    /* --------------------------------------------------------------------- */
    DeleteFileW(en_mui);
    const ResStr pe32_entries[] = {
        { 0x1087u, L"PE32Flat: %1" },
    };
    size_t pe32_len = build_synthetic_mui_pe(
        0, 0x0000u, pe32_entries, sizeof(pe32_entries) / sizeof(pe32_entries[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe32_len > 0);
    CHECK(write_exact_file(flat_mui, pe_buf, (DWORD)pe32_len));

    arm_hook(ACT_CLICK_BUTTON, IDOK, NULL);
    r = pSHSysErrorMessageBox(NULL, NULL, 0x1087u, ERROR_ACCESS_DENIED, NULL, G_MB_OK);
    g_hook_armed = FALSE;
    CHECK(r == IDOK && g_hook_fired);
    CHECK(wcsncmp(g_cap_body, L"PE32Flat: Access is denied.", 27) == 0);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    /* Clean up or restore staged MUI fixtures. */
    DeleteFileW(en_mui);
    DeleteFileW(flat_mui);
    if (had_en)   CHECK(MoveFileW(en_bak, en_mui));
    if (had_flat) CHECK(MoveFileW(flat_bak, flat_mui));

    CHECK(FreeLibrary(ws));
    CHECK(FreeLibrary(u32));
    puts("PASS zero_confirm213");
    return 0;
}
