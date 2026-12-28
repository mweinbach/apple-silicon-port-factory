// Dynamic Win64 guest checks for verified historical shlwapi.dll ordinal-only exports:
//   #274 RegisterGlobalHotkeyW
//   #275 RegisterGlobalHotkeyA
//   #290 SHMirrorIcon
//   #385 SHLoadRawAccelerators
//   #386 SHQueryRawAccelerator
//   #387 SHQueryRawAcceleratorMsg
//
// Historical ABI verified against Microsoft retail shlwapi.dll 6.0.2900.5512
// (XP SP3), 6.0.3790.3959 (Server 2003 SP2), and 6.0.6002.18005 (Vista SP2),
// plus Win11 x64 ieframe.dll (DoRegisterGlobalHotkey, MirrorIcon -> comctl32!#414).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif

#ifndef LOAD_LIBRARY_AS_DATAFILE
#define LOAD_LIBRARY_AS_DATAFILE 0x00000002u
#endif

#define WMTRAY_REGISTERHOTKEY   0x04E9u
#define WMTRAY_UNREGISTERHOTKEY 0x04EAu

typedef BOOL   (WINAPI *reg_hotkey_w_fn)(WORD, WORD, LPCWSTR);
typedef BOOL   (WINAPI *reg_hotkey_a_fn)(WORD, WORD, LPCSTR);
typedef BOOL   (WINAPI *sh_mirror_icon_fn)(HICON *, HICON *);
typedef HANDLE (WINAPI *sh_load_raw_accel_fn)(HINSTANCE, LPCSTR);
typedef BOOL   (WINAPI *sh_query_raw_accel_fn)(LPCVOID, BYTE, BYTE, WPARAM, PUINT);
typedef BOOL   (WINAPI *sh_query_raw_accel_msg_fn)(LPCVOID, const MSG *, PUINT);

typedef ATOM    (WINAPI *reg_class_w_fn)(const WNDCLASSW *);
typedef BOOL    (WINAPI *unreg_class_w_fn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *create_win_ex_w_fn)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *destroy_win_fn)(HWND);
typedef LRESULT (WINAPI *def_wndproc_w_fn)(HWND, UINT, WPARAM, LPARAM);
typedef HICON   (WINAPI *create_icon_res_ex_fn)(PBYTE, DWORD, BOOL, DWORD, int, int, UINT);
typedef BOOL    (WINAPI *destroy_icon_fn)(HICON);
typedef BOOL    (WINAPI *get_icon_info_fn)(HICON, PICONINFO);
typedef BOOL    (WINAPI *get_kb_state_fn)(PBYTE);
typedef BOOL    (WINAPI *set_kb_state_fn)(PBYTE);

typedef HDC     (WINAPI *create_compat_dc_fn)(HDC);
typedef BOOL    (WINAPI *delete_dc_fn)(HDC);
typedef BOOL    (WINAPI *delete_obj_fn)(HGDIOBJ);
typedef int     (WINAPI *get_dibits_fn)(HDC, HBITMAP, UINT, UINT, LPVOID, LPBITMAPINFO, UINT);

typedef HANDLE  (WINAPI *begin_res_fn)(LPCWSTR, BOOL);
typedef BOOL    (WINAPI *update_res_fn)(HANDLE, LPCWSTR, LPCWSTR, WORD, LPVOID, DWORD);
typedef BOOL    (WINAPI *end_res_fn)(HANDLE, BOOL);

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name)

#define SLOT(type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(ord)); \
    CHECK(var && !GetProcAddress(shlwapi, hidden) && !GetProcAddress(shlwapi, "#" #ord))

static def_wndproc_w_fn g_def_wndproc_w = NULL;

typedef struct {
    UINT   msg;
    WPARAM wp;
    ATOM   atom;
    WCHAR  text[128];
} TrayEvent;

static TrayEvent g_events[16];
static int g_event_count = 0;

static void wr16(BYTE *p, size_t off, WORD v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr32(BYTE *p, size_t off, DWORD v) {
    memcpy(p + off, &v, sizeof(v));
}

static WORD rd16(const BYTE *p, size_t off) {
    WORD v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static DWORD rd32(const BYTE *p, size_t off) {
    DWORD v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static LRESULT CALLBACK tray_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WMTRAY_UNREGISTERHOTKEY || msg == WMTRAY_REGISTERHOTKEY) {
        if (g_event_count < (int)(sizeof(g_events) / sizeof(g_events[0]))) {
            TrayEvent *ev = &g_events[g_event_count++];
            memset(ev, 0, sizeof(*ev));
            ev->msg = msg;
            ev->wp = wp;
            if (msg == WMTRAY_REGISTERHOTKEY) {
                ev->atom = (ATOM)(lp & 0xFFFFu);
                if (ev->atom != 0) {
                    GlobalGetAtomNameW(ev->atom, ev->text, (int)(sizeof(ev->text) / sizeof(ev->text[0])));
                }
            }
        }
        return 1;
    }
    return g_def_wndproc_w(hwnd, msg, wp, lp);
}

static void build_icon_dib_32(BYTE *dib, DWORD w, DWORD h, const BYTE fill[4]) {
    DWORD mask_stride = ((w + 31u) / 32u) * 4u;
    DWORD color_bytes = w * h * 4u;
    DWORD total = 40u + color_bytes + mask_stride * h;
    memset(dib, 0, total);
    wr32(dib, 0, 40u);
    wr32(dib, 4, w);
    wr32(dib, 8, h * 2u);
    wr16(dib, 12, 1u);
    wr16(dib, 14, 32u);
    for (DWORD i = 0; i < w * h; ++i) {
        memcpy(dib + 40u + i * 4u, fill, 4);
    }
}

static int read_icon_bgra(
    get_icon_info_fn p_GetIconInfo,
    create_compat_dc_fn p_CreateCompatibleDC,
    delete_dc_fn p_DeleteDC,
    delete_obj_fn p_DeleteObject,
    get_dibits_fn p_GetDIBits,
    HICON hicon,
    DWORD w,
    DWORD h,
    BYTE *pixels
) {
    ICONINFO ii;
    memset(&ii, 0, sizeof(ii));
    CHECK(p_GetIconInfo(hicon, &ii) == TRUE);
    CHECK(ii.hbmColor != NULL);

    HDC dc = p_CreateCompatibleDC(NULL);
    CHECK(dc != NULL);

    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = (LONG)w;
    bmi.bmiHeader.biHeight = -(LONG)h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    CHECK(p_GetDIBits(dc, ii.hbmColor, 0, h, pixels, &bmi, DIB_RGB_COLORS) == (int)h);
    CHECK(p_DeleteDC(dc) == TRUE);
    if (ii.hbmMask) {
        CHECK(p_DeleteObject(ii.hbmMask) == TRUE);
    }
    if (ii.hbmColor) {
        CHECK(p_DeleteObject(ii.hbmColor) == TRUE);
    }
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE gdi32 = LoadLibraryW(L"gdi32.dll");
    CHECK(k32 && shlwapi && user32 && gdi32);
    CHECK(is_port_builtin(k32) && is_port_builtin(shlwapi) &&
          is_port_builtin(user32) && is_port_builtin(gdi32));

    // Verify ordinal-only visibility for all six historical SHLWAPI slots.
    SLOT(reg_hotkey_w_fn, p_reg_hotkey_w, 274, "RegisterGlobalHotkeyW");
    SLOT(reg_hotkey_a_fn, p_reg_hotkey_a, 275, "RegisterGlobalHotkeyA");
    SLOT(sh_mirror_icon_fn, p_sh_mirror_icon, 290, "SHMirrorIcon");
    SLOT(sh_load_raw_accel_fn, p_sh_load_raw_accel, 385, "SHLoadRawAccelerators");
    SLOT(sh_query_raw_accel_fn, p_sh_query_raw_accel, 386, "SHQueryRawAccelerator");
    SLOT(sh_query_raw_accel_msg_fn, p_sh_query_raw_accel_msg, 387, "SHQueryRawAcceleratorMsg");

    BIND(user32, RegisterClassW, reg_class_w_fn);
    BIND(user32, UnregisterClassW, unreg_class_w_fn);
    BIND(user32, CreateWindowExW, create_win_ex_w_fn);
    BIND(user32, DestroyWindow, destroy_win_fn);
    BIND(user32, DefWindowProcW, def_wndproc_w_fn);
    BIND(user32, CreateIconFromResourceEx, create_icon_res_ex_fn);
    BIND(user32, DestroyIcon, destroy_icon_fn);
    BIND(user32, GetIconInfo, get_icon_info_fn);
    BIND(user32, GetKeyboardState, get_kb_state_fn);
    BIND(user32, SetKeyboardState, set_kb_state_fn);
    g_def_wndproc_w = p_DefWindowProcW;

    BIND(gdi32, CreateCompatibleDC, create_compat_dc_fn);
    BIND(gdi32, DeleteDC, delete_dc_fn);
    BIND(gdi32, DeleteObject, delete_obj_fn);
    BIND(gdi32, GetDIBits, get_dibits_fn);

    BIND(k32, BeginUpdateResourceW, begin_res_fn);
    BIND(k32, UpdateResourceW, update_res_fn);
    BIND(k32, EndUpdateResourceW, end_res_fn);

    // -----------------------------------------------------------------------
    // 1. #274 RegisterGlobalHotkeyW & #275 RegisterGlobalHotkeyA
    // -----------------------------------------------------------------------
    CHECK(p_reg_hotkey_w(0x0641u, 0x0642u, L"C:\\Hot71\\Wide.lnk") == FALSE);
    CHECK(p_reg_hotkey_a(0x0641u, 0x0642u, "C:\\Hot71\\Ansi.lnk") == FALSE);
    CHECK(p_reg_hotkey_w(0x0641u, 0x0642u, (LPCWSTR)(uintptr_t)-1) == FALSE);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSW cls;
    memset(&cls, 0, sizeof(cls));
    cls.lpfnWndProc = tray_wndproc;
    cls.hInstance = hinst;
    cls.lpszClassName = L"Shell_TrayWnd";
    CHECK(p_RegisterClassW(&cls) != 0);

    HWND tray = p_CreateWindowExW(
        0, L"Shell_TrayWnd", NULL, WS_POPUP, 0, 0, 16, 16, NULL, NULL, hinst, NULL);
    CHECK(tray != NULL);

    // Odd-aligned UTF-16 path for #274.
    const WCHAR wide_lnk[] = L"C:\\Hot71\\Wide.lnk";
    BYTE raw_wide[1 + sizeof(wide_lnk) + 1];
    memset(raw_wide, 0xAA, sizeof(raw_wide));
    memcpy(raw_wide + 1, wide_lnk, sizeof(wide_lnk));
    CHECK(p_reg_hotkey_w(0x0641u, 0x0642u, (LPCWSTR)(const void *)(raw_wide + 1)) == TRUE);
    CHECK(raw_wide[0] == 0xAA && raw_wide[sizeof(raw_wide) - 1] == 0xAA);

    // ANSI path for #275.
    CHECK(p_reg_hotkey_a(0x0642u, 0x0643u, "C:\\Hot71\\Ansi.lnk") == TRUE);

    // Unregister-only ignores unmapped path; 0/0 and NULL path skip WMTRAY_REGISTERHOTKEY.
    CHECK(p_reg_hotkey_w(0x0643u, 0u, (LPCWSTR)(uintptr_t)-1) == TRUE);
    CHECK(p_reg_hotkey_a(0u, 0u, NULL) == TRUE);
    CHECK(p_reg_hotkey_w(0u, 0x0644u, NULL) == TRUE);

    // Inaccessible non-null path with non-zero new_hotkey fails cleanly before sending messages.
    SetLastError(0);
    CHECK(p_reg_hotkey_w(0x0644u, 0x0645u, (LPCWSTR)(uintptr_t)-1) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    CHECK(g_event_count == 5);
    CHECK(g_events[0].msg == WMTRAY_UNREGISTERHOTKEY && g_events[0].wp == 0x0641u);
    CHECK(g_events[1].msg == WMTRAY_REGISTERHOTKEY && g_events[1].wp == 0x0642u &&
          g_events[1].atom != 0 && wcscmp(g_events[1].text, wide_lnk) == 0);
    WCHAR atom_probe[32];
    CHECK(GlobalGetAtomNameW(g_events[1].atom, atom_probe, 32) == 0);

    CHECK(g_events[2].msg == WMTRAY_UNREGISTERHOTKEY && g_events[2].wp == 0x0642u);
    CHECK(g_events[3].msg == WMTRAY_REGISTERHOTKEY && g_events[3].wp == 0x0643u &&
          g_events[3].atom != 0 && wcscmp(g_events[3].text, L"C:\\Hot71\\Ansi.lnk") == 0);
    CHECK(GlobalGetAtomNameW(g_events[3].atom, atom_probe, 32) == 0);

    CHECK(g_events[4].msg == WMTRAY_UNREGISTERHOTKEY && g_events[4].wp == 0x0643u);

    CHECK(p_DestroyWindow(tray) == TRUE);
    CHECK(p_UnregisterClassW(L"Shell_TrayWnd", hinst) == TRUE);
    CHECK(p_reg_hotkey_w(0u, 0x0646u, wide_lnk) == FALSE);

    // -----------------------------------------------------------------------
    // 2. #290 SHMirrorIcon
    // -----------------------------------------------------------------------
    BYTE dib1[40 + 8 * 2 * 4 + 4 * 2];
    BYTE dib2[40 + 8 * 2 * 4 + 4 * 2];
    const BYTE fill1[4] = { 10, 20, 30, 255 };
    const BYTE fill2[4] = { 40, 50, 60, 255 };
    build_icon_dib_32(dib1, 8, 2, fill1);
    build_icon_dib_32(dib2, 8, 2, fill2);
    // Mark left-edge pixels (bottom-up rows 0 and 1).
    const BYTE px_a[4] = { 1, 2, 3, 255 };
    const BYTE px_b[4] = { 4, 5, 6, 255 };
    const BYTE px_c[4] = { 7, 8, 9, 255 };
    memcpy(dib1 + 40, px_a, 4);
    memcpy(dib1 + 40 + 8 * 4, px_b, 4);
    memcpy(dib2 + 40 + 8 * 4, px_c, 4);

    HICON hicon1 = p_CreateIconFromResourceEx(dib1, (DWORD)sizeof(dib1), TRUE, 0x30000u, 8, 2, 0);
    HICON hicon2 = p_CreateIconFromResourceEx(dib2, (DWORD)sizeof(dib2), TRUE, 0x30000u, 8, 2, 0);
    CHECK(hicon1 != NULL && hicon2 != NULL);

    BYTE before1[8 * 2 * 4];
    BYTE after1[8 * 2 * 4];
    BYTE after2[8 * 2 * 4];
    CHECK(read_icon_bgra(p_GetIconInfo, p_CreateCompatibleDC, p_DeleteDC, p_DeleteObject, p_GetDIBits,
                         hicon1, 8, 2, before1) == 0);
    CHECK(memcmp(before1, px_b, 4) == 0);
    CHECK(memcmp(before1 + 8 * 4, px_a, 4) == 0);

    // Odd-aligned HICON slot with guard bytes.
    BYTE slot_raw[1 + sizeof(HICON) + 1];
    memset(slot_raw, 0x5A, sizeof(slot_raw));
    memcpy(slot_raw + 1, &hicon1, sizeof(HICON));
    HICON *slot1 = (HICON *)(void *)(slot_raw + 1);

    // Negative / atomic failure checks.
    HICON bad_icon = (HICON)(uintptr_t)-1;
    CHECK(p_sh_mirror_icon(NULL, NULL) == FALSE);
    CHECK(p_sh_mirror_icon(slot1, &bad_icon) == FALSE);
    CHECK(p_sh_mirror_icon(slot1, (HICON *)(void *)(slot_raw + 2)) == FALSE);
    CHECK(p_sh_mirror_icon((HICON *)(uintptr_t)-1, NULL) == FALSE);

    // Single unaligned slot mirror.
    CHECK(p_sh_mirror_icon(slot1, NULL) == TRUE);
    CHECK(slot_raw[0] == 0x5A && slot_raw[sizeof(slot_raw) - 1] == 0x5A);
    memcpy(&hicon1, slot1, sizeof(HICON));
    CHECK(read_icon_bgra(p_GetIconInfo, p_CreateCompatibleDC, p_DeleteDC, p_DeleteObject, p_GetDIBits,
                         hicon1, 8, 2, after1) == 0);
    CHECK(memcmp(after1 + 7 * 4, px_b, 4) == 0);
    CHECK(memcmp(after1 + 15 * 4, px_a, 4) == 0);

    // Aliased (slot1, slot1) mirrors once and restores original orientation.
    CHECK(p_sh_mirror_icon(slot1, slot1) == TRUE);
    memcpy(&hicon1, slot1, sizeof(HICON));
    CHECK(read_icon_bgra(p_GetIconInfo, p_CreateCompatibleDC, p_DeleteDC, p_DeleteObject, p_GetDIBits,
                         hicon1, 8, 2, after1) == 0);
    CHECK(memcmp(after1, before1, sizeof(before1)) == 0);

    // Dual mirror of two distinct icons simultaneously.
    CHECK(p_sh_mirror_icon(slot1, &hicon2) == TRUE);
    memcpy(&hicon1, slot1, sizeof(HICON));
    CHECK(read_icon_bgra(p_GetIconInfo, p_CreateCompatibleDC, p_DeleteDC, p_DeleteObject, p_GetDIBits,
                         hicon1, 8, 2, after1) == 0);
    CHECK(read_icon_bgra(p_GetIconInfo, p_CreateCompatibleDC, p_DeleteDC, p_DeleteObject, p_GetDIBits,
                         hicon2, 8, 2, after2) == 0);
    CHECK(memcmp(after1 + 7 * 4, px_b, 4) == 0);
    CHECK(memcmp(after2 + 7 * 4, px_c, 4) == 0);

    CHECK(p_DestroyIcon(hicon1) == TRUE);
    CHECK(p_DestroyIcon(hicon2) == TRUE);

    // -----------------------------------------------------------------------
    // 3. #385 SHLoadRawAccelerators, #386 SHQueryRawAccelerator, #387 SHQueryRawAcceleratorMsg
    // -----------------------------------------------------------------------
    WCHAR temp_dir[MAX_PATH], pe_path[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48 && GetTempFileNameW(temp_dir, L"h71", 0, pe_path));

    BYTE pe[1024];
    memset(pe, 0, sizeof(pe));
    pe[0] = 'M'; pe[1] = 'Z';
    wr32(pe, 60, 0x80u);
    BYTE *hdr = pe + 0x80;
    hdr[0] = 'P'; hdr[1] = 'E';
    wr16(hdr, 4, 0x8664u); wr16(hdr, 6, 1u);
    wr16(hdr, 20, 240u); wr16(hdr, 22, 0x2002u); wr16(hdr, 24, 0x020bu);
    wr32(hdr, 32, 512u); wr32(hdr, 56, 4096u); wr32(hdr, 60, 512u);
    wr32(hdr, 80, 8192u); wr32(hdr, 84, 512u); wr32(hdr, 132, 16u);
    BYTE *sec = hdr + 264;
    memcpy(sec, ".data", 5);
    wr32(sec, 8, 512u); wr32(sec, 12, 4096u);
    wr32(sec, 16, 512u); wr32(sec, 20, 512u); wr32(sec, 36, 0x40000040u);

    HANDLE fh = CreateFileW(pe_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD written = 0;
    CHECK(fh != INVALID_HANDLE_VALUE && WriteFile(fh, pe, sizeof(pe), &written, NULL) &&
          written == sizeof(pe) && CloseHandle(fh));

    // 5 PE_ACCEL entries (8 bytes each; 0x80 FEND on last entry).
    BYTE accel_res[5 * 8];
    memset(accel_res, 0, sizeof(accel_res));
    wr16(accel_res,  0, (WORD)(FVIRTKEY | FCONTROL)); wr16(accel_res,  2, 'A'); wr16(accel_res,  4, 101u);
    wr16(accel_res,  8, (WORD)(FVIRTKEY | FSHIFT));   wr16(accel_res, 10, 'B'); wr16(accel_res, 12, 102u);
    wr16(accel_res, 16, (WORD)(FVIRTKEY | FALT));     wr16(accel_res, 18, 'C'); wr16(accel_res, 20, 103u);
    wr16(accel_res, 24, (WORD)(FVIRTKEY));            wr16(accel_res, 26, VK_RETURN); wr16(accel_res, 28, 104u);
    wr16(accel_res, 32, 0x0080u);                     wr16(accel_res, 34, 'z'); wr16(accel_res, 36, 105u);

    HANDLE upd = p_BeginUpdateResourceW(pe_path, TRUE);
    CHECK(upd != NULL);
    CHECK(p_UpdateResourceW(upd, MAKEINTRESOURCEW(9), MAKEINTRESOURCEW(17), 0x0409u,
                            accel_res, (DWORD)sizeof(accel_res)) == TRUE);
    CHECK(p_UpdateResourceW(upd, MAKEINTRESOURCEW(9), L"RAWACC", 0x0409u,
                            accel_res, (DWORD)sizeof(accel_res)) == TRUE);
    CHECK(p_EndUpdateResourceW(upd, FALSE) == TRUE);

    HMODULE rmod = LoadLibraryExW(pe_path, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(rmod != NULL);

    // Negative loads.
    SetLastError(0);
    CHECK(p_sh_load_raw_accel(rmod, (LPCSTR)(uintptr_t)-1) == NULL);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(p_sh_load_raw_accel(rmod, MAKEINTRESOURCEA(99)) == NULL);

    // Load by integer ID and ANSI name.
    HANDLE raw_id = p_sh_load_raw_accel(rmod, MAKEINTRESOURCEA(17));
    HANDLE raw_name = p_sh_load_raw_accel(rmod, "RAWACC");
    CHECK(raw_id != NULL && raw_name != NULL);

    const BYTE *tbl = (const BYTE *)raw_id;
    CHECK(rd32(tbl, 0) == 5u);
    CHECK(tbl[4 + 4 * 6] == 0u);
    CHECK(rd16(tbl, 4 + 4 * 6 + 2) == (WORD)'z');
    CHECK(rd16(tbl, 4 + 4 * 6 + 4) == 105u);

    // #386 SHQueryRawAccelerator: 5th Win64 stack argument puCmd (odd-aligned + guards).
    BYTE cmd_raw[1 + sizeof(UINT) + 1];
    memset(cmd_raw, 0x77, sizeof(cmd_raw));
    UINT *cmd_ptr = (UINT *)(void *)(cmd_raw + 1);
    wr32(cmd_raw, 1, 0xDEADBEEFu);

    CHECK(p_sh_query_raw_accel(tbl, (BYTE)(FVIRTKEY | FCONTROL), (BYTE)(FVIRTKEY | FCONTROL),
                               (WPARAM)'A', cmd_ptr) == TRUE);
    CHECK(rd32(cmd_raw, 1) == 101u);
    CHECK(cmd_raw[0] == 0x77 && cmd_raw[sizeof(cmd_raw) - 1] == 0x77);

    // Miss zeroes *puCmd.
    CHECK(p_sh_query_raw_accel(tbl, (BYTE)(FVIRTKEY | FALT), (BYTE)(FVIRTKEY | FALT),
                               (WPARAM)'A', cmd_ptr) == FALSE);
    CHECK(rd32(cmd_raw, 1) == 0u);

    // NULL puCmd still returns TRUE on match.
    CHECK(p_sh_query_raw_accel(tbl, (BYTE)FVIRTKEY, (BYTE)FVIRTKEY, (WPARAM)VK_RETURN, NULL) == TRUE);

    // Upper 32 bits non-zero in WPARAM must not falsely match 16-bit ACCEL.key.
    wr32(cmd_raw, 1, 0xCAFEBABEu);
    CHECK(p_sh_query_raw_accel(tbl, (BYTE)(FVIRTKEY | FCONTROL), (BYTE)(FVIRTKEY | FCONTROL),
                               (WPARAM)0x000100000041ULL, cmd_ptr) == FALSE);
    CHECK(rd32(cmd_raw, 1) == 0u);

    // Unaligned hand-built raw table on stack.
    BYTE manual[1 + 4 + 6 + 1];
    memset(manual, 0xEE, sizeof(manual));
    wr32(manual, 1, 1u);
    manual[5] = (BYTE)(FVIRTKEY | FALT);
    manual[6] = 0;
    wr16(manual, 7, (WORD)'Q');
    wr16(manual, 9, 777u);
    CHECK(p_sh_query_raw_accel(manual + 1, (BYTE)(FVIRTKEY | FALT), (BYTE)(FVIRTKEY | FALT),
                               (WPARAM)'Q', cmd_ptr) == TRUE);
    CHECK(rd32(cmd_raw, 1) == 777u);

    // Zero count, null table, and inaccessible puCmd.
    BYTE zero_tbl[4] = { 0, 0, 0, 0 };
    wr32(cmd_raw, 1, 0x1234u);
    CHECK(p_sh_query_raw_accel(zero_tbl, (BYTE)FVIRTKEY, (BYTE)FVIRTKEY, (WPARAM)VK_RETURN, cmd_ptr) == FALSE);
    CHECK(rd32(cmd_raw, 1) == 0u);
    CHECK(p_sh_query_raw_accel(NULL, (BYTE)FVIRTKEY, (BYTE)FVIRTKEY, (WPARAM)VK_RETURN, cmd_ptr) == FALSE);
    SetLastError(0);
    CHECK(p_sh_query_raw_accel(tbl, (BYTE)FVIRTKEY, (BYTE)FVIRTKEY, (WPARAM)VK_RETURN,
                               (PUINT)(uintptr_t)-1) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // #387 SHQueryRawAcceleratorMsg: odd-aligned MSG + modifier precedence.
    BYTE saved_kb[256], kb[256];
    CHECK(p_GetKeyboardState(saved_kb) == TRUE);
    memset(kb, 0, sizeof(kb));
    CHECK(p_SetKeyboardState(kb) == TRUE);

    BYTE msg_raw[1 + sizeof(MSG) + 1];
    memset(msg_raw, 0x33, sizeof(msg_raw));
    MSG msg;
    memset(&msg, 0, sizeof(msg));

    // WM_CHAR and WM_SYSKEYDOWN return FALSE and leave *puCmd untouched.
    wr32(cmd_raw, 1, 0x5555u);
    msg.message = WM_CHAR;
    msg.wParam = 'z';
    memcpy(msg_raw + 1, &msg, sizeof(msg));
    CHECK(p_sh_query_raw_accel_msg(tbl, (const MSG *)(const void *)(msg_raw + 1), cmd_ptr) == FALSE);
    CHECK(rd32(cmd_raw, 1) == 0x5555u);

    msg.message = WM_SYSKEYDOWN;
    msg.wParam = 'C';
    memcpy(msg_raw + 1, &msg, sizeof(msg));
    CHECK(p_sh_query_raw_accel_msg(tbl, (const MSG *)(const void *)(msg_raw + 1), cmd_ptr) == FALSE);
    CHECK(rd32(cmd_raw, 1) == 0x5555u);

    // WM_KEYDOWN with no modifiers -> FVIRTKEY (0x01).
    msg.message = WM_KEYDOWN;
    msg.wParam = VK_RETURN;
    memcpy(msg_raw + 1, &msg, sizeof(msg));
    CHECK(p_sh_query_raw_accel_msg(tbl, (const MSG *)(const void *)(msg_raw + 1), cmd_ptr) == TRUE);
    CHECK(rd32(cmd_raw, 1) == 104u);

    // Ctrl+Shift -> Ctrl wins (0x09); WM_KEYUP also accepted.
    kb[VK_CONTROL] = 0x80;
    kb[VK_SHIFT] = 0x80;
    CHECK(p_SetKeyboardState(kb) == TRUE);
    msg.message = WM_KEYUP;
    msg.wParam = 'A';
    memcpy(msg_raw + 1, &msg, sizeof(msg));
    CHECK(p_sh_query_raw_accel_msg(tbl, (const MSG *)(const void *)(msg_raw + 1), cmd_ptr) == TRUE);
    CHECK(rd32(cmd_raw, 1) == 101u);

    msg.message = WM_KEYDOWN;
    msg.wParam = 'B';
    memcpy(msg_raw + 1, &msg, sizeof(msg));
    CHECK(p_sh_query_raw_accel_msg(tbl, (const MSG *)(const void *)(msg_raw + 1), cmd_ptr) == FALSE);
    CHECK(rd32(cmd_raw, 1) == 0u);

    // Shift+Alt -> Shift wins (0x05).
    kb[VK_CONTROL] = 0;
    kb[VK_MENU] = 0x80;
    CHECK(p_SetKeyboardState(kb) == TRUE);
    CHECK(p_sh_query_raw_accel_msg(tbl, (const MSG *)(const void *)(msg_raw + 1), cmd_ptr) == TRUE);
    CHECK(rd32(cmd_raw, 1) == 102u);

    // Alt only -> Alt (0x11).
    kb[VK_SHIFT] = 0;
    CHECK(p_SetKeyboardState(kb) == TRUE);
    msg.message = WM_KEYDOWN;
    msg.wParam = 'C';
    memcpy(msg_raw + 1, &msg, sizeof(msg));
    CHECK(p_sh_query_raw_accel_msg(tbl, (const MSG *)(const void *)(msg_raw + 1), cmd_ptr) == TRUE);
    CHECK(rd32(cmd_raw, 1) == 103u);
    CHECK(msg_raw[0] == 0x33 && msg_raw[sizeof(msg_raw) - 1] == 0x33);

    // Null / inaccessible MSG pointers.
    CHECK(p_sh_query_raw_accel_msg(tbl, NULL, cmd_ptr) == FALSE);
    SetLastError(0);
    CHECK(p_sh_query_raw_accel_msg(tbl, (const MSG *)(uintptr_t)-1, cmd_ptr) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    CHECK(p_SetKeyboardState(saved_kb) == TRUE);
    CHECK(LocalFree(raw_id) == NULL);
    CHECK(LocalFree(raw_name) == NULL);
    CHECK(FreeLibrary(rmod) == TRUE);
    CHECK(DeleteFileW(pe_path) == TRUE);

    puts("PASS zero_hot71");
    return 0;
}
