// Dynamic Win64 guest checks for verified retail shlwapi.dll ordinal-only
// (-noname) export:
//   #383 ZoneConfigureW
// Strictly guest-local; creates and removes its own temp directory and
// synthetic inetcpl.cpl PE32+ test module, and drives a genuine modal
// comctl32!PropertySheetW session with one real CreatePropertySheetPageW
// (PSP_DLGINDIRECT | PSP_USETITLE) page.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define INTERNET_MAX_URL_LEN_LOCAL  0x824u
#define MAX_ZONE_PAGES_LOCAL        16u
#define IEPSF_CONFIGURE_ZONES_LOCAL 0x100u
#define PSH_PROPTITLE_LOCAL         0x1u
#define IDS_ZONE_CAPTION_LOCAL      0x11Au

#define PSP_DLGINDIRECT_LOCAL       0x00000001u
#define PSP_USETITLE_LOCAL          0x00000008u
#define PROPSHEETPAGEW_V1_SIZE_LOCAL 0x48u

#define PSN_SETACTIVE_LOCAL         ((UINT)(0u - 200u))
#define PSN_KILLACTIVE_LOCAL        ((UINT)(0u - 201u))
#define PSN_APPLY_LOCAL             ((UINT)(0u - 202u))
#define PSNRET_NOERROR_LOCAL        0
#define DWLP_MSGRESULT_LOCAL        0

#define ZONE_PAGE_LPARAM            ((LPARAM)0x2850CAFEu)

typedef void (WINAPI *zone_configure_w_fn)(HWND, LPCWSTR);
typedef BOOL (WINAPI *add_prop_sheet_page_fn)(uintptr_t, LPARAM);
typedef uintptr_t (WINAPI *create_psp_w_fn)(const void *);
typedef BOOL (WINAPI *destroy_psp_fn)(uintptr_t);

typedef struct {
    DWORD   cbSize;
    DWORD   dwFlags;
    LPCWSTR pszUrl;
    BYTE    reserved[48];
} IEPROPSHEETINFO_LOCAL;

_Static_assert(sizeof(IEPROPSHEETINFO_LOCAL) == 0x40, "IEPROPSHEETINFO size");
_Static_assert(offsetof(IEPROPSHEETINFO_LOCAL, cbSize) == 0x00, "cbSize offset");
_Static_assert(offsetof(IEPROPSHEETINFO_LOCAL, dwFlags) == 0x04, "dwFlags offset");
_Static_assert(offsetof(IEPROPSHEETINFO_LOCAL, pszUrl) == 0x08, "pszUrl offset");

typedef struct {
    DWORD      dwSize;
    DWORD      dwFlags;
    HWND       hwndParent;
    HINSTANCE  hInstance;
    uintptr_t  hIcon;
    uintptr_t  pszCaption;
    UINT       nPages;
    UINT       padPages;
    uintptr_t  nStartPage;
    uintptr_t *phpage;
    uintptr_t  pfnCallback;
    uintptr_t  hbmWatermark;
    uintptr_t  hplWatermark;
    uintptr_t  hbmHeader;
} PROPSHEETHEADERW_LOCAL;

_Static_assert(sizeof(PROPSHEETHEADERW_LOCAL) == 0x60, "PROPSHEETHEADERW size");
_Static_assert(offsetof(PROPSHEETHEADERW_LOCAL, dwSize) == 0x00, "dwSize offset");
_Static_assert(offsetof(PROPSHEETHEADERW_LOCAL, dwFlags) == 0x04, "dwFlags offset");
_Static_assert(offsetof(PROPSHEETHEADERW_LOCAL, hwndParent) == 0x08, "hwndParent offset");
_Static_assert(offsetof(PROPSHEETHEADERW_LOCAL, hInstance) == 0x10, "hInstance offset");
_Static_assert(offsetof(PROPSHEETHEADERW_LOCAL, pszCaption) == 0x20, "pszCaption offset");
_Static_assert(offsetof(PROPSHEETHEADERW_LOCAL, nPages) == 0x28, "nPages offset");
_Static_assert(offsetof(PROPSHEETHEADERW_LOCAL, nStartPage) == 0x30, "nStartPage offset");
_Static_assert(offsetof(PROPSHEETHEADERW_LOCAL, phpage) == 0x38, "phpage offset");

typedef struct {
    DWORD     dwSize;
    DWORD     dwFlags;
    HINSTANCE hInstance;
    uintptr_t pResource;
    uintptr_t hIcon;
    LPCWSTR   pszTitle;
    DLGPROC   pfnDlgProc;
    LPARAM    lParam;
    uintptr_t pfnCallback;
    UINT     *pcRefParent;
    LPCWSTR   pszHeaderTitle;
    LPCWSTR   pszHeaderSubTitle;
    HANDLE    hActCtx;
    uintptr_t hbmHeader;
} PROPSHEETPAGEW_LOCAL;

_Static_assert(sizeof(PROPSHEETPAGEW_LOCAL) == 0x68, "PROPSHEETPAGEW size");
_Static_assert(offsetof(PROPSHEETPAGEW_LOCAL, dwSize) == 0x00, "PSP.dwSize");
_Static_assert(offsetof(PROPSHEETPAGEW_LOCAL, dwFlags) == 0x04, "PSP.dwFlags");
_Static_assert(offsetof(PROPSHEETPAGEW_LOCAL, hInstance) == 0x08, "PSP.hInstance");
_Static_assert(offsetof(PROPSHEETPAGEW_LOCAL, pResource) == 0x10, "PSP.pResource");
_Static_assert(offsetof(PROPSHEETPAGEW_LOCAL, pszTitle) == 0x20, "PSP.pszTitle");
_Static_assert(offsetof(PROPSHEETPAGEW_LOCAL, pfnDlgProc) == 0x28, "PSP.pfnDlgProc");
_Static_assert(offsetof(PROPSHEETPAGEW_LOCAL, lParam) == 0x30, "PSP.lParam");
_Static_assert(offsetof(PROPSHEETPAGEW_LOCAL, pcRefParent) == 0x40, "PSP.pcRefParent");

typedef struct {
    HWND      hwndFrom;
    uintptr_t idFrom;
    UINT      code;
    DWORD     pad0;
} NMHDR_LOCAL;

typedef struct {
    NMHDR_LOCAL hdr;
    LPARAM      lParam;
} PSHNOTIFY_LOCAL;

_Static_assert(sizeof(NMHDR_LOCAL) == 24, "NMHDR size");
_Static_assert(offsetof(NMHDR_LOCAL, hwndFrom) == 0, "NMHDR.hwndFrom");
_Static_assert(offsetof(NMHDR_LOCAL, idFrom) == 8, "NMHDR.idFrom");
_Static_assert(offsetof(NMHDR_LOCAL, code) == 16, "NMHDR.code");
_Static_assert(sizeof(PSHNOTIFY_LOCAL) == 32, "PSHNOTIFY size");
_Static_assert(offsetof(PSHNOTIFY_LOCAL, lParam) == 24, "PSHNOTIFY.lParam");

typedef struct {
    DWORD style;
    DWORD dwExtendedStyle;
    WORD  cdit;
    short x;
    short y;
    short cx;
    short cy;
    WORD  menu;
    WORD  windowClass;
    WCHAR title[6];
} ZONE_PAGE_DLGTEMPLATE;

static const ZONE_PAGE_DLGTEMPLATE G_ZONE_PAGE_DLGTEMPLATE = {
    WS_CHILD | DS_CONTROL,
    0u,
    0u,
    0, 0, 220, 120,
    0u,
    0u,
    { L'Z', L'o', L'n', L'e', L's', 0 }
};

static const WCHAR G_ZONE_PAGE_TITLE[] = L"Zone Security";

typedef struct {
    DWORD     init_count;
    DWORD     setactive_count;
    DWORD     killactive_count;
    DWORD     apply_count;
    int       posted_ok;
    int       setactive_after_init;
    int       apply_after_setactive;
    int       cpl_live_in_init;
    int       cpl_live_in_apply;
    HWND      page_hwnd;
    HWND      parent_hwnd;
    HWND      setactive_hwnd_from;
    HWND      apply_hwnd_from;
    DWORD     init_psp_dw_size;
    DWORD     init_psp_flags;
    LPARAM    init_psp_lparam;
    LPARAM    apply_lparam;
} PageCapture;

typedef struct {
    DWORD                  attach_count;
    DWORD                  call_count;
    int                    add_modal_page;
    int                    test_cap_on_scratch;
    int                    cpl_live_during_call;
    add_prop_sheet_page_fn got_pfn_add;
    void                  *got_arg3;
    void                  *got_arg4;
    IEPROPSHEETINFO_LOCAL  iepsi;
    PROPSHEETHEADERW_LOCAL psh_before;
    WCHAR                  url_copy[INTERNET_MAX_URL_LEN_LOCAL];
    uintptr_t              created_page;
    BOOL                   add_result;
    UINT                   pages_after;
    uintptr_t              recorded_page;
    BOOL                   scratch_add_results[17];
    BOOL                   foreign_header_result;
    BOOL                   duplicate_result;
    UINT                   scratch_pages_after;
    int                    scratch_handles_match;
    int                    scratch_all_destroyed;
    BOOL                   null_lparam_result;
} ZoneCapture;

static HINSTANCE       g_exe_hinst = NULL;
static create_psp_w_fn g_create_psp_w = NULL;
static destroy_psp_fn  g_destroy_psp = NULL;
static ZoneCapture     g_cap;
static PageCapture     g_page;

static void reset_capture(int add_modal_page, int test_cap_on_scratch) {
    DWORD attaches = g_cap.attach_count;
    memset(&g_cap, 0, sizeof(g_cap));
    memset(&g_page, 0, sizeof(g_page));
    g_cap.attach_count = attaches;
    g_cap.add_modal_page = add_modal_page;
    g_cap.test_cap_on_scratch = test_cap_on_scratch;
}

static INT_PTR CALLBACK zone_page_dlgproc(HWND hwnd, UINT uMsg, WPARAM wParam, LPARAM lParam) {
    (void)wParam;
    if (uMsg == WM_INITDIALOG) {
        g_page.init_count++;
        g_page.page_hwnd = hwnd;
        g_page.parent_hwnd = GetParent(hwnd);
        g_page.cpl_live_in_init = (GetModuleHandleW(L"inetcpl.cpl") != NULL) ? 1 : 0;
        if (lParam != 0) {
            BYTE psp_v1[PROPSHEETPAGEW_V1_SIZE_LOCAL];
            memcpy(psp_v1, (const void *)(uintptr_t)lParam, sizeof(psp_v1));
            memcpy(&g_page.init_psp_dw_size, psp_v1 + offsetof(PROPSHEETPAGEW_LOCAL, dwSize), sizeof(DWORD));
            memcpy(&g_page.init_psp_flags, psp_v1 + offsetof(PROPSHEETPAGEW_LOCAL, dwFlags), sizeof(DWORD));
            memcpy(&g_page.init_psp_lparam, psp_v1 + offsetof(PROPSHEETPAGEW_LOCAL, lParam), sizeof(LPARAM));
        }
        return TRUE;
    }
    if (uMsg == WM_NOTIFY && lParam != 0) {
        PSHNOTIFY_LOCAL n;
        memcpy(&n, (const void *)(uintptr_t)lParam, sizeof(n));
        HWND parent = GetParent(hwnd);
        if (n.hdr.code == PSN_SETACTIVE_LOCAL) {
            g_page.setactive_count++;
            g_page.setactive_hwnd_from = n.hdr.hwndFrom;
            if (g_page.init_count > 0u && g_page.apply_count == 0u) {
                g_page.setactive_after_init = 1;
            }
            SetWindowLongPtrW(hwnd, DWLP_MSGRESULT_LOCAL, 0);
            if (!g_page.posted_ok && parent != NULL) {
                g_page.posted_ok = PostMessageW(parent, WM_COMMAND, (WPARAM)IDOK, 0) ? 1 : 0;
            }
            return TRUE;
        }
        if (n.hdr.code == PSN_KILLACTIVE_LOCAL) {
            g_page.killactive_count++;
            SetWindowLongPtrW(hwnd, DWLP_MSGRESULT_LOCAL, 0);
            return TRUE;
        }
        if (n.hdr.code == PSN_APPLY_LOCAL) {
            g_page.apply_count++;
            g_page.apply_hwnd_from = n.hdr.hwndFrom;
            g_page.apply_lparam = n.lParam;
            g_page.cpl_live_in_apply = (GetModuleHandleW(L"inetcpl.cpl") != NULL) ? 1 : 0;
            if (g_page.setactive_count > 0u) {
                g_page.apply_after_setactive = 1;
            }
            SetWindowLongPtrW(hwnd, DWLP_MSGRESULT_LOCAL, PSNRET_NOERROR_LOCAL);
            return TRUE;
        }
    }
    return FALSE;
}

static uintptr_t create_zone_prop_page(LPARAM page_lparam) {
    if (!g_create_psp_w) {
        return 0u;
    }
    PROPSHEETPAGEW_LOCAL psp;
    memset(&psp, 0, sizeof(psp));
    psp.dwSize = (DWORD)sizeof(psp);
    psp.dwFlags = PSP_DLGINDIRECT_LOCAL | PSP_USETITLE_LOCAL;
    psp.hInstance = g_exe_hinst;
    psp.pResource = (uintptr_t)&G_ZONE_PAGE_DLGTEMPLATE;
    psp.pszTitle = G_ZONE_PAGE_TITLE;
    psp.pfnDlgProc = zone_page_dlgproc;
    psp.lParam = page_lparam;
    return g_create_psp_w(&psp);
}

static BOOL WINAPI fake_inetcpl_dllmain(HINSTANCE hinst, DWORD reason, LPVOID reserved) {
    (void)hinst;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        g_cap.attach_count++;
    }
    return TRUE;
}

static HRESULT WINAPI fake_add_internet_prop_sheets_ex(
    add_prop_sheet_page_fn pfn_add,
    LPARAM lparam,
    void *arg3,
    void *arg4,
    const IEPROPSHEETINFO_LOCAL *iepsi
) {
    g_cap.call_count++;
    g_cap.cpl_live_during_call = (GetModuleHandleW(L"inetcpl.cpl") != NULL) ? 1 : 0;
    g_cap.got_pfn_add = pfn_add;
    g_cap.got_arg3 = arg3;
    g_cap.got_arg4 = arg4;

    if (iepsi) {
        memcpy(&g_cap.iepsi, iepsi, sizeof(g_cap.iepsi));
        if (iepsi->pszUrl) {
            size_t i = 0;
            for (; i + 1 < INTERNET_MAX_URL_LEN_LOCAL && iepsi->pszUrl[i] != 0; i++) {
                g_cap.url_copy[i] = iepsi->pszUrl[i];
            }
            g_cap.url_copy[i] = 0;
        }
    }

    PROPSHEETHEADERW_LOCAL *psh = (PROPSHEETHEADERW_LOCAL *)(uintptr_t)lparam;
    if (psh) {
        memcpy(&g_cap.psh_before, psh, sizeof(g_cap.psh_before));

        if (g_cap.test_cap_on_scratch && pfn_add && g_create_psp_w && g_destroy_psp) {
            uintptr_t scratch_slots[MAX_ZONE_PAGES_LOCAL];
            uintptr_t created[17];
            PROPSHEETHEADERW_LOCAL scratch_psh;
            memset(scratch_slots, 0, sizeof(scratch_slots));
            memset(created, 0, sizeof(created));
            memset(&scratch_psh, 0, sizeof(scratch_psh));
            scratch_psh.dwSize = (DWORD)sizeof(scratch_psh);
            scratch_psh.phpage = scratch_slots;

            int match = 1;
            int all_destroyed = 1;
            for (UINT i = 0; i < 17u; i++) {
                created[i] = create_zone_prop_page((LPARAM)(ZONE_PAGE_LPARAM + (LPARAM)i));
                if (created[i] == 0u) {
                    match = 0;
                    all_destroyed = 0;
                    continue;
                }
                if (i == 0) {
                    g_cap.foreign_header_result = pfn_add(created[i], (LPARAM)(uintptr_t)&scratch_psh);
                }
                g_cap.scratch_add_results[i] = pfn_add(created[i], lparam);
                if (i < MAX_ZONE_PAGES_LOCAL && psh->phpage[i] != created[i]) {
                    match = 0;
                }
            }
            g_cap.scratch_pages_after = psh->nPages;
            g_cap.scratch_handles_match = match;
            // The callback takes ownership of accepted pages only.
            for (UINT i = 0; i < 17u; i++) {
                if (created[i] && !g_cap.scratch_add_results[i] && !g_destroy_psp(created[i]))
                    all_destroyed = 0;
            }
            g_cap.scratch_all_destroyed = all_destroyed;
        }

        if (g_cap.add_modal_page && pfn_add) {
            uintptr_t hpage = create_zone_prop_page(ZONE_PAGE_LPARAM);
            g_cap.created_page = hpage;
            if (hpage != 0u) {
                g_cap.add_result = pfn_add(hpage, lparam);
                g_cap.duplicate_result = pfn_add(hpage, lparam);
                g_cap.null_lparam_result = pfn_add(hpage, 0);
                if (!g_cap.add_result && g_destroy_psp) {
                    g_destroy_psp(hpage);
                }
            }
        }

        g_cap.pages_after = psh->nPages;
        if (psh->nPages > 0u && psh->phpage) {
            g_cap.recorded_page = psh->phpage[0];
            // Guest changes to the exposed header must not change the
            // private page collection passed to the modal dialog.
            psh->nPages = 0xffffffffu;
            psh->phpage = (uintptr_t *)(uintptr_t)1;
        }
    }
    return S_OK;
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
    put_u32(p, (uint32_t)(v & 0xFFFFFFFFu));
    put_u32(p + 4, (uint32_t)(v >> 32));
}

// Emits: movabs rax, target; jmp rax (12 bytes; preserves all Win64 args/RSP).
static void emit_tail_jump(BYTE *dst, uint64_t target) {
    dst[0] = 0x48u;
    dst[1] = 0xB8u;
    put_u64(dst + 2, target);
    dst[10] = 0xFFu;
    dst[11] = 0xE0u;
}

static int write_inetcpl_test_dll(LPCWSTR path) {
    BYTE *img = (BYTE *)VirtualAlloc(NULL, 0x3000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!img) {
        return 0;
    }
    memset(img, 0, 0x3000u);

    // DOS & PE32+ headers (1:1 file offset == RVA layout).
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3Cu, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84u, 0x8664u); // AMD64
    put_u16(img + 0x86u, 2u);      // .text, .rdata
    put_u32(img + 0x88u, 0x67002850u);
    put_u16(img + 0x94u, 0xF0u);   // SizeOfOptionalHeader
    put_u16(img + 0x96u, 0x2022u); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE | DLL

    const size_t opt = 0x98u;
    put_u16(img + opt, 0x020Bu);          // PE32+
    put_u32(img + opt + 16u, 0x1000u);    // AddressOfEntryPoint = DllMain
    put_u32(img + opt + 20u, 0x1000u);    // BaseOfCode
    put_u64(img + opt + 24u, 0x182100000ULL);
    put_u32(img + opt + 32u, 0x1000u);    // SectionAlignment
    put_u32(img + opt + 36u, 0x1000u);    // FileAlignment
    put_u16(img + opt + 40u, 6u);
    put_u16(img + opt + 48u, 6u);
    put_u32(img + opt + 56u, 0x3000u);    // SizeOfImage
    put_u32(img + opt + 60u, 0x400u);     // SizeOfHeaders
    put_u16(img + opt + 68u, 3u);         // CUI
    put_u16(img + opt + 70u, 0x0160u);    // DYNAMIC_BASE | NX_COMPAT | HIGH_ENTROPY_VA
    put_u32(img + opt + 108u, 16u);       // NumberOfRvaAndSizes
    // DataDirectory[0] = Export Directory @ 0x2000 (size 0xA0)
    put_u32(img + opt + 112u, 0x2000u);
    put_u32(img + opt + 116u, 0xA0u);

    // Section 0: .text @ RVA 0x1000
    const size_t sec0 = opt + 0xF0u;
    memcpy(img + sec0, ".text", 5);
    put_u32(img + sec0 + 8u, 0x1000u);
    put_u32(img + sec0 + 12u, 0x1000u);
    put_u32(img + sec0 + 16u, 0x1000u);
    put_u32(img + sec0 + 20u, 0x1000u);
    put_u32(img + sec0 + 36u, 0x60000020u); // CODE | EXECUTE | READ

    // Section 1: .rdata @ RVA 0x2000
    const size_t sec1 = sec0 + 40u;
    memcpy(img + sec1, ".rdata", 6);
    put_u32(img + sec1 + 8u, 0x1000u);
    put_u32(img + sec1 + 12u, 0x2000u);
    put_u32(img + sec1 + 16u, 0x1000u);
    put_u32(img + sec1 + 20u, 0x2000u);
    put_u32(img + sec1 + 36u, 0x40000040u); // INITIALIZED_DATA | READ

    emit_tail_jump(img + 0x1000u, (uint64_t)(uintptr_t)&fake_inetcpl_dllmain);
    emit_tail_jump(img + 0x1020u, (uint64_t)(uintptr_t)&fake_add_internet_prop_sheets_ex);

    // Export Directory @ 0x2000: 1 named export "AddInternetPropertySheetsEx" -> 0x1020
    put_u32(img + 0x2000u + 12u, 0x2060u); // Name RVA
    put_u32(img + 0x2000u + 16u, 1u);      // Base = 1
    put_u32(img + 0x2000u + 20u, 1u);      // NumberOfFunctions = 1
    put_u32(img + 0x2000u + 24u, 1u);      // NumberOfNames = 1
    put_u32(img + 0x2000u + 28u, 0x2040u); // AddressOfFunctions
    put_u32(img + 0x2000u + 32u, 0x2048u); // AddressOfNames
    put_u32(img + 0x2000u + 36u, 0x2050u); // AddressOfNameOrdinals
    put_u32(img + 0x2040u, 0x1020u);
    put_u32(img + 0x2048u, 0x2080u);
    put_u16(img + 0x2050u, 0u);
    memcpy(img + 0x2060u, "inetcpl.cpl", 12);
    memcpy(img + 0x2080u, "AddInternetPropertySheetsEx", 28);

    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    int ok = 0;
    if (h != INVALID_HANDLE_VALUE) {
        DWORD written = 0;
        ok = WriteFile(h, img, 0x3000u, &written, NULL) && written == 0x3000u;
        CloseHandle(h);
    }
    VirtualFree(img, 0, MEM_RELEASE);
    return ok;
}

int main(void) {
    g_exe_hinst = GetModuleHandleW(NULL);
    CHECK(g_exe_hinst != NULL);

    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    CHECK(shlwapi != NULL);
    CHECK(is_port_builtin(shlwapi));

    HMODULE comctl32 = LoadLibraryW(L"comctl32.dll");
    CHECK(comctl32 != NULL);
    CHECK(is_port_builtin(comctl32));

    g_create_psp_w = (create_psp_w_fn)(void *)GetProcAddress(comctl32, "CreatePropertySheetPageW");
    g_destroy_psp = (destroy_psp_fn)(void *)GetProcAddress(comctl32, "DestroyPropertySheetPage");
    CHECK(g_create_psp_w != NULL);
    CHECK(g_destroy_psp != NULL);

    // #383 ZoneConfigureW is ordinal-only (-noname).
    zone_configure_w_fn p_zone_configure_w =
        (zone_configure_w_fn)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(383));
    CHECK(p_zone_configure_w != NULL);
    CHECK(GetProcAddress(shlwapi, "ZoneConfigureW") == NULL);

    HWND owner = CreateWindowExW(
        0, L"Static", L"ZoneOwner", WS_POPUP,
        0, 0, 200, 120, NULL, NULL, g_exe_hinst, NULL
    );
    CHECK(owner != NULL);
    CHECK(IsWindowEnabled(owner));

    // 1. Without inetcpl.cpl present, ZoneConfigureW returns cleanly.
    CHECK(GetModuleHandleW(L"inetcpl.cpl") == NULL);
    p_zone_configure_w(owner, L"https://example.invalid/missing");
    CHECK(GetModuleHandleW(L"inetcpl.cpl") == NULL);

    // Prepare isolated temp directory containing synthetic inetcpl.cpl.
    WCHAR tmp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);

    WCHAR tmp_dir[MAX_PATH];
    WCHAR cpl_path[MAX_PATH];
    int dn = swprintf(tmp_dir, MAX_PATH, L"%lszero_path285_%lu", tmp_root, (unsigned long)GetCurrentProcessId());
    CHECK(dn > 0 && dn < MAX_PATH - 20);
    CreateDirectoryW(tmp_dir, NULL);
    int pn = swprintf(cpl_path, MAX_PATH, L"%ls\\inetcpl.cpl", tmp_dir);
    CHECK(pn > 0 && pn < MAX_PATH);
    CHECK(write_inetcpl_test_dll(cpl_path));
    CHECK(SetDllDirectoryW(tmp_dir));

    // Allocate 2x16 KiB pages so the second page is a guard page on Apple Silicon.
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 0x8000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old_prot = 0;
    CHECK(pages != NULL);
    CHECK(VirtualProtect(pages + 0x4000u, 0x4000u, PAGE_NOACCESS, &old_prot));

    // 2. NULL and guard-page URLs fail cleanly without invoking inetcpl.cpl.
    reset_capture(1, 0);
    SetLastError(0);
    p_zone_configure_w(owner, NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(g_cap.call_count == 0u);
    CHECK(g_page.init_count == 0u);

    pages[0x3FFCu] = 'h';
    pages[0x3FFDu] = 0;
    pages[0x3FFEu] = 'i';
    pages[0x3FFFu] = 0;
    SetLastError(0);
    p_zone_configure_w(owner, (LPCWSTR)(const void *)(pages + 0x3FFCu));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(g_cap.call_count == 0u);
    CHECK(g_page.init_count == 0u);

    // 3. Unaligned URL + one valid guest CreatePropertySheetPageW (PSP_DLGINDIRECT | PSP_USETITLE):
    //    verify exact retail ABI, modal PropertySheetW lifecycle (WM_INITDIALOG ->
    //    PSN_SETACTIVE -> PostMessageW parent WM_COMMAND IDOK -> PSN_APPLY), and FreeLibrary.
    static const WCHAR kUrl[] = L"https://example.invalid/zones?id=285";
    BYTE odd_url[sizeof(kUrl) + 2];
    memset(odd_url, 0x5Au, sizeof(odd_url));
    memcpy(odd_url + 1, kUrl, sizeof(kUrl));

    reset_capture(1, 0);
    p_zone_configure_w(owner, (LPCWSTR)(const void *)(odd_url + 1));

    CHECK(g_cap.attach_count == 1u);
    CHECK(g_cap.call_count == 1u);
    CHECK(g_cap.cpl_live_during_call == 1);
    CHECK(GetModuleHandleW(L"inetcpl.cpl") == NULL);
    CHECK(IsWindowEnabled(owner));
    CHECK(g_cap.got_pfn_add != NULL);
    CHECK(g_cap.got_arg3 == NULL && g_cap.got_arg4 == NULL);
    CHECK(g_cap.iepsi.cbSize == 0x40u);
    CHECK(g_cap.iepsi.dwFlags == IEPSF_CONFIGURE_ZONES_LOCAL);
    CHECK(wcscmp(g_cap.url_copy, kUrl) == 0);
    CHECK(g_cap.psh_before.dwSize == 0x60u);
    CHECK(g_cap.psh_before.dwFlags == PSH_PROPTITLE_LOCAL);
    CHECK(g_cap.psh_before.hwndParent == owner);
    CHECK(g_cap.psh_before.hInstance == (HINSTANCE)shlwapi);
    CHECK(g_cap.psh_before.pszCaption == IDS_ZONE_CAPTION_LOCAL);
    CHECK(g_cap.psh_before.nPages == 0u);
    CHECK(g_cap.psh_before.nStartPage == 0u);
    CHECK(g_cap.psh_before.phpage != NULL);
    CHECK(g_cap.created_page != 0u);
    CHECK(g_cap.add_result == TRUE);
    CHECK(g_cap.duplicate_result == FALSE && g_cap.null_lparam_result == FALSE);
    CHECK(g_destroy_psp(g_cap.created_page) == FALSE);
    CHECK(g_cap.pages_after == 1u);
    CHECK(g_cap.recorded_page == g_cap.created_page);

    CHECK(g_page.init_count == 1u);
    CHECK(g_page.page_hwnd != NULL);
    CHECK(g_page.parent_hwnd != NULL);
    CHECK(g_page.parent_hwnd != g_page.page_hwnd);
    CHECK(g_page.parent_hwnd != owner);
    CHECK(g_page.cpl_live_in_init == 1);
    CHECK(g_page.init_psp_dw_size >= PROPSHEETPAGEW_V1_SIZE_LOCAL);
    CHECK((g_page.init_psp_flags & (PSP_DLGINDIRECT_LOCAL | PSP_USETITLE_LOCAL)) ==
          (PSP_DLGINDIRECT_LOCAL | PSP_USETITLE_LOCAL));
    CHECK(g_page.init_psp_lparam == ZONE_PAGE_LPARAM);
    CHECK(g_page.setactive_count == 1u);
    CHECK(g_page.setactive_after_init == 1);
    CHECK(g_page.setactive_hwnd_from == g_page.parent_hwnd);
    CHECK(g_page.posted_ok == 1);
    CHECK(g_page.apply_count == 1u);
    CHECK(g_page.apply_after_setactive == 1);
    CHECK(g_page.apply_hwnd_from == g_page.parent_hwnd);
    CHECK(g_page.cpl_live_in_apply == 1);

    // 4. Overlong URL (> 2083 UTF-16 units) with NULL owner: verify truncation,
    //    modal execution for one real page.
    WCHAR long_url[2202];
    for (size_t i = 0; i < 2200; i++) {
        long_url[i] = L'a';
    }
    long_url[2200] = L'Z';
    long_url[2201] = 0;

    reset_capture(1, 0);
    p_zone_configure_w(NULL, long_url);

    CHECK(g_cap.call_count == 1u);
    CHECK(GetModuleHandleW(L"inetcpl.cpl") == NULL);
    CHECK(wcslen(g_cap.url_copy) == INTERNET_MAX_URL_LEN_LOCAL - 1u);
    for (size_t i = 0; i < INTERNET_MAX_URL_LEN_LOCAL - 1u; i++) {
        CHECK(g_cap.url_copy[i] == L'a');
    }
    CHECK(g_cap.url_copy[INTERNET_MAX_URL_LEN_LOCAL - 1u] == 0);
    CHECK(g_cap.created_page != 0u && g_cap.add_result == TRUE && g_cap.pages_after == 1u);
    CHECK(g_page.init_count == 1u && g_page.setactive_count == 1u);
    CHECK(g_page.posted_ok == 1 && g_page.apply_count == 1u);
    CHECK(g_page.setactive_hwnd_from == g_page.parent_hwnd);
    CHECK(g_page.apply_hwnd_from == g_page.parent_hwnd);

    // Only the original CPL callback context may accept pages. A multi-page
    // sheet exceeds this runtime's modal subset and must release its pages.
    reset_capture(0, 1);
    p_zone_configure_w(NULL, long_url);
    CHECK(g_cap.foreign_header_result == FALSE);
    for (UINT i = 0; i < MAX_ZONE_PAGES_LOCAL; i++) {
        CHECK(g_cap.scratch_add_results[i] == TRUE);
    }
    CHECK(g_cap.scratch_add_results[16] == FALSE);
    CHECK(g_cap.scratch_pages_after == MAX_ZONE_PAGES_LOCAL);
    CHECK(g_cap.scratch_handles_match == 1);
    CHECK(g_cap.scratch_all_destroyed == 1);
    CHECK(g_cap.recorded_page && !g_destroy_psp(g_cap.recorded_page));
    CHECK(g_page.init_count == 0u);

    // 5. Zero added pages takes the no-pages fallback branch cleanly and frees inetcpl.cpl.
    reset_capture(0, 0);
    p_zone_configure_w(owner, L"http://intranet.local/");
    CHECK(g_cap.call_count == 1u);
    CHECK(g_cap.pages_after == 0u);
    CHECK(g_page.init_count == 0u && g_page.setactive_count == 0u && g_page.apply_count == 0u);
    CHECK(GetModuleHandleW(L"inetcpl.cpl") == NULL);

    CHECK(DestroyWindow(owner));
    CHECK(SetDllDirectoryW(NULL));
    DeleteFileW(cpl_path);
    RemoveDirectoryW(tmp_dir);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(FreeLibrary(comctl32));
    CHECK(FreeLibrary(shlwapi));

    puts("PASS zero_path285");
    return 0;
}
