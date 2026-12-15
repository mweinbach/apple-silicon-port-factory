// Win11 22000.1042 AMD64 win32u!NtUserWOWModuleUnload(HANDLE selector) -> LONG_PTR (0x202c60)
// and win32u!NtUserGetWOWClass(HINSTANCE, const UNICODE_STRING *) -> PVOID test:
// - Ordinary Unicode private and CS_GLOBALCLASS registrations under a fake hInstance
//   (e.g. 0x7a310000) plus unrelated-instance private and global classes, with no active
//   windows on the matching classes.
// - Wrong selectors (both plain low-WORD and matching-HIWORD/wrong-LOWORD) return 1,
//   preserve LastError, and leave all classes and desktop-heap projections intact.
// - Matching selector whose low WORD equals HIWORD((DWORD)hInstance) (with unrelated
//   upper bits) returns 1, preserves LastError, removes all matching private and
//   CS_GLOBALCLASS registrations (GetClassInfoW fails with 1411, NtUserGetWOWClass
//   returns NULL with 1411), zeroes their old read-only tagCOMMON_CLS projections,
//   and leaves unrelated-instance classes and projections untouched.
// - Re-registering the unloaded class names produces distinct read-only projections
//   with distinctive fields while the retired projection slots remain zeroed.
#include "check.h"
#include <stdint.h>
#include <string.h>

#ifndef ERROR_CLASS_DOES_NOT_EXIST
#define ERROR_CLASS_DOES_NOT_EXIST 1411u
#endif

/* Win11 AMD64 tagCOMMON_CLS user-view offsets. */
#define CLS_OFF_ATOM       0x00u
#define CLS_OFF_ATOM_NV    0x02u
#define CLS_OFF_STYLE      0x08u
#define CLS_OFF_CBCLSEXTRA 0x0cu
#define CLS_OFF_WNDPROC    0x20u
#define CLS_OFF_HMODULE    0x40u
#define CLS_OFF_HBRBG      0x48u
#define CLS_OFF_CBWNDEXTRA 0x50u
#define CLS_SPAN_LEN       (CLS_OFF_CBWNDEXTRA + 4u)

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    DWORD  Pad;
    PWSTR  Buffer;
} TEST_UNICODE_STRING;

typedef LONG_PTR (WINAPI *WOWModuleUnloadFn)(HANDLE);
typedef const BYTE *(WINAPI *GetWOWClassFn)(HINSTANCE, const TEST_UNICODE_STRING *);

static uint16_t rd_u16(const BYTE *p) {
    uint16_t v;
    memcpy(&v, p, sizeof v);
    return v;
}

static uint32_t rd_u32(const BYTE *p) {
    uint32_t v;
    memcpy(&v, p, sizeof v);
    return v;
}

static uint64_t rd_u64(const BYTE *p) {
    uint64_t v;
    memcpy(&v, p, sizeof v);
    return v;
}

static void init_us(TEST_UNICODE_STRING *us, WCHAR *buf) {
    size_t chars = wcslen(buf);
    us->Length = (USHORT)(chars * sizeof(WCHAR));
    us->MaximumLength = (USHORT)((chars + 1u) * sizeof(WCHAR));
    us->Pad = 0u;
    us->Buffer = buf;
}

static int check_readonly_span(const BYTE *p, size_t len) {
    if (!p || len == 0) return 0;
    MEMORY_BASIC_INFORMATION mbi;
    memset(&mbi, 0, sizeof mbi);
    if (VirtualQuery(p, &mbi, sizeof mbi) != sizeof mbi) return 0;
    if (mbi.State != (DWORD)MEM_COMMIT || mbi.Protect != (DWORD)PAGE_READONLY) return 0;
    uintptr_t start = (uintptr_t)p;
    uintptr_t end = start + len;
    if (end < start) return 0;
    uintptr_t reg_end = (uintptr_t)mbi.BaseAddress + mbi.RegionSize;
    if (end <= reg_end) return 1;
    memset(&mbi, 0, sizeof mbi);
    if (VirtualQuery(p + len - 1u, &mbi, sizeof mbi) != sizeof mbi) return 0;
    return mbi.State == (DWORD)MEM_COMMIT && mbi.Protect == (DWORD)PAGE_READONLY;
}

static int check_cls_record(const BYTE *pcls, ATOM expected_atom, DWORD expected_style,
                            WNDPROC expected_proc, HINSTANCE expected_mod,
                            ULONG_PTR expected_bg, DWORD expected_wnd_extra) {
    if (!pcls) return 0;
    if (!check_readonly_span(pcls, CLS_SPAN_LEN)) return 0;
    if (rd_u16(pcls + CLS_OFF_ATOM) != (uint16_t)expected_atom) return 0;
    if (rd_u16(pcls + CLS_OFF_ATOM_NV) != (uint16_t)expected_atom) return 0;
    if (rd_u32(pcls + CLS_OFF_STYLE) != (uint32_t)expected_style) return 0;
    if (rd_u32(pcls + CLS_OFF_CBCLSEXTRA) != 0u) return 0;
    if (rd_u64(pcls + CLS_OFF_WNDPROC) != (uint64_t)(uintptr_t)expected_proc) return 0;
    if (rd_u64(pcls + CLS_OFF_HMODULE) != (uint64_t)(uintptr_t)expected_mod) return 0;
    if (rd_u64(pcls + CLS_OFF_HBRBG) != (uint64_t)expected_bg) return 0;
    if (rd_u32(pcls + CLS_OFF_CBWNDEXTRA) != (uint32_t)expected_wnd_extra) return 0;
    return 1;
}

static int check_cls_zeroed(const BYTE *pcls) {
    if (!pcls) return 0;
    if (!check_readonly_span(pcls, CLS_SPAN_LEN)) return 0;
    if (rd_u16(pcls + CLS_OFF_ATOM) != 0u) return 0;
    if (rd_u16(pcls + CLS_OFF_ATOM_NV) != 0u) return 0;
    if (rd_u32(pcls + CLS_OFF_STYLE) != 0u) return 0;
    if (rd_u32(pcls + CLS_OFF_CBCLSEXTRA) != 0u) return 0;
    if (rd_u64(pcls + CLS_OFF_WNDPROC) != 0u) return 0;
    if (rd_u64(pcls + CLS_OFF_HMODULE) != 0u) return 0;
    if (rd_u64(pcls + CLS_OFF_HBRBG) != 0u) return 0;
    if (rd_u32(pcls + CLS_OFF_CBWNDEXTRA) != 0u) return 0;
    for (size_t i = 0; i < CLS_SPAN_LEN; ++i) {
        if (pcls[i] != 0u) return 0;
    }
    return 1;
}

static int check_class_info(HINSTANCE inst, LPCWSTR name, DWORD expected_style,
                            WNDPROC expected_proc, HINSTANCE expected_inst,
                            ULONG_PTR expected_bg, int expected_wnd_extra) {
    WNDCLASSW info;
    memset(&info, 0x5au, sizeof info);
    if (!GetClassInfoW(inst, name, &info)) return 0;
    if (info.style != expected_style) return 0;
    if (info.lpfnWndProc != expected_proc) return 0;
    if (info.cbClsExtra != 0) return 0;
    if (info.cbWndExtra != expected_wnd_extra) return 0;
    if (info.hInstance != expected_inst) return 0;
    if (info.hbrBackground != (HBRUSH)expected_bg) return 0;
    return 1;
}

static int check_class_missing_info(HINSTANCE inst, LPCWSTR name, DWORD sentinel) {
    WNDCLASSW info;
    memset(&info, 0, sizeof info);
    SetLastError(sentinel);
    return !GetClassInfoW(inst, name, &info) &&
           GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST;
}

static int check_wow_missing(GetWOWClassFn get_wow_class, HINSTANCE inst,
                             const TEST_UNICODE_STRING *us, DWORD sentinel) {
    SetLastError(sentinel);
    return get_wow_class(inst, us) == NULL &&
           GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST;
}

static int hiword_in_list(WORD cand, const WORD *avoid, size_t count) {
    if (cand == 0u) return 1;
    for (size_t i = 0; i < count; ++i) {
        if (avoid[i] == cand) return 1;
    }
    return 0;
}

static WORD pick_hiword(WORD start, const WORD *avoid, size_t count) {
    WORD cand = start;
    while (hiword_in_list(cand, avoid, count)) {
        cand = (WORD)(cand + 1u);
    }
    return cand;
}

static LRESULT CALLBACK wndproc_a(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == (UINT)(WM_USER + 0x574u)) return 1;
    return DefWindowProcW(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK wndproc_b(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == (UINT)(WM_USER + 0x574u)) return 2;
    return DefWindowProcW(hwnd, msg, wp, lp);
}

static ATOM register_cls(LPCWSTR name, DWORD style, WNDPROC proc, int wnd_extra,
                         HINSTANCE inst, ULONG_PTR bg) {
    WNDCLASSW wc;
    memset(&wc, 0, sizeof wc);
    wc.style = style;
    wc.lpfnWndProc = proc;
    wc.cbClsExtra = 0;
    wc.cbWndExtra = wnd_extra;
    wc.hInstance = inst;
    wc.hIcon = NULL;
    wc.hCursor = NULL;
    wc.hbrBackground = (HBRUSH)bg;
    wc.lpszMenuName = NULL;
    wc.lpszClassName = name;
    return RegisterClassW(&wc);
}

int main(void) {
    CHECK(sizeof(TEST_UNICODE_STRING) == 16u && sizeof(HANDLE) == 8u &&
          sizeof(HINSTANCE) == 8u && sizeof(LONG_PTR) == 8u && sizeof(ULONG_PTR) == 8u);

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);
    WOWModuleUnloadFn wow_unload =
        (WOWModuleUnloadFn)(void *)GetProcAddress(win32u, "NtUserWOWModuleUnload");
    GetWOWClassFn get_wow_class =
        (GetWOWClassFn)(void *)GetProcAddress(win32u, "NtUserGetWOWClass");
    CHECK(wow_unload != NULL && get_wow_class != NULL);

    HMODULE exe_mod = GetModuleHandleW(NULL);
    HMODULE user32_mod = GetModuleHandleW(L"user32.dll");
    WORD avoid[5];
    avoid[0] = HIWORD((DWORD)(uintptr_t)exe_mod);
    avoid[1] = HIWORD((DWORD)(uintptr_t)user32_mod);
    avoid[2] = HIWORD((DWORD)(uintptr_t)win32u);

    WORD target_hi = pick_hiword(0x7a31u, avoid, 3u);
    avoid[3] = target_hi;
    WORD other_hi = pick_hiword(0x7a55u, avoid, 4u);
    avoid[4] = other_hi;
    WORD wrong_hi = pick_hiword(0x7a32u, avoid, 5u);
    CHECK(target_hi != 0u && other_hi != 0u && wrong_hi != 0u);
    CHECK(target_hi != other_hi && target_hi != wrong_hi && other_hi != wrong_hi);
    CHECK(wow_unload((HANDLE)(uintptr_t)wrong_hi) == 1);

    HINSTANCE target_inst = (HINSTANCE)(uintptr_t)(((uintptr_t)target_hi) << 16);
    HINSTANCE target_inst_hi = (HINSTANCE)(uintptr_t)(
        ((uint64_t)0x00000001u << 32) | ((uint64_t)target_hi << 16) | 0x0024u);
    HINSTANCE other_inst = (HINSTANCE)(uintptr_t)(((uintptr_t)other_hi) << 16);
    CHECK(HIWORD((DWORD)(uintptr_t)target_inst) == target_hi);
    CHECK(HIWORD((DWORD)(uintptr_t)target_inst_hi) == target_hi);
    CHECK(HIWORD((DWORD)(uintptr_t)other_inst) == other_hi);

    WCHAR name_priv[]       = L"ZeroUnload574Priv";
    WCHAR name_priv_hi[]    = L"ZeroUnload574PrivHi";
    WCHAR name_glob[]       = L"ZeroUnload574Glob";
    WCHAR name_other_priv[] = L"ZeroUnload574OtherPriv";
    WCHAR name_other_glob[] = L"ZeroUnload574OtherGlob";

    TEST_UNICODE_STRING us_priv, us_priv_hi, us_glob, us_other_priv, us_other_glob;
    init_us(&us_priv, name_priv);
    init_us(&us_priv_hi, name_priv_hi);
    init_us(&us_glob, name_glob);
    init_us(&us_other_priv, name_other_priv);
    init_us(&us_other_glob, name_other_glob);

    /* Register ordinary Unicode private and CS_GLOBALCLASS classes for the chosen
     * fake hInstance (no active windows), plus unrelated-instance private and global
     * classes that must survive. */
    const DWORD style_priv       = (DWORD)(CS_HREDRAW | CS_VREDRAW);
    const DWORD style_priv_hi    = (DWORD)(CS_VREDRAW | CS_DBLCLKS);
    const DWORD style_glob       = (DWORD)(CS_GLOBALCLASS | CS_DBLCLKS);
    const DWORD style_other_priv = (DWORD)CS_HREDRAW;
    const DWORD style_other_glob = (DWORD)(CS_GLOBALCLASS | CS_HREDRAW);

    const DWORD extra_priv       = 16u;
    const DWORD extra_priv_hi    = 8u;
    const DWORD extra_glob       = 24u;
    const DWORD extra_other_priv = 12u;
    const DWORD extra_other_glob = 20u;

    const ULONG_PTR bg_priv       = (ULONG_PTR)(COLOR_WINDOW + 1);
    const ULONG_PTR bg_priv_hi    = (ULONG_PTR)(COLOR_BTNFACE + 1);
    const ULONG_PTR bg_glob       = (ULONG_PTR)(COLOR_WINDOWFRAME + 1);
    const ULONG_PTR bg_other_priv = (ULONG_PTR)(COLOR_MENU + 1);
    const ULONG_PTR bg_other_glob = (ULONG_PTR)(COLOR_SCROLLBAR + 1);

    ATOM atom_priv = register_cls(name_priv, style_priv, wndproc_a, (int)extra_priv,
                                  target_inst, bg_priv);
    ATOM atom_priv_hi = register_cls(name_priv_hi, style_priv_hi, wndproc_a, (int)extra_priv_hi,
                                     target_inst_hi, bg_priv_hi);
    ATOM atom_glob = register_cls(name_glob, style_glob, wndproc_a, (int)extra_glob,
                                  target_inst, bg_glob);
    ATOM atom_other_priv = register_cls(name_other_priv, style_other_priv, wndproc_a,
                                        (int)extra_other_priv, other_inst, bg_other_priv);
    ATOM atom_other_glob = register_cls(name_other_glob, style_other_glob, wndproc_a,
                                        (int)extra_other_glob, other_inst, bg_other_glob);
    CHECK(atom_priv != 0 && atom_priv_hi != 0 && atom_glob != 0 &&
          atom_other_priv != 0 && atom_other_glob != 0);

    CHECK(check_class_info(target_inst, name_priv, style_priv, wndproc_a,
                           target_inst, bg_priv, (int)extra_priv));
    CHECK(check_class_info(target_inst_hi, name_priv_hi, style_priv_hi, wndproc_a,
                           target_inst_hi, bg_priv_hi, (int)extra_priv_hi));
    CHECK(check_class_info(target_inst, name_glob, style_glob, wndproc_a,
                           target_inst, bg_glob, (int)extra_glob));
    CHECK(check_class_info(other_inst, name_other_priv, style_other_priv, wndproc_a,
                           other_inst, bg_other_priv, (int)extra_other_priv));
    CHECK(check_class_info(other_inst, name_other_glob, style_other_glob, wndproc_a,
                           other_inst, bg_other_glob, (int)extra_other_glob));

    /* Project all five classes into the read-only desktop heap via NtUserGetWOWClass. */
    SetLastError(0x5740u);
    const BYTE *pcls_priv = get_wow_class(target_inst, &us_priv);
    CHECK(pcls_priv != NULL && GetLastError() == 0x5740u);
    CHECK(check_cls_record(pcls_priv, atom_priv, style_priv, wndproc_a,
                           target_inst, bg_priv, extra_priv));

    SetLastError(0x5741u);
    const BYTE *pcls_priv_hi = get_wow_class(target_inst_hi, &us_priv_hi);
    CHECK(pcls_priv_hi != NULL && GetLastError() == 0x5741u);
    CHECK(check_cls_record(pcls_priv_hi, atom_priv_hi, style_priv_hi, wndproc_a,
                           target_inst_hi, bg_priv_hi, extra_priv_hi));

    SetLastError(0x5742u);
    const BYTE *pcls_glob = get_wow_class(target_inst, &us_glob);
    CHECK(pcls_glob != NULL && GetLastError() == 0x5742u);
    CHECK(check_cls_record(pcls_glob, atom_glob, style_glob, wndproc_a,
                           target_inst, bg_glob, extra_glob));

    SetLastError(0x5743u);
    const BYTE *pcls_other_priv = get_wow_class(other_inst, &us_other_priv);
    CHECK(pcls_other_priv != NULL && GetLastError() == 0x5743u);
    CHECK(check_cls_record(pcls_other_priv, atom_other_priv, style_other_priv, wndproc_a,
                           other_inst, bg_other_priv, extra_other_priv));

    SetLastError(0x5744u);
    const BYTE *pcls_other_glob = get_wow_class(other_inst, &us_other_glob);
    CHECK(pcls_other_glob != NULL && GetLastError() == 0x5744u);
    CHECK(check_cls_record(pcls_other_glob, atom_other_glob, style_other_glob, wndproc_a,
                           other_inst, bg_other_glob, extra_other_glob));

    CHECK(pcls_priv != pcls_priv_hi && pcls_priv != pcls_glob &&
          pcls_priv != pcls_other_priv && pcls_priv != pcls_other_glob);
    CHECK(pcls_priv_hi != pcls_glob && pcls_priv_hi != pcls_other_priv &&
          pcls_priv_hi != pcls_other_glob);
    CHECK(pcls_glob != pcls_other_priv && pcls_glob != pcls_other_glob &&
          pcls_other_priv != pcls_other_glob);

    /* Wrong selectors (plain wrong low WORD, and target_hi in upper words with wrong
     * low WORD) must return 1, preserve LastError, and leave every class untouched. */
    HANDLE wrong_sel_lo = (HANDLE)(uintptr_t)wrong_hi;
    HANDLE wrong_sel_upper = (HANDLE)(uintptr_t)(
        ((uint64_t)target_hi << 32) | ((uint64_t)target_hi << 16) | (uint64_t)wrong_hi);

    SetLastError(0x5745u);
    CHECK(wow_unload(wrong_sel_lo) == (LONG_PTR)1 && GetLastError() == 0x5745u);

    SetLastError(0x5746u);
    CHECK(wow_unload(wrong_sel_upper) == (LONG_PTR)1 && GetLastError() == 0x5746u);

    CHECK(check_class_info(target_inst, name_priv, style_priv, wndproc_a,
                           target_inst, bg_priv, (int)extra_priv));
    CHECK(check_class_info(target_inst_hi, name_priv_hi, style_priv_hi, wndproc_a,
                           target_inst_hi, bg_priv_hi, (int)extra_priv_hi));
    CHECK(check_class_info(target_inst, name_glob, style_glob, wndproc_a,
                           target_inst, bg_glob, (int)extra_glob));
    CHECK(check_class_info(other_inst, name_other_priv, style_other_priv, wndproc_a,
                           other_inst, bg_other_priv, (int)extra_other_priv));
    CHECK(check_class_info(other_inst, name_other_glob, style_other_glob, wndproc_a,
                           other_inst, bg_other_glob, (int)extra_other_glob));

    SetLastError(0x5747u);
    CHECK(get_wow_class(target_inst, &us_priv) == pcls_priv && GetLastError() == 0x5747u);
    CHECK(get_wow_class(target_inst_hi, &us_priv_hi) == pcls_priv_hi && GetLastError() == 0x5747u);
    CHECK(get_wow_class(target_inst, &us_glob) == pcls_glob && GetLastError() == 0x5747u);
    CHECK(get_wow_class(other_inst, &us_other_priv) == pcls_other_priv && GetLastError() == 0x5747u);
    CHECK(get_wow_class(other_inst, &us_other_glob) == pcls_other_glob && GetLastError() == 0x5747u);

    /* Unload using selector whose low WORD equals target_hi while upper words carry
     * other_hi: proves only LOWORD(selector) is matched against HIWORD((DWORD)hInstance). */
    HANDLE match_sel = (HANDLE)(uintptr_t)(
        ((uint64_t)other_hi << 32) | ((uint64_t)other_hi << 16) | (uint64_t)target_hi);
    CHECK(LOWORD((DWORD)(uintptr_t)match_sel) == target_hi);

    SetLastError(0x5748u);
    CHECK(wow_unload(match_sel) == (LONG_PTR)1 && GetLastError() == 0x5748u);

    /* Matching private and CS_GLOBALCLASS classes disappear via GetClassInfoW and
     * NtUserGetWOWClass (1411), and their old projections are zeroed. */
    CHECK(check_class_missing_info(target_inst, name_priv, 0x5749u));
    CHECK(check_class_missing_info(target_inst_hi, name_priv_hi, 0x574au));
    CHECK(check_class_missing_info(target_inst, name_glob, 0x574bu));
    CHECK(check_class_missing_info(NULL, name_glob, 0x574cu));

    CHECK(check_wow_missing(get_wow_class, target_inst, &us_priv, 0x574du));
    CHECK(check_wow_missing(get_wow_class, NULL, &us_priv, 0x574eu));
    CHECK(check_wow_missing(get_wow_class, target_inst_hi, &us_priv_hi, 0x574fu));
    CHECK(check_wow_missing(get_wow_class, target_inst, &us_glob, 0x5750u));
    CHECK(check_wow_missing(get_wow_class, NULL, &us_glob, 0x5751u));

    CHECK(check_cls_zeroed(pcls_priv));
    CHECK(check_cls_zeroed(pcls_priv_hi));
    CHECK(check_cls_zeroed(pcls_glob));

    /* Unrelated-instance private and global classes survive intact. */
    CHECK(check_class_info(other_inst, name_other_priv, style_other_priv, wndproc_a,
                           other_inst, bg_other_priv, (int)extra_other_priv));
    CHECK(check_class_info(other_inst, name_other_glob, style_other_glob, wndproc_a,
                           other_inst, bg_other_glob, (int)extra_other_glob));
    SetLastError(0x5752u);
    CHECK(get_wow_class(other_inst, &us_other_priv) == pcls_other_priv && GetLastError() == 0x5752u);
    CHECK(get_wow_class(other_inst, &us_other_glob) == pcls_other_glob && GetLastError() == 0x5752u);
    CHECK(check_cls_record(pcls_other_priv, atom_other_priv, style_other_priv, wndproc_a,
                           other_inst, bg_other_priv, extra_other_priv));
    CHECK(check_cls_record(pcls_other_glob, atom_other_glob, style_other_glob, wndproc_a,
                           other_inst, bg_other_glob, extra_other_glob));

    /* Repeat unload when no matching classes remain still returns 1 and preserves LastError. */
    SetLastError(0x5753u);
    CHECK(wow_unload((HANDLE)(uintptr_t)target_hi) == (LONG_PTR)1 && GetLastError() == 0x5753u);
    CHECK(get_wow_class(other_inst, &us_other_priv) == pcls_other_priv);
    CHECK(get_wow_class(other_inst, &us_other_glob) == pcls_other_glob);

    /* Re-register unloaded private and CS_GLOBALCLASS names with distinctive attributes
     * and verify distinct read-only projections while retired slots stay zeroed. */
    const DWORD style_priv2 = (DWORD)(CS_DBLCLKS | CS_NOCLOSE);
    const DWORD style_glob2 = (DWORD)(CS_GLOBALCLASS | CS_VREDRAW | CS_NOCLOSE);
    const DWORD extra_priv2 = 32u;
    const DWORD extra_glob2 = 40u;
    const ULONG_PTR bg_priv2 = (ULONG_PTR)(COLOR_HIGHLIGHT + 1);
    const ULONG_PTR bg_glob2 = (ULONG_PTR)(COLOR_ACTIVECAPTION + 1);

    ATOM atom_priv2 = register_cls(name_priv, style_priv2, wndproc_b, (int)extra_priv2,
                                   target_inst, bg_priv2);
    ATOM atom_glob2 = register_cls(name_glob, style_glob2, wndproc_b, (int)extra_glob2,
                                   target_inst, bg_glob2);
    CHECK(atom_priv2 != 0 && atom_glob2 != 0);

    CHECK(check_class_info(target_inst, name_priv, style_priv2, wndproc_b,
                           target_inst, bg_priv2, (int)extra_priv2));
    CHECK(check_class_info(target_inst, name_glob, style_glob2, wndproc_b,
                           target_inst, bg_glob2, (int)extra_glob2));

    SetLastError(0x5754u);
    const BYTE *pcls_priv2 = get_wow_class(target_inst, &us_priv);
    CHECK(pcls_priv2 != NULL && GetLastError() == 0x5754u);
    CHECK(pcls_priv2 != pcls_priv && pcls_priv2 != pcls_priv_hi && pcls_priv2 != pcls_glob &&
          pcls_priv2 != pcls_other_priv && pcls_priv2 != pcls_other_glob);
    CHECK(check_cls_record(pcls_priv2, atom_priv2, style_priv2, wndproc_b,
                           target_inst, bg_priv2, extra_priv2));

    SetLastError(0x5755u);
    const BYTE *pcls_glob2 = get_wow_class(target_inst, &us_glob);
    CHECK(pcls_glob2 != NULL && GetLastError() == 0x5755u);
    CHECK(pcls_glob2 != pcls_glob && pcls_glob2 != pcls_priv && pcls_glob2 != pcls_priv_hi &&
          pcls_glob2 != pcls_priv2 && pcls_glob2 != pcls_other_priv &&
          pcls_glob2 != pcls_other_glob);
    CHECK(check_cls_record(pcls_glob2, atom_glob2, style_glob2, wndproc_b,
                           target_inst, bg_glob2, extra_glob2));

    CHECK(check_cls_zeroed(pcls_priv));
    CHECK(check_cls_zeroed(pcls_priv_hi));
    CHECK(check_cls_zeroed(pcls_glob));
    CHECK(check_cls_record(pcls_other_priv, atom_other_priv, style_other_priv, wndproc_a,
                           other_inst, bg_other_priv, extra_other_priv));
    CHECK(check_cls_record(pcls_other_glob, atom_other_glob, style_other_glob, wndproc_a,
                           other_inst, bg_other_glob, extra_other_glob));

    /* Teardown: plain low-WORD selector unloads re-registered target classes; unrelated
     * classes still survive and clean up via UnregisterClassW. */
    SetLastError(0x5756u);
    CHECK(wow_unload((HANDLE)(uintptr_t)target_hi) == (LONG_PTR)1 && GetLastError() == 0x5756u);
    CHECK(check_class_missing_info(target_inst, name_priv, 0x5757u));
    CHECK(check_class_missing_info(target_inst, name_glob, 0x5758u));
    CHECK(check_wow_missing(get_wow_class, target_inst, &us_priv, 0x5759u));
    CHECK(check_wow_missing(get_wow_class, target_inst, &us_glob, 0x575au));
    CHECK(check_cls_zeroed(pcls_priv2));
    CHECK(check_cls_zeroed(pcls_glob2));

    CHECK(check_class_info(other_inst, name_other_priv, style_other_priv, wndproc_a,
                           other_inst, bg_other_priv, (int)extra_other_priv));
    CHECK(check_class_info(other_inst, name_other_glob, style_other_glob, wndproc_a,
                           other_inst, bg_other_glob, (int)extra_other_glob));
    CHECK(UnregisterClassW(name_other_priv, other_inst));
    CHECK(UnregisterClassW(name_other_glob, other_inst));
    CHECK(check_cls_zeroed(pcls_other_priv));
    CHECK(check_cls_zeroed(pcls_other_glob));

    CHECK(FreeLibrary(win32u));
    puts("PASS zero_unload574");
    return 0;
}
