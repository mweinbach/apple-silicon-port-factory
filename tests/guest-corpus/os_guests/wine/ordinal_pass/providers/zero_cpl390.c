// Dynamic Win64 guest regression for shell32.dll!Control_RunDLLAsUserW
// (retail x64 shell32.dll RVA 0x220b90 -> Control_RunDLLNoFallback 0x21f7b8,
// flags = 5):
//   - Named export Control_RunDLLAsUserW(HWND, HINSTANCE, LPWSTR, int)
//   - Explicit fixed guest C:\...\example.cpl built as a genuine standalone
//     relocatable PE32+ AMD64 DLL exporting CPlApplet (no host interaction)
//   - Positive stateful single-applet dispatch verifying exact retail message
//     sequence:
//       * Plain / @0 / applet-name / quoted-space / unaligned LPWSTR:
//           CPL_INIT (1) -> CPL_GETCOUNT (2) -> CPL_INQUIRE (3) ->
//           CPL_NEWINQUIRE (8) -> CPL_DBLCLK (5) -> CPL_STOP (6) ->
//           CPL_EXIT (7), full 64-bit lData preservation, caller command-line
//           immutability, owner HWND delivery on CPL_DBLCLK, window property
//           cleanup (CPLName/AppletName/CPLFlags), and FreeLibrary unload
//       * Extra params (CPL_STARTWPARMSW=10 handled, CPL_STARTWPARMSA=9
//         fallback, and CPL_DBLCLK=5 fallback when both return 0)
//       * Lifecycle error cleanup: CPL_INIT=0 -> [1]; CPL_GETCOUNT=0 -> [1,2,7]
//   - Clean rejection of malformed/invalid inputs without dispatching CPlApplet
//     or leaking loaded modules: NULL/empty/whitespace/UNC/missing/directory
//     paths, 0x4000 PAGE_NOACCESS guard-page strings, invalid non-NULL HWND,
//     non-PE garbage, x86 PE32, missing CPlApplet export, wrong-case export.
//   - Strictly guest-local writes under GetTempPathW, cleaned up before exit.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define PAGE_STRIDE 0x4000u

#define CPL_MSG_INIT         1u
#define CPL_MSG_GETCOUNT     2u
#define CPL_MSG_INQUIRE      3u
#define CPL_MSG_DBLCLK       5u
#define CPL_MSG_STOP         6u
#define CPL_MSG_EXIT         7u
#define CPL_MSG_NEWINQUIRE   8u
#define CPL_MSG_STARTWPARMSA 9u
#define CPL_MSG_STARTWPARMSW 10u

#define MAX_CPL_EVENTS 16u

typedef void (WINAPI *fn_control_rundll_as_user_w)(HWND, HINSTANCE, LPWSTR, int);
typedef ATOM (WINAPI *fn_register_class_w)(const WNDCLASSW *);
typedef BOOL (WINAPI *fn_unregister_class_w)(LPCWSTR, HINSTANCE);
typedef HWND (WINAPI *fn_create_window_ex_w)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL (WINAPI *fn_destroy_window)(HWND);
typedef LRESULT (WINAPI *fn_def_window_proc_w)(HWND, UINT, WPARAM, LPARAM);
typedef HANDLE (WINAPI *fn_get_prop_w)(HWND, LPCWSTR);

typedef struct CplEvent {
    uint64_t hwnd;
    uint32_t msg;
    uint32_t pad;
    uint64_t lparam1;
    uint64_t lparam2;
} CplEvent;

typedef struct CplState {
    uint32_t attach_count;          // +0x00
    uint32_t detach_count;          // +0x04
    uint32_t event_count;           // +0x08
    uint32_t dblclk_count;          // +0x0C
    uint32_t cfg_init_ret;          // +0x10
    uint32_t cfg_count_ret;         // +0x14
    uint32_t cfg_startw_ret;        // +0x18
    uint32_t cfg_starta_ret;        // +0x1C
    uint64_t cfg_ldata;             // +0x20
    uint64_t last_dblclk_hwnd;      // +0x28
    uint64_t last_dblclk_ldata;     // +0x30
    uint64_t state_cookie;          // +0x38
    CplEvent events[MAX_CPL_EVENTS];// +0x40..+0x240
    uint16_t startw_buf[32];        // +0x240..+0x280
    char     starta_buf[32];        // +0x280..+0x2A0
} CplState;

enum {
    CPL_MODE_VALID = 0,
    CPL_MODE_X86 = 1,
    CPL_MODE_NO_EXPORT = 2,
    CPL_MODE_WRONG_CASE = 3,
};

static CplState g_state;
static fn_def_window_proc_w g_def_wnd_proc = NULL;

static LRESULT CALLBACK test_wnd_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

static void put_u16(BYTE *p, uint16_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put_u32(BYTE *p, uint32_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
    p[2] = (BYTE)((v >> 16) & 0xFFu);
    p[3] = (BYTE)((v >> 24) & 0xFFu);
}

static void put_u64(BYTE *p, uint64_t v) {
    put_u32(p, (uint32_t)(v & 0xFFFFFFFFull));
    put_u32(p + 4, (uint32_t)(v >> 32));
}

static int wcopy(wchar_t *dst, size_t cap, const wchar_t *src) {
    size_t n = wcslen(src);
    if (n + 1u > cap) {
        return 0;
    }
    memcpy(dst, src, (n + 1u) * sizeof(wchar_t));
    return 1;
}

static int wappend(wchar_t *dst, size_t cap, const wchar_t *src) {
    size_t cur = wcslen(dst);
    size_t add = wcslen(src);
    if (cur + add + 1u > cap) {
        return 0;
    }
    memcpy(dst + cur, src, (add + 1u) * sizeof(wchar_t));
    return 1;
}

static int write_all_w(const wchar_t *path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok ? 1 : 0;
}

static void reset_state(
    uint32_t init_ret,
    uint32_t count_ret,
    uint32_t startw_ret,
    uint32_t starta_ret,
    uint64_t ldata,
    uint64_t cookie
) {
    memset(&g_state, 0, sizeof(g_state));
    g_state.cfg_init_ret = init_ret;
    g_state.cfg_count_ret = count_ret;
    g_state.cfg_startw_ret = startw_ret;
    g_state.cfg_starta_ret = starta_ret;
    g_state.cfg_ldata = ldata;
    g_state.state_cookie = cookie;
}

// Build a genuine standalone relocatable Win64 PE32+ Control Panel applet
// (0x800 bytes on disk, 0x4000 mapped: .text @0x1000, .rdata @0x2000,
// .data @0x3000):
//   - Pure RIP-relative leaf AMD64 code using only Win64 volatile registers.
//   - DllMain @ RVA 0x1000 increments state->attach_count / detach_count.
//   - CPlApplet @ RVA 0x1040 records every (hwnd, uMsg, lParam1, lParam2) into
//     state->events[], handles CPL_INIT(1), CPL_GETCOUNT(2), CPL_INQUIRE(3),
//     CPL_NEWINQUIRE(8) (dwSize=0x1DC, szName=L"Example390", szInfo=L"Example390Info"),
//     CPL_DBLCLK(5) (mutating dblclk_count/last_dblclk_*/state_cookie),
//     CPL_STARTWPARMSW(10) (capturing wide params), CPL_STARTWPARMSA(9)
//     (capturing ANSI params), CPL_STOP(6), and CPL_EXIT(7).
static void build_example_cpl(BYTE img[0x800], CplState *state_ptr, int mode) {
    memset(img, 0, 0x800);
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    int pe32_plus = (mode != CPL_MODE_X86);
    uint16_t machine = pe32_plus ? 0x8664u : 0x014Cu;
    uint16_t opt_size = pe32_plus ? 240u : 224u;

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, machine);
    put_u16(img + 0x86, 3u);
    put_u16(img + 0x94, opt_size);
    put_u16(img + 0x96, 0x2022u); // DLL | LARGE_ADDRESS_AWARE | EXECUTABLE_IMAGE

    size_t opt = 0x98;
    put_u16(img + opt + 0, pe32_plus ? 0x020Bu : 0x010Bu);
    put_u32(img + opt + 16, 0x1000u); // AddressOfEntryPoint (DllMain)
    if (pe32_plus) {
        put_u64(img + opt + 24, 0x180000000ull);
    } else {
        put_u32(img + opt + 28, 0x10000000u);
    }
    put_u32(img + opt + 32, 0x1000u); // SectionAlignment
    put_u32(img + opt + 36, 0x200u);  // FileAlignment
    put_u16(img + opt + 40, 6u);
    put_u16(img + opt + 48, 6u);
    put_u32(img + opt + 56, 0x4000u); // SizeOfImage
    put_u32(img + opt + 60, 0x200u);  // SizeOfHeaders
    put_u16(img + opt + 68, 3u);      // Subsystem = CUI
    put_u16(img + opt + 70, 0x0040u); // DYNAMIC_BASE
    if (pe32_plus) {
        put_u64(img + opt + 72, 0x100000ull);
        put_u64(img + opt + 80, 0x10000ull);
        put_u64(img + opt + 88, 0x100000ull);
        put_u64(img + opt + 96, 0x10000ull);
        put_u32(img + opt + 108, 16u);
        // DataDirectory[0]: Export Directory @ RVA 0x2000, size 0x80
        put_u32(img + opt + 112, 0x2000u);
        put_u32(img + opt + 116, 0x80u);
    } else {
        put_u32(img + opt + 92, 16u);
        put_u32(img + opt + 96, 0x2000u);
        put_u32(img + opt + 100, 0x80u);
    }

    size_t sh = opt + opt_size;
    // [0] .text @ RVA 0x1000, raw 0x200
    memcpy(img + sh, ".text", 5);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x1000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x200u);
    put_u32(img + sh + 36, 0x60000020u);
    // [1] .rdata @ RVA 0x2000, raw 0x400
    sh += 40;
    memcpy(img + sh, ".rdata", 6);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x2000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x400u);
    put_u32(img + sh + 36, 0x40000040u);
    // [2] .data @ RVA 0x3000, raw 0x600
    sh += 40;
    memcpy(img + sh, ".data", 5);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x3000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x600u);
    put_u32(img + sh + 36, 0xC0000040u);

    // .text at raw 0x200 (RVA 0x1000): pad with int3 (0xCC).
    memset(img + 0x200, 0xCC, 0x200);

    // RVA 0x1000: DllMain (reads [rip -> RVA 0x2080], tracks attach/detach, returns 1)
    static const BYTE code_dllmain[] = {
        0x48, 0x8B, 0x05, 0x79, 0x10, 0x00, 0x00, 0x48, 0x85, 0xC0, 0x74, 0x10,
        0x83, 0xFA, 0x01, 0x75, 0x04, 0xFF, 0x00, 0xEB, 0x07, 0x85, 0xD2, 0x75,
        0x03, 0xFF, 0x40, 0x04, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3,
    };
    memcpy(img + 0x200, code_dllmain, sizeof(code_dllmain));

    // RVA 0x1040: CPlApplet(rcx=hwnd, edx=uMsg, r8=lParam1, r9=lParam2)
    static const BYTE code_cpl_applet[] = {
        0x4C, 0x8B, 0x15, 0x39, 0x10, 0x00, 0x00, 0x4D, 0x85, 0xD2, 0x75, 0x03,
        0x31, 0xC0, 0xC3, 0x41, 0x8B, 0x42, 0x08, 0x83, 0xF8, 0x10, 0x73, 0x29,
        0x41, 0x89, 0xC3, 0xFF, 0xC0, 0x41, 0x89, 0x42, 0x08, 0x49, 0xC1, 0xE3,
        0x05, 0x4F, 0x8D, 0x5C, 0x1A, 0x40, 0x49, 0x89, 0x0B, 0x41, 0x89, 0x53,
        0x08, 0x41, 0xC7, 0x43, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x4D, 0x89, 0x43,
        0x10, 0x4D, 0x89, 0x4B, 0x18, 0x83, 0xFA, 0x01, 0x75, 0x05, 0x41, 0x8B,
        0x42, 0x10, 0xC3, 0x83, 0xFA, 0x02, 0x75, 0x05, 0x41, 0x8B, 0x42, 0x14,
        0xC3, 0x83, 0xFA, 0x03, 0x75, 0x1D, 0x4D, 0x85, 0xC9, 0x74, 0x15, 0x31,
        0xC0, 0x41, 0x89, 0x01, 0x41, 0x89, 0x41, 0x04, 0x41, 0x89, 0x41, 0x08,
        0x4D, 0x8B, 0x5A, 0x20, 0x4D, 0x89, 0x59, 0x0C, 0x31, 0xC0, 0xC3, 0x83,
        0xFA, 0x08, 0x75, 0x5B, 0x4D, 0x85, 0xC9, 0x74, 0x53, 0x41, 0xC7, 0x01,
        0xDC, 0x01, 0x00, 0x00, 0x31, 0xC0, 0x41, 0x89, 0x41, 0x04, 0x41, 0x89,
        0x41, 0x08, 0x4D, 0x8B, 0x5A, 0x20, 0x4D, 0x89, 0x59, 0x0C, 0x49, 0x89,
        0x41, 0x14, 0x4C, 0x8D, 0x1D, 0xAB, 0x0F, 0x00, 0x00, 0x31, 0xC9, 0x66,
        0x41, 0x8B, 0x04, 0x4B, 0x66, 0x41, 0x89, 0x44, 0x49, 0x1C, 0xFF, 0xC1,
        0x83, 0xF9, 0x0B, 0x72, 0xEE, 0x4C, 0x8D, 0x1D, 0xC0, 0x0F, 0x00, 0x00,
        0x31, 0xC9, 0x66, 0x41, 0x8B, 0x04, 0x4B, 0x66, 0x41, 0x89, 0x44, 0x49,
        0x5C, 0xFF, 0xC1, 0x83, 0xF9, 0x0F, 0x72, 0xEE, 0x31, 0xC0, 0xC3, 0x83,
        0xFA, 0x05, 0x75, 0x1D, 0x41, 0xFF, 0x42, 0x0C, 0x49, 0x89, 0x4A, 0x28,
        0x4D, 0x89, 0x4A, 0x30, 0x49, 0x8B, 0x42, 0x38, 0x4C, 0x31, 0xC8, 0x48,
        0xFF, 0xC0, 0x49, 0x89, 0x42, 0x38, 0x31, 0xC0, 0xC3, 0x83, 0xFA, 0x0A,
        0x75, 0x30, 0x4D, 0x85, 0xC9, 0x74, 0x26, 0x31, 0xC9, 0x66, 0x41, 0x8B,
        0x04, 0x49, 0x66, 0x41, 0x89, 0x84, 0x4A, 0x40, 0x02, 0x00, 0x00, 0x66,
        0x85, 0xC0, 0x74, 0x11, 0xFF, 0xC1, 0x83, 0xF9, 0x1F, 0x72, 0xE6, 0x66,
        0x41, 0xC7, 0x82, 0x7E, 0x02, 0x00, 0x00, 0x00, 0x00, 0x41, 0x8B, 0x42,
        0x18, 0xC3, 0x83, 0xFA, 0x09, 0x75, 0x2B, 0x4D, 0x85, 0xC9, 0x74, 0x21,
        0x31, 0xC9, 0x41, 0x8A, 0x04, 0x09, 0x41, 0x88, 0x84, 0x0A, 0x80, 0x02,
        0x00, 0x00, 0x84, 0xC0, 0x74, 0x0F, 0xFF, 0xC1, 0x83, 0xF9, 0x1F, 0x72,
        0xE9, 0x41, 0xC6, 0x82, 0x9F, 0x02, 0x00, 0x00, 0x00, 0x41, 0x8B, 0x42,
        0x1C, 0xC3, 0x31, 0xC0, 0xC3,
    };
    memcpy(img + 0x240, code_cpl_applet, sizeof(code_cpl_applet));

    // .rdata at raw 0x400 (RVA 0x2000): Export Directory
    size_t exp = 0x400;
    put_u32(img + exp + 12, 0x2040u); // Name
    put_u32(img + exp + 16, 1u);      // Base
    put_u32(img + exp + 20, 1u);      // NumberOfFunctions
    put_u32(img + exp + 24, 1u);      // NumberOfNames
    put_u32(img + exp + 28, 0x2028u); // AddressOfFunctions
    put_u32(img + exp + 32, 0x2030u); // AddressOfNames
    put_u32(img + exp + 36, 0x2038u); // AddressOfNameOrdinals

    put_u32(img + 0x428, 0x1040u);    // CPlApplet RVA
    put_u32(img + 0x430, 0x2050u);    // Export name RVA
    put_u16(img + 0x438, 0u);         // Ordinal index

    static const char dll_name[] = "example.cpl";
    const char *exp_name = "CPlApplet";
    if (mode == CPL_MODE_NO_EXPORT) {
        exp_name = "NotCPlApplet";
    } else if (mode == CPL_MODE_WRONG_CASE) {
        exp_name = "cplapplet";
    }
    memcpy(img + 0x440, dll_name, sizeof(dll_name));
    memcpy(img + 0x450, exp_name, strlen(exp_name) + 1u);

    // RVA 0x2080 (raw 0x480): in-process pointer to CplState.
    put_u64(img + 0x480, (uint64_t)(uintptr_t)state_ptr);

    // RVA 0x2090 (raw 0x490): L"Example390\0" (11 UTF-16 code units).
    static const uint16_t k_name[] = {
        'E', 'x', 'a', 'm', 'p', 'l', 'e', '3', '9', '0', 0
    };
    memcpy(img + 0x490, k_name, sizeof(k_name));

    // RVA 0x20C0 (raw 0x4C0): L"Example390Info\0" (15 UTF-16 code units).
    static const uint16_t k_info[] = {
        'E', 'x', 'a', 'm', 'p', 'l', 'e', '3', '9', '0', 'I', 'n', 'f', 'o', 0
    };
    memcpy(img + 0x4C0, k_info, sizeof(k_info));
}

static int check_sequence(const uint32_t *want, uint32_t count) {
    if (g_state.event_count != count) {
        fprintf(
            stderr,
            "CPL event count mismatch: got %u want %u\n",
            (unsigned)g_state.event_count,
            (unsigned)count
        );
        return 0;
    }
    for (uint32_t i = 0; i < count; i++) {
        if (g_state.events[i].msg != want[i]) {
            fprintf(
                stderr,
                "CPL event[%u] mismatch: got %u want %u\n",
                (unsigned)i,
                (unsigned)g_state.events[i].msg,
                (unsigned)want[i]
            );
            return 0;
        }
    }
    return 1;
}

static int check_props_clean(fn_get_prop_w pGetPropW, HWND hwnd) {
    return pGetPropW(hwnd, L"CPLName") == NULL &&
           pGetPropW(hwnd, L"AppletName") == NULL &&
           pGetPropW(hwnd, L"CPLFlags") == NULL;
}

static int check_standard_dblclk_run(
    fn_get_prop_w pGetPropW,
    HWND owner,
    const wchar_t *cpl_path,
    uint64_t ldata,
    uint64_t init_cookie
) {
    static const uint32_t k_want[7] = {
        CPL_MSG_INIT,
        CPL_MSG_GETCOUNT,
        CPL_MSG_INQUIRE,
        CPL_MSG_NEWINQUIRE,
        CPL_MSG_DBLCLK,
        CPL_MSG_STOP,
        CPL_MSG_EXIT,
    };
    if (!check_sequence(k_want, 7u)) {
        return 0;
    }
    // Retail shell32 passes hwnd=NULL for module/inquire/stop/exit and
    // hwnd=owner for CPL_DBLCLK.
    if (g_state.events[0].hwnd != 0 || g_state.events[0].lparam1 != 0 || g_state.events[0].lparam2 != 0) return 0;
    if (g_state.events[1].hwnd != 0 || g_state.events[1].lparam1 != 0 || g_state.events[1].lparam2 != 0) return 0;
    if (g_state.events[2].hwnd != 0 || g_state.events[2].lparam1 != 0 || g_state.events[2].lparam2 == 0) return 0;
    if (g_state.events[3].hwnd != 0 || g_state.events[3].lparam1 != 0 || g_state.events[3].lparam2 == 0) return 0;
    if (g_state.events[4].hwnd != (uint64_t)(uintptr_t)owner) return 0;
    if (g_state.events[4].lparam1 != 0 || g_state.events[4].lparam2 != ldata) return 0;
    if (g_state.events[5].hwnd != 0 || g_state.events[5].lparam1 != 0 || g_state.events[5].lparam2 != ldata) return 0;
    if (g_state.events[6].hwnd != 0 || g_state.events[6].lparam1 != 0 || g_state.events[6].lparam2 != 0) return 0;

    if (g_state.dblclk_count != 1u) return 0;
    if (g_state.last_dblclk_hwnd != (uint64_t)(uintptr_t)owner) return 0;
    if (g_state.last_dblclk_ldata != ldata) return 0;
    if (g_state.state_cookie != ((init_cookie ^ ldata) + 1ull)) return 0;
    if (!check_props_clean(pGetPropW, owner)) return 0;
    if (GetModuleHandleW(cpl_path) != NULL) return 0;
    if (GetModuleHandleW(L"example.cpl") != NULL) return 0;
    return 1;
}

int main(void) {
    // Verify CplState offsets assumed by the AMD64 CPlApplet machine code.
    CHECK(offsetof(CplState, attach_count) == 0x00u);
    CHECK(offsetof(CplState, detach_count) == 0x04u);
    CHECK(offsetof(CplState, event_count) == 0x08u);
    CHECK(offsetof(CplState, dblclk_count) == 0x0Cu);
    CHECK(offsetof(CplState, cfg_init_ret) == 0x10u);
    CHECK(offsetof(CplState, cfg_count_ret) == 0x14u);
    CHECK(offsetof(CplState, cfg_startw_ret) == 0x18u);
    CHECK(offsetof(CplState, cfg_starta_ret) == 0x1Cu);
    CHECK(offsetof(CplState, cfg_ldata) == 0x20u);
    CHECK(offsetof(CplState, last_dblclk_hwnd) == 0x28u);
    CHECK(offsetof(CplState, last_dblclk_ldata) == 0x30u);
    CHECK(offsetof(CplState, state_cookie) == 0x38u);
    CHECK(offsetof(CplState, events) == 0x40u);
    CHECK(sizeof(CplEvent) == 0x20u);
    CHECK(offsetof(CplState, startw_buf) == 0x240u);
    CHECK(offsetof(CplState, starta_buf) == 0x280u);

    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    CHECK(k32 && is_port_builtin(k32));

    HMODULE shell32 = LoadLibraryA("shell32.dll");
    HMODULE user32 = LoadLibraryA("user32.dll");
    CHECK(shell32 && is_port_builtin(shell32));
    CHECK(user32 && is_port_builtin(user32));

    fn_control_rundll_as_user_w pControlRunDLLAsUserW =
        (fn_control_rundll_as_user_w)(void *)GetProcAddress(shell32, "Control_RunDLLAsUserW");
    fn_register_class_w pRegisterClassW =
        (fn_register_class_w)(void *)GetProcAddress(user32, "RegisterClassW");
    fn_unregister_class_w pUnregisterClassW =
        (fn_unregister_class_w)(void *)GetProcAddress(user32, "UnregisterClassW");
    fn_create_window_ex_w pCreateWindowExW =
        (fn_create_window_ex_w)(void *)GetProcAddress(user32, "CreateWindowExW");
    fn_destroy_window pDestroyWindow =
        (fn_destroy_window)(void *)GetProcAddress(user32, "DestroyWindow");
    fn_get_prop_w pGetPropW =
        (fn_get_prop_w)(void *)GetProcAddress(user32, "GetPropW");
    g_def_wnd_proc =
        (fn_def_window_proc_w)(void *)GetProcAddress(user32, "DefWindowProcW");
    CHECK(pControlRunDLLAsUserW && pRegisterClassW && pUnregisterClassW);
    CHECK(pCreateWindowExW && pDestroyWindow && pGetPropW && g_def_wnd_proc);

    // Create a hidden guest owner window for retail SetPropW/RemovePropW and CPL_DBLCLK HWND.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *k_cls = L"ZeroCpl390OwnerClass";
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = test_wnd_proc;
    wc.hInstance = hinst;
    wc.lpszClassName = k_cls;
    CHECK(pRegisterClassW(&wc) != 0);

    HWND owner = pCreateWindowExW(
        0, k_cls, L"cpl390", WS_POPUP, 0, 0, 32, 32, NULL, NULL, hinst, NULL
    );
    CHECK(owner != NULL);

    // Prepare isolated guest C:\... directory strictly under GetTempPathW.
    wchar_t tmp_root[MAX_PATH];
    memset(tmp_root, 0, sizeof(tmp_root));
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96u);
    CHECK((tmp_root[0] == L'C' || tmp_root[0] == L'c') && tmp_root[1] == L':' && tmp_root[2] == L'\\');

    wchar_t base_dir[MAX_PATH];
    wchar_t space_dir[MAX_PATH];
    wchar_t cpl_dir[MAX_PATH];
    wchar_t cpl_path[MAX_PATH];
    wchar_t space_cpl_path[MAX_PATH];
    wchar_t missing_path[MAX_PATH];
    wchar_t bad_raw_path[MAX_PATH];
    wchar_t bad_x86_path[MAX_PATH];
    wchar_t bad_noexp_path[MAX_PATH];
    wchar_t bad_case_path[MAX_PATH];

    CHECK(wcopy(base_dir, MAX_PATH, tmp_root) && wappend(base_dir, MAX_PATH, L"cpl390_test"));
    CreateDirectoryW(base_dir, NULL);
    CHECK(wcopy(space_dir, MAX_PATH, base_dir) && wappend(space_dir, MAX_PATH, L"\\dir space"));
    CreateDirectoryW(space_dir, NULL);
    CHECK(wcopy(cpl_dir, MAX_PATH, base_dir) && wappend(cpl_dir, MAX_PATH, L"\\folder.cpl"));
    CreateDirectoryW(cpl_dir, NULL);

    CHECK(wcopy(cpl_path, MAX_PATH, base_dir) && wappend(cpl_path, MAX_PATH, L"\\example.cpl"));
    CHECK(wcopy(space_cpl_path, MAX_PATH, space_dir) && wappend(space_cpl_path, MAX_PATH, L"\\example.cpl"));
    CHECK(wcopy(missing_path, MAX_PATH, base_dir) && wappend(missing_path, MAX_PATH, L"\\missing.cpl"));
    CHECK(wcopy(bad_raw_path, MAX_PATH, base_dir) && wappend(bad_raw_path, MAX_PATH, L"\\bad_raw.cpl"));
    CHECK(wcopy(bad_x86_path, MAX_PATH, base_dir) && wappend(bad_x86_path, MAX_PATH, L"\\bad_x86.cpl"));
    CHECK(wcopy(bad_noexp_path, MAX_PATH, base_dir) && wappend(bad_noexp_path, MAX_PATH, L"\\bad_noexp.cpl"));
    CHECK(wcopy(bad_case_path, MAX_PATH, base_dir) && wappend(bad_case_path, MAX_PATH, L"\\bad_case.cpl"));

    // Write genuine AMD64 guest example.cpl and negative PE candidates.
    BYTE pe_buf[0x800];
    build_example_cpl(pe_buf, &g_state, CPL_MODE_VALID);
    CHECK(write_all_w(cpl_path, pe_buf, sizeof(pe_buf)));
    CHECK(write_all_w(space_cpl_path, pe_buf, sizeof(pe_buf)));

    static const BYTE k_garbage[] = "NOT_A_VALID_PE_CONTROL_PANEL_APPLET";
    CHECK(write_all_w(bad_raw_path, k_garbage, (DWORD)sizeof(k_garbage)));

    build_example_cpl(pe_buf, &g_state, CPL_MODE_X86);
    CHECK(write_all_w(bad_x86_path, pe_buf, sizeof(pe_buf)));

    build_example_cpl(pe_buf, &g_state, CPL_MODE_NO_EXPORT);
    CHECK(write_all_w(bad_noexp_path, pe_buf, sizeof(pe_buf)));

    build_example_cpl(pe_buf, &g_state, CPL_MODE_WRONG_CASE);
    CHECK(write_all_w(bad_case_path, pe_buf, sizeof(pe_buf)));

    // Guard page region (2 * 0x4000, second page PAGE_NOACCESS).
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(region != NULL);
    BYTE *guard = region + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // -----------------------------------------------------------------------
    // 1. Positive single-applet dispatch with explicit C:\...\example.cpl
    // -----------------------------------------------------------------------
    const uint64_t k_ldata1 = 0x1122334455667788ull;
    const uint64_t k_cookie1 = 0x0F1E2D3C4B5A6978ull;
    wchar_t cmd[MAX_PATH + 64];
    wchar_t cmd_copy[MAX_PATH + 64];
    CHECK(wcopy(cmd, MAX_PATH + 64, cpl_path));
    CHECK(wcopy(cmd_copy, MAX_PATH + 64, cmd));

    reset_state(1u, 1u, 0u, 0u, k_ldata1, k_cookie1);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    CHECK(g_state.attach_count >= 1u);
    CHECK(check_standard_dblclk_run(pGetPropW, owner, cpl_path, k_ldata1, k_cookie1));
    CHECK(wcscmp(cmd, cmd_copy) == 0); // Caller command line preserved unmodified.

    // 1b. Repeated invocation with fresh 64-bit lData proves clean teardown.
    const uint64_t k_ldata2 = 0xCAFEBABE13572468ull;
    const uint64_t k_cookie2 = 0x0102030405060708ull;
    reset_state(1u, 1u, 0u, 0u, k_ldata2, k_cookie2);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    CHECK(check_standard_dblclk_run(pGetPropW, owner, cpl_path, k_ldata2, k_cookie2));

    // 1c. Explicit @0 applet index syntax: C:\...\example.cpl,@0
    CHECK(wcopy(cmd, MAX_PATH + 64, cpl_path) && wappend(cmd, MAX_PATH + 64, L",@0"));
    reset_state(1u, 1u, 0u, 0u, k_ldata1, k_cookie1);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    CHECK(check_standard_dblclk_run(pGetPropW, owner, cpl_path, k_ldata1, k_cookie1));

    // 1d. Applet name selection (case-insensitive match against NEWCPLINFOW.szName):
    //     C:\...\example.cpl,example390
    CHECK(wcopy(cmd, MAX_PATH + 64, cpl_path) && wappend(cmd, MAX_PATH + 64, L",example390"));
    reset_state(1u, 1u, 0u, 0u, k_ldata2, k_cookie2);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    CHECK(check_standard_dblclk_run(pGetPropW, owner, cpl_path, k_ldata2, k_cookie2));

    // 1e. Quoted path with embedded space: "C:\...\dir space\example.cpl"
    CHECK(wcopy(cmd, MAX_PATH + 64, L"\""));
    CHECK(wappend(cmd, MAX_PATH + 64, space_cpl_path));
    CHECK(wappend(cmd, MAX_PATH + 64, L"\""));
    reset_state(1u, 1u, 0u, 0u, k_ldata1, k_cookie1);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    CHECK(check_standard_dblclk_run(pGetPropW, owner, space_cpl_path, k_ldata1, k_cookie1));

    // 1f. Unaligned (odd-byte address) LPWSTR command-line buffer.
    uint16_t unaligned_storage[MAX_PATH + 16];
    BYTE *unaligned_raw = (BYTE *)unaligned_storage;
    memset(unaligned_raw, 0xAA, sizeof(unaligned_storage));
    size_t path_bytes = (wcslen(cpl_path) + 1u) * sizeof(wchar_t);
    memcpy(unaligned_raw + 1, cpl_path, path_bytes);
    reset_state(1u, 1u, 0u, 0u, k_ldata2, k_cookie2);
    pControlRunDLLAsUserW(owner, hinst, (LPWSTR)(void *)(unaligned_raw + 1), SW_SHOWNORMAL);
    CHECK(check_standard_dblclk_run(pGetPropW, owner, cpl_path, k_ldata2, k_cookie2));

    // -----------------------------------------------------------------------
    // 2. Retail extra-parameter dispatch: CPL_STARTWPARMSW -> CPL_STARTWPARMSA
    //    -> CPL_DBLCLK fallback (shell32.dll 0x21fb6a..0x21fc8e)
    // -----------------------------------------------------------------------
    // 2a. CPL_STARTWPARMSW returns TRUE (1) -> skips STARTWPARMSA and DBLCLK.
    CHECK(wcopy(cmd, MAX_PATH + 64, cpl_path) && wappend(cmd, MAX_PATH + 64, L",@0,alpha"));
    reset_state(1u, 1u, 1u, 0u, k_ldata1, k_cookie1);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    {
        static const uint32_t k_want_w[7] = {
            CPL_MSG_INIT, CPL_MSG_GETCOUNT, CPL_MSG_INQUIRE, CPL_MSG_NEWINQUIRE,
            CPL_MSG_STARTWPARMSW, CPL_MSG_STOP, CPL_MSG_EXIT,
        };
        CHECK(check_sequence(k_want_w, 7u));
        CHECK(g_state.events[4].hwnd == (uint64_t)(uintptr_t)owner);
        CHECK(g_state.events[4].lparam1 == 0 && g_state.events[4].lparam2 != 0);
        CHECK(wcscmp((const wchar_t *)g_state.startw_buf, L"alpha") == 0);
        CHECK(g_state.dblclk_count == 0u);
        CHECK(check_props_clean(pGetPropW, owner));
        CHECK(GetModuleHandleW(cpl_path) == NULL);
    }

    // 2b. CPL_STARTWPARMSW returns FALSE (0), CPL_STARTWPARMSA returns TRUE (1).
    CHECK(wcopy(cmd, MAX_PATH + 64, cpl_path) && wappend(cmd, MAX_PATH + 64, L",,beta"));
    reset_state(1u, 1u, 0u, 1u, k_ldata1, k_cookie1);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    {
        static const uint32_t k_want_a[8] = {
            CPL_MSG_INIT, CPL_MSG_GETCOUNT, CPL_MSG_INQUIRE, CPL_MSG_NEWINQUIRE,
            CPL_MSG_STARTWPARMSW, CPL_MSG_STARTWPARMSA, CPL_MSG_STOP, CPL_MSG_EXIT,
        };
        CHECK(check_sequence(k_want_a, 8u));
        CHECK(g_state.events[4].hwnd == (uint64_t)(uintptr_t)owner);
        CHECK(g_state.events[5].hwnd == (uint64_t)(uintptr_t)owner);
        CHECK(wcscmp((const wchar_t *)g_state.startw_buf, L"beta") == 0);
        CHECK(strcmp(g_state.starta_buf, "beta") == 0);
        CHECK(g_state.dblclk_count == 0u);
        CHECK(check_props_clean(pGetPropW, owner));
        CHECK(GetModuleHandleW(cpl_path) == NULL);
    }

    // 2c. Both STARTWPARMSW and STARTWPARMSA return 0 -> falls back to CPL_DBLCLK.
    CHECK(wcopy(cmd, MAX_PATH + 64, cpl_path) && wappend(cmd, MAX_PATH + 64, L",@0,fallback"));
    reset_state(1u, 1u, 0u, 0u, k_ldata2, k_cookie2);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    {
        static const uint32_t k_want_fb[9] = {
            CPL_MSG_INIT, CPL_MSG_GETCOUNT, CPL_MSG_INQUIRE, CPL_MSG_NEWINQUIRE,
            CPL_MSG_STARTWPARMSW, CPL_MSG_STARTWPARMSA, CPL_MSG_DBLCLK,
            CPL_MSG_STOP, CPL_MSG_EXIT,
        };
        CHECK(check_sequence(k_want_fb, 9u));
        CHECK(g_state.events[6].hwnd == (uint64_t)(uintptr_t)owner);
        CHECK(g_state.events[6].lparam1 == 0 && g_state.events[6].lparam2 == k_ldata2);
        CHECK(wcscmp((const wchar_t *)g_state.startw_buf, L"fallback") == 0);
        CHECK(strcmp(g_state.starta_buf, "fallback") == 0);
        CHECK(g_state.dblclk_count == 1u);
        CHECK(g_state.state_cookie == ((k_cookie2 ^ k_ldata2) + 1ull));
        CHECK(check_props_clean(pGetPropW, owner));
        CHECK(GetModuleHandleW(cpl_path) == NULL);
    }

    // -----------------------------------------------------------------------
    // 3. Applet init failure / zero-count cleanup paths
    // -----------------------------------------------------------------------
    // 3a. CPL_INIT returns 0 -> immediate stop (no GETCOUNT/DBLCLK/EXIT) & unload.
    CHECK(wcopy(cmd, MAX_PATH + 64, cpl_path));
    reset_state(0u, 1u, 0u, 0u, k_ldata1, k_cookie1);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    {
        static const uint32_t k_want_init0[1] = { CPL_MSG_INIT };
        CHECK(check_sequence(k_want_init0, 1u));
        CHECK(g_state.dblclk_count == 0u);
        CHECK(check_props_clean(pGetPropW, owner));
        CHECK(GetModuleHandleW(cpl_path) == NULL);
    }

    // 3b. CPL_GETCOUNT returns 0 -> CPL_INIT, CPL_GETCOUNT, CPL_EXIT & unload.
    reset_state(1u, 0u, 0u, 0u, k_ldata1, k_cookie1);
    pControlRunDLLAsUserW(owner, hinst, cmd, SW_SHOWNORMAL);
    {
        static const uint32_t k_want_cnt0[3] = {
            CPL_MSG_INIT, CPL_MSG_GETCOUNT, CPL_MSG_EXIT,
        };
        CHECK(check_sequence(k_want_cnt0, 3u));
        CHECK(g_state.dblclk_count == 0u);
        CHECK(check_props_clean(pGetPropW, owner));
        CHECK(GetModuleHandleW(cpl_path) == NULL);
    }

    // -----------------------------------------------------------------------
    // 4. Rejection of malformed / invalid inputs (no CPlApplet dispatch,
    //    no crashes, no leaked loaded modules)
    // -----------------------------------------------------------------------
    wchar_t empty_cmd[4] = L"";
    wchar_t ws_cmd[8] = L"   \t  ";
    wchar_t unc_cmd[64] = L"\\\\server\\share\\example.cpl";

    // Guard-straddling unterminated wide string crossing into PAGE_NOACCESS.
    wchar_t *straddle = (wchar_t *)(void *)(guard - 4);
    straddle[0] = L'C';
    straddle[1] = L':';

    LPWSTR bad_cmds[] = {
        NULL,
        empty_cmd,
        ws_cmd,
        (LPWSTR)(void *)guard,
        straddle,
        missing_path,
        cpl_dir,
        unc_cmd,
        bad_raw_path,
        bad_x86_path,
        bad_noexp_path,
        bad_case_path,
    };

    for (size_t i = 0; i < sizeof(bad_cmds) / sizeof(bad_cmds[0]); i++) {
        reset_state(1u, 1u, 0u, 0u, k_ldata1, k_cookie1);
        pControlRunDLLAsUserW(owner, hinst, bad_cmds[i], SW_SHOWNORMAL);
        CHECK(g_state.event_count == 0u);
        CHECK(g_state.dblclk_count == 0u);
        CHECK(check_props_clean(pGetPropW, owner));
    }
    CHECK(GetModuleHandleW(bad_x86_path) == NULL);
    CHECK(GetModuleHandleW(bad_noexp_path) == NULL);
    CHECK(GetModuleHandleW(bad_case_path) == NULL);

    // Invalid non-NULL owner HWND must not dispatch CPL_DBLCLK or leak module.
    CHECK(wcopy(cmd, MAX_PATH + 64, cpl_path));
    reset_state(1u, 1u, 0u, 0u, k_ldata1, k_cookie1);
    pControlRunDLLAsUserW((HWND)(uintptr_t)0xDEADBEEFull, hinst, cmd, SW_SHOWNORMAL);
    CHECK(g_state.dblclk_count == 0u);
    CHECK(GetModuleHandleW(cpl_path) == NULL);
    CHECK(GetModuleHandleW(L"example.cpl") == NULL);

    // Cleanup all guest-local artifacts.
    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    CHECK(pDestroyWindow(owner));
    CHECK(pUnregisterClassW(k_cls, hinst));

    DeleteFileW(cpl_path);
    DeleteFileW(space_cpl_path);
    DeleteFileW(bad_raw_path);
    DeleteFileW(bad_x86_path);
    DeleteFileW(bad_noexp_path);
    DeleteFileW(bad_case_path);
    RemoveDirectoryW(space_dir);
    RemoveDirectoryW(cpl_dir);
    RemoveDirectoryW(base_dir);

    puts("PASS zero_cpl390");
    return 0;
}
