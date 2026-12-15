// Win11 AMD64 win32u desktop-heap class projection test:
// - win32u!NtUserGetWOWClass(HINSTANCE, const UNICODE_STRING *) -> PVOID
//   (read-only desktop-heap tagCOMMON_CLS * for a registered local Unicode class;
//   NULL with ERROR_CLASS_DOES_NOT_EXIST on missing class or mismatched instance;
//   descriptor and alignment faults preserve LastError, copy faults set 1411)
// - win32u!NtUserMapDesktopObject(HANDLE) -> PVOID (cross-checks wnd+0x80 rebasing
//   by wnd - *(QWORD *)(wnd + 8) across two top-level windows)
#include "check.h"
#include <stdint.h>
#include <string.h>

#ifndef ERROR_CLASS_DOES_NOT_EXIST
#define ERROR_CLASS_DOES_NOT_EXIST 1411u
#endif
#ifndef GCL_STYLE
#define GCL_STYLE (-26)
#endif
#ifndef GCLP_HBRBACKGROUND
#define GCLP_HBRBACKGROUND (-10)
#endif

#define PAGE_STRIDE        0x4000u

/* Win11 AMD64 tagWND user-view offsets. */
#define WND_OFF_HWND       0x00u
#define WND_OFF_SELF       0x08u
#define WND_OFF_PCLS       0x80u

/* Win11 AMD64 tagCOMMON_CLS user-view offsets. */
#define CLS_OFF_ATOM       0x00u
#define CLS_OFF_STYLE      0x08u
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

typedef const BYTE *(WINAPI *GetWOWClassFn)(HINSTANCE, const TEST_UNICODE_STRING *);
typedef const BYTE *(WINAPI *MapDesktopObjectFn)(HANDLE);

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

static HWND rd_hwnd(const BYTE *p) {
    HWND v;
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

static const BYTE *rebase_wnd_cls(const BYTE *pwnd, HWND expected_hwnd,
                                  uintptr_t expected_base, uintptr_t *out_base,
                                  uint64_t *out_self, uint64_t *out_cls_off) {
    if (!pwnd) return NULL;
    if (!check_readonly_span(pwnd, WND_OFF_PCLS + 8u)) return NULL;
    if (rd_hwnd(pwnd + WND_OFF_HWND) != expected_hwnd) return NULL;
    uint64_t self_off = rd_u64(pwnd + WND_OFF_SELF);
    uint64_t cls_off = rd_u64(pwnd + WND_OFF_PCLS);
    if (self_off == 0 || cls_off == 0) return NULL;
    uintptr_t base = (uintptr_t)pwnd - (uintptr_t)self_off;
    if (base == 0) return NULL;
    if (expected_base != 0 && base != expected_base) return NULL;
    if ((const BYTE *)(base + (uintptr_t)self_off) != pwnd) return NULL;
    if (out_base) *out_base = base;
    if (out_self) *out_self = self_off;
    if (out_cls_off) *out_cls_off = cls_off;
    return (const BYTE *)(base + (uintptr_t)cls_off);
}

static int check_cls_record(const BYTE *pcls, ATOM expected_atom, DWORD expected_style,
                            HINSTANCE expected_mod, ULONG_PTR expected_bg,
                            DWORD expected_wnd_extra) {
    if (!pcls) return 0;
    if (!check_readonly_span(pcls, CLS_SPAN_LEN)) return 0;
    if (rd_u16(pcls + CLS_OFF_ATOM) != (uint16_t)expected_atom) return 0;
    if (rd_u32(pcls + CLS_OFF_STYLE) != (uint32_t)expected_style) return 0;
    if (rd_u64(pcls + CLS_OFF_HMODULE) != (uint64_t)(uintptr_t)expected_mod) return 0;
    if (rd_u64(pcls + CLS_OFF_HBRBG) != (uint64_t)expected_bg) return 0;
    if (rd_u32(pcls + CLS_OFF_CBWNDEXTRA) != (uint32_t)expected_wnd_extra) return 0;
    return 1;
}

static LRESULT CALLBACK custom_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return DefWindowProcW(hwnd, msg, wp, lp);
}

static HWND make_top_win(LPCWSTR cls_name, LPCWSTR title, int x, int y, HINSTANCE inst) {
    return CreateWindowExW(0, cls_name, title, WS_OVERLAPPEDWINDOW,
                           x, y, 200, 140, NULL, NULL, inst, NULL);
}

int main(void) {
    CHECK(sizeof(TEST_UNICODE_STRING) == 16u && sizeof(HWND) == 8u &&
          sizeof(HINSTANCE) == 8u && sizeof(HBRUSH) == 8u && sizeof(ULONG_PTR) == 8u);

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);
    GetWOWClassFn get_wow_class =
        (GetWOWClassFn)(void *)GetProcAddress(win32u, "NtUserGetWOWClass");
    MapDesktopObjectFn map_obj =
        (MapDesktopObjectFn)(void *)GetProcAddress(win32u, "NtUserMapDesktopObject");
    CHECK(get_wow_class != NULL && map_obj != NULL);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    CHECK(hinst != NULL);

    HINSTANCE wow_inst = (HINSTANCE)(((uintptr_t)hinst & 0xffff0000u) | 0x1234u);
    HINSTANCE wrong_inst = (HINSTANCE)((uintptr_t)hinst ^ (uintptr_t)0x00010000u);
    if (wrong_inst == NULL || wrong_inst == hinst || wrong_inst == wow_inst) {
        wrong_inst = (HINSTANCE)(uintptr_t)0x00020000u;
    }
    HINSTANCE wrong_wow_inst = (HINSTANCE)((uintptr_t)wow_inst ^ 0x10000u);

    WCHAR name_exact[]   = L"ZeroClass573Local";
    WCHAR name_lower[]   = L"zeroclass573local";
    WCHAR name_upper[]   = L"ZEROCLASS573LOCAL";
    WCHAR name_mixed[]   = L"zErOcLaSs573lOcAl";
    WCHAR name_missing[] = L"ZeroClass573Missing";

    TEST_UNICODE_STRING us_exact, us_lower, us_upper, us_mixed, us_missing;
    init_us(&us_exact, name_exact);
    init_us(&us_lower, name_lower);
    init_us(&us_upper, name_upper);
    init_us(&us_mixed, name_mixed);
    init_us(&us_missing, name_missing);

    /* Missing class before registration -> NULL + ERROR_CLASS_DOES_NOT_EXIST (1411). */
    SetLastError(0x5730u);
    CHECK(get_wow_class(hinst, &us_exact) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);
    SetLastError(0x5731u);
    CHECK(get_wow_class(NULL, &us_missing) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);

    /* Register Unicode local guest class: custom wndproc, no menu/icons/cursor,
     * cbClsExtra = 0, cbWndExtra = 16. */
    const DWORD init_style = (DWORD)(CS_HREDRAW | CS_VREDRAW);
    const DWORD init_wnd_extra = 16u;

    WNDCLASSW wc;
    memset(&wc, 0, sizeof wc);
    wc.style = init_style;
    wc.lpfnWndProc = custom_wndproc;
    wc.cbClsExtra = 0;
    wc.cbWndExtra = (int)init_wnd_extra;
    wc.hInstance = hinst;
    wc.hIcon = NULL;
    wc.hCursor = NULL;
    wc.hbrBackground = NULL;
    wc.lpszMenuName = NULL;
    wc.lpszClassName = name_exact;

    ATOM atom1 = RegisterClassW(&wc);
    CHECK(atom1 != 0);

    /* Before any window creation: resolve tagCOMMON_CLS * and verify read-only fields. */
    SetLastError(0x5732u);
    const BYTE *pcls1 = get_wow_class(hinst, &us_exact);
    CHECK(pcls1 != NULL && GetLastError() == 0x5732u);
    CHECK(check_cls_record(pcls1, atom1, init_style, hinst, 0u, init_wnd_extra));

    /* Case-insensitive lookups with exact hInstance, NULL, and HIWORD((DWORD)hInstance). */
    SetLastError(0x5733u);
    CHECK(get_wow_class(hinst, &us_mixed) == pcls1 && GetLastError() == 0x5733u);
    SetLastError(0x5734u);
    CHECK(get_wow_class(NULL, &us_lower) == pcls1 && GetLastError() == 0x5734u);
    SetLastError(0x5735u);
    CHECK(get_wow_class(NULL, &us_upper) == pcls1 && GetLastError() == 0x5735u);
    SetLastError(0x5736u);
    CHECK(get_wow_class(wow_inst, &us_upper) == pcls1 && GetLastError() == 0x5736u);
    SetLastError(0x5737u);
    CHECK(get_wow_class(wow_inst, &us_lower) == pcls1 && GetLastError() == 0x5737u);

    /* Wrong instance (full and WOW HIWORD) and missing name -> 1411. */
    SetLastError(0x5738u);
    CHECK(get_wow_class(wrong_inst, &us_exact) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);
    SetLastError(0x5739u);
    CHECK(get_wow_class(wrong_wow_inst, &us_lower) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);
    SetLastError(0x573au);
    CHECK(get_wow_class(hinst, &us_missing) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);
    SetLastError(0x573bu);
    CHECK(get_wow_class(NULL, &us_missing) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);
    SetLastError(0x573cu);
    CHECK(get_wow_class(wow_inst, &us_missing) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);

    /* Descriptor probes happen before the separately guarded string copy. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 2u * PAGE_STRIDE,
                                       MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *noacc = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(noacc, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    SetLastError(0x5740u);
    CHECK(get_wow_class(hinst, (const TEST_UNICODE_STRING *)(const void *)noacc) == NULL &&
          GetLastError() == 0x5740u);

    TEST_UNICODE_STRING *straddle_desc =
        (TEST_UNICODE_STRING *)(void *)(noacc - 8u);
    memcpy(straddle_desc, &us_exact, 8u);
    SetLastError(0x5741u);
    CHECK(get_wow_class(hinst, straddle_desc) == NULL && GetLastError() == 0x5741u);

    TEST_UNICODE_STRING noacc_buf_us = us_exact;
    noacc_buf_us.Buffer = (PWSTR)(void *)noacc;
    SetLastError(0x5742u);
    CHECK(get_wow_class(hinst, &noacc_buf_us) == NULL && GetLastError() == ERROR_CLASS_DOES_NOT_EXIST);

    WCHAR *straddle_buf = (WCHAR *)(void *)(noacc - 4u);
    memcpy(straddle_buf, name_exact, 4u);
    TEST_UNICODE_STRING straddle_buf_us = us_exact;
    straddle_buf_us.Buffer = straddle_buf;
    SetLastError(0x5743u);
    CHECK(get_wow_class(hinst, &straddle_buf_us) == NULL && GetLastError() == ERROR_CLASS_DOES_NOT_EXIST);

    WCHAR odd_backing[64];
    memset(odd_backing, 0x5au, sizeof odd_backing);
    BYTE *odd_ptr = (BYTE *)(void *)odd_backing + 1u;
    CHECK((((uintptr_t)odd_ptr) & 1u) == 1u);
    memcpy(odd_ptr, name_exact, sizeof name_exact);
    TEST_UNICODE_STRING odd_buf_us = us_exact;
    odd_buf_us.Buffer = (PWSTR)(void *)odd_ptr;

    SetLastError(0x5744u);
    CHECK(get_wow_class(hinst, &odd_buf_us) == NULL && GetLastError() == 0x5744u);
    SetLastError(0x5745u);
    CHECK(get_wow_class(NULL, &odd_buf_us) == NULL && GetLastError() == 0x5745u);

    /* Valid lookup still returns the same tagCOMMON_CLS * after negative probes. */
    SetLastError(0x5746u);
    CHECK(get_wow_class(hinst, &us_exact) == pcls1 && GetLastError() == 0x5746u);

    /* Confirm the exact same tagCOMMON_CLS * through 2 top-level windows via
     * NtUserMapDesktopObject, rebasing wnd+0x80 by wnd - *(QWORD *)(wnd + 8). */
    HWND w1 = make_top_win(name_exact, L"cls573_w1", 20, 20, hinst);
    HWND w2 = make_top_win(name_exact, L"cls573_w2", 60, 60, hinst);
    CHECK(w1 != NULL && w2 != NULL && w1 != w2);
    CHECK(IsWindow(w1) && IsWindow(w2));

    SetLastError(0x5747u);
    const BYTE *pw1 = map_obj(w1);
    CHECK(pw1 != NULL && GetLastError() == 0x5747u);
    SetLastError(0x5748u);
    const BYTE *pw2 = map_obj(w2);
    CHECK(pw2 != NULL && pw2 != pw1 && GetLastError() == 0x5748u);

    uintptr_t base1 = 0, base2 = 0;
    uint64_t self1 = 0, self2 = 0, cls_off1 = 0, cls_off2 = 0;
    const BYTE *rebased1 = rebase_wnd_cls(pw1, w1, 0, &base1, &self1, &cls_off1);
    const BYTE *rebased2 = rebase_wnd_cls(pw2, w2, base1, &base2, &self2, &cls_off2);
    CHECK(rebased1 == pcls1 && rebased2 == pcls1);
    CHECK(base1 != 0 && base1 == base2);
    CHECK(self1 != self2 && cls_off1 == cls_off2);
    CHECK(get_wow_class(hinst, &us_exact) == pcls1);

    /* Live SetClassLongW(GCL_STYLE) and SetClassLongPtrW(GCLP_HBRBACKGROUND) updates
     * appear immediately through the existing pcls1 projection without re-querying. */
    CHECK(GetClassLongW(w1, GCL_STYLE) == init_style);
    CHECK(GetClassLongW(w2, GCL_STYLE) == init_style);
    CHECK(GetClassLongPtrW(w1, GCLP_HBRBACKGROUND) == 0u);
    CHECK(GetClassLongPtrW(w2, GCLP_HBRBACKGROUND) == 0u);

    const DWORD style_next = init_style | (DWORD)CS_DBLCLKS | (DWORD)CS_NOCLOSE;
    DWORD prev_style = SetClassLongW(w1, GCL_STYLE, (LONG)style_next);
    CHECK(prev_style == init_style);
    CHECK(rd_u32(pcls1 + CLS_OFF_STYLE) == (uint32_t)style_next);
    CHECK(rd_u32(rebased2 + CLS_OFF_STYLE) == (uint32_t)style_next);
    CHECK(GetClassLongW(w1, GCL_STYLE) == style_next);
    CHECK(GetClassLongW(w2, GCL_STYLE) == style_next);

    const DWORD style_final = init_style | (DWORD)CS_DBLCLKS;
    prev_style = SetClassLongW(w2, GCL_STYLE, (LONG)style_final);
    CHECK(prev_style == style_next);
    CHECK(rd_u32(pcls1 + CLS_OFF_STYLE) == (uint32_t)style_final);
    CHECK(GetClassLongW(w1, GCL_STYLE) == style_final);

    const ULONG_PTR bg1 = (ULONG_PTR)(COLOR_WINDOW + 1);
    const ULONG_PTR bg2 = (ULONG_PTR)(COLOR_BTNFACE + 1);
    ULONG_PTR prev_bg = SetClassLongPtrW(w1, GCLP_HBRBACKGROUND, (LONG_PTR)bg1);
    CHECK(prev_bg == 0u);
    CHECK(rd_u64(pcls1 + CLS_OFF_HBRBG) == (uint64_t)bg1);
    CHECK(rd_u64(rebased2 + CLS_OFF_HBRBG) == (uint64_t)bg1);
    CHECK(GetClassLongPtrW(w1, GCLP_HBRBACKGROUND) == bg1);
    CHECK(GetClassLongPtrW(w2, GCLP_HBRBACKGROUND) == bg1);

    prev_bg = SetClassLongPtrW(w2, GCLP_HBRBACKGROUND, (LONG_PTR)bg2);
    CHECK(prev_bg == bg1);
    CHECK(rd_u64(pcls1 + CLS_OFF_HBRBG) == (uint64_t)bg2);
    CHECK(GetClassLongPtrW(w1, GCLP_HBRBACKGROUND) == bg2);

    CHECK(check_cls_record(pcls1, atom1, style_final, hinst, bg2, init_wnd_extra));
    CHECK(get_wow_class(hinst, &us_exact) == pcls1);

    /* Destroying w1 keeps class live while w2 exists; destroying w2 and unregistering
     * clears lookup across all instance lookup forms with 1411. */
    CHECK(DestroyWindow(w1) && !IsWindow(w1));
    CHECK(get_wow_class(hinst, &us_exact) == pcls1);
    CHECK(check_cls_record(pcls1, atom1, style_final, hinst, bg2, init_wnd_extra));

    CHECK(DestroyWindow(w2) && !IsWindow(w2));
    CHECK(UnregisterClassW(name_exact, hinst));

    SetLastError(0x5750u);
    CHECK(get_wow_class(hinst, &us_exact) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);
    SetLastError(0x5751u);
    CHECK(get_wow_class(NULL, &us_lower) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);
    SetLastError(0x5752u);
    CHECK(get_wow_class(wow_inst, &us_upper) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);

    /* Re-registering the same class name allocates a distinct read-only slot. */
    const DWORD style2 = (DWORD)CS_VREDRAW;
    const DWORD wnd_extra2 = 24u;
    const ULONG_PTR bg_init2 = (ULONG_PTR)(COLOR_WINDOW + 1);

    WNDCLASSW wc2;
    memset(&wc2, 0, sizeof wc2);
    wc2.style = style2;
    wc2.lpfnWndProc = custom_wndproc;
    wc2.cbClsExtra = 0;
    wc2.cbWndExtra = (int)wnd_extra2;
    wc2.hInstance = hinst;
    wc2.hIcon = NULL;
    wc2.hCursor = NULL;
    wc2.hbrBackground = (HBRUSH)bg_init2;
    wc2.lpszMenuName = NULL;
    wc2.lpszClassName = name_exact;

    ATOM atom2 = RegisterClassW(&wc2);
    CHECK(atom2 != 0);

    SetLastError(0x5753u);
    const BYTE *pcls2 = get_wow_class(hinst, &us_exact);
    CHECK(pcls2 != NULL && GetLastError() == 0x5753u);
    CHECK(pcls2 != pcls1);
    CHECK(check_cls_record(pcls2, atom2, style2, hinst, bg_init2, wnd_extra2));
    CHECK(get_wow_class(NULL, &us_lower) == pcls2);
    CHECK(get_wow_class(wow_inst, &us_upper) == pcls2);

    HWND w3 = make_top_win(name_exact, L"cls573_w3", 40, 40, hinst);
    CHECK(w3 != NULL && IsWindow(w3));
    const BYTE *pw3 = map_obj(w3);
    CHECK(pw3 != NULL);
    const BYTE *rebased3 = rebase_wnd_cls(pw3, w3, base1, NULL, NULL, NULL);
    CHECK(rebased3 == pcls2 && rebased3 != pcls1);

    CHECK(DestroyWindow(w3) && !IsWindow(w3));
    CHECK(UnregisterClassW(name_exact, hinst));
    SetLastError(0x5754u);
    CHECK(get_wow_class(hinst, &us_exact) == NULL &&
          GetLastError() == (DWORD)ERROR_CLASS_DOES_NOT_EXIST);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(FreeLibrary(win32u));
    puts("PASS zero_class573");
    return 0;
}
