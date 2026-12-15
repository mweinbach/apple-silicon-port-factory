// Dynamic Win64 guest test for verified WS03 SP2 x64 shdocvw.dll ordinal-only
// (-noname) export #131 (SHCreateSplashScreen) and ISplashScreen / CIESplashScreen.
//
// Retail PE/PDB verification (WS03 SP2 x64 shdocvw.dll, RSDS F9D86C68FE0C4F86A53FCE957B1E68F62):
// - #131 SHCreateSplashScreen (RVA 0x118300): HRESULT WINAPI (ISplashScreen **ppss)
// - ??_7CIESplashScreen@@6B@ (RVA 0x3408): 5-slot ISplashScreen vtable
//   (QueryInterface, AddRef, Release, Show @ 0x2ce00, Dismiss @ 0x2d850)
// - IID_ISplashScreen {cb81a3cb-1039-11d1-ab74-00c04fc30936} (RVA 0x55fe8)
// - ShowSplashScreen (RVA 0x2d190) + s_WndProc (RVA 0x2d6f0): real RT_BITMAP
//   guest resource loaded into compatible DC, painted onto borderless centered
//   "CIESplashScreen" WS_EX_TOOLWINDOW, dismissed via WM_USER + WM_CLOSE or WM_TIMER.
//
// Strictly guest-local; restores temporary DLL file and guest registry policy.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define G_PAGE_STRIDE                0x4000u
#define G_LOAD_LIBRARY_AS_DATAFILE   0x00000002u

#define G_S_OK                       ((HRESULT)0x00000000L)
#define G_E_NOINTERFACE              ((HRESULT)0x80004002L)
#define G_E_POINTER                  ((HRESULT)0x80004003L)
#define G_E_UNEXPECTED               ((HRESULT)0x8000FFFFL)
#define G_E_OUTOFMEMORY              ((HRESULT)0x8007000EL)
#define G_E_INVALIDARG               ((HRESULT)0x80070057L)

#define G_GWL_STYLE                  (-16)
#define G_GWL_EXSTYLE                (-20)
#define G_SM_CXSCREEN                0
#define G_SM_CYSCREEN                1
#define G_PM_REMOVE                  0x0001u

#define G_WS_CLIPCHILDREN            0x02000000u
#define G_WS_EX_TOOLWINDOW           0x00000080u
#define G_WS_EX_LAYOUTRTL            0x00400000u
#define G_SPLASH_STRIPPED_STYLE_BITS 0x00CC0000u

#define G_WM_ACTIVATE                0x0006u
#define G_WM_ERASEBKGND              0x0014u
#define G_WM_NCDESTROY               0x0082u
#define G_WM_TIMER                   0x0113u

#define G_HKEY_CURRENT_USER          ((HKEY)(uintptr_t)0x80000001u)
#define G_KEY_READ                   0x00020019u
#define G_KEY_SET_VALUE              0x00000002u
#define G_REG_DWORD                  4u

#define G_RGB(r, g, b) \
    ((DWORD)(((DWORD)(BYTE)(r)) | ((DWORD)(BYTE)(g) << 8) | ((DWORD)(BYTE)(b) << 16)))

#define BIND(mod, type, name) \
    type p_##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p_##name != NULL)

static const GUID kIidIUnknown =
    { 0x00000000u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidISplashScreen =
    { 0xCB81A3CBu, 0x1039u, 0x11D1u, { 0xAB, 0x74, 0x00, 0xC0, 0x4F, 0xC3, 0x09, 0x36 } };
static const GUID kIidBogus =
    { 0x12345678u, 0x9ABCu, 0x4DEFu, { 0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07 } };

typedef struct ISplashScreenVtbl {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *Show)(void *self, HINSTANCE hinst, UINT iResId, UINT iResId256, HWND *phwnd);
    HRESULT (WINAPI *Dismiss)(void *self);
} ISplashScreenVtbl;

typedef struct ISplashScreenObj {
    const ISplashScreenVtbl *lpVtbl;
} ISplashScreenObj;

typedef HRESULT (WINAPI *fn_SHCreateSplashScreen)(void **ppss);

typedef BOOL    (WINAPI *fn_IsWindow)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef int     (WINAPI *fn_GetClassNameW)(HWND, LPWSTR, int);
typedef LONG    (WINAPI *fn_GetWindowLongW)(HWND, int);
typedef LONG_PTR (WINAPI *fn_GetWindowLongPtrW)(HWND, int);
typedef BOOL    (WINAPI *fn_GetClientRect)(HWND, RECT *);
typedef BOOL    (WINAPI *fn_GetWindowRect)(HWND, RECT *);
typedef int     (WINAPI *fn_GetSystemMetrics)(int);
typedef HDC     (WINAPI *fn_GetDC)(HWND);
typedef int     (WINAPI *fn_ReleaseDC)(HWND, HDC);
typedef BOOL    (WINAPI *fn_InvalidateRect)(HWND, const RECT *, BOOL);
typedef BOOL    (WINAPI *fn_UpdateWindow)(HWND);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_PeekMessageW)(MSG *, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *fn_DispatchMessageW)(const MSG *);
typedef DWORD   (WINAPI *fn_GetPixel)(HDC, int, int);

typedef LONG    (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG    (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegCloseKey)(HKEY);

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

static void write_rsrc_dir(BYTE *rsrc, size_t off, const uint32_t *ids, const uint32_t *subs, size_t n) {
    put_u16(rsrc + off + 14, (uint16_t)n);
    for (size_t i = 0; i < n; ++i) {
        size_t e = off + 16 + i * 8;
        put_u32(rsrc + e, ids[i]);
        put_u32(rsrc + e + 4, subs[i]);
    }
}

static void write_rsrc_leaf(BYTE *rsrc, size_t off, uint32_t data_rva, uint32_t data_size) {
    put_u32(rsrc + off, data_rva);
    put_u32(rsrc + off + 4, data_size);
}

// Build a genuine AMD64 PE32+ DLL (1:1 file offset == RVA) carrying RT_BITMAP resources:
//   #301: 24x16 24bpp bottom-up DIB with 4 distinct color quadrants
//   #302: 16x12 32bpp top-down DIB with distinct corner & fill pixels
//   #303: 12-byte truncated/corrupt DIB header
static int write_bitmap_guest_dll(WCHAR *out_path) {
    const size_t img_size = 0x5000u;
    const size_t rsrc_rva = 0x2000u;
    BYTE *img = (BYTE *)VirtualAlloc(NULL, img_size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!img) {
        return 0;
    }
    memset(img, 0, img_size);

    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // IMAGE_FILE_MACHINE_AMD64
    put_u16(img + 0x86, 2u);      // .text, .rsrc
    put_u32(img + 0x88, 0x67004380u);
    put_u16(img + 0x94, 0xF0u);   // SizeOfOptionalHeader
    put_u16(img + 0x96, 0x2022u); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE | DLL

    const size_t opt = 0x98u;
    put_u16(img + opt, 0x020Bu);          // PE32+
    put_u32(img + opt + 4, 0x1000u);      // SizeOfCode
    put_u32(img + opt + 8, 0x3000u);      // SizeOfInitializedData
    put_u32(img + opt + 16, 0x1000u);     // AddressOfEntryPoint
    put_u32(img + opt + 20, 0x1000u);     // BaseOfCode
    put_u64(img + opt + 24, 0x183000000ULL);
    put_u32(img + opt + 32, 0x1000u);     // SectionAlignment
    put_u32(img + opt + 36, 0x1000u);     // FileAlignment
    put_u16(img + opt + 40, 6u);
    put_u16(img + opt + 48, 6u);
    put_u32(img + opt + 56, (uint32_t)img_size); // SizeOfImage
    put_u32(img + opt + 60, 0x400u);      // SizeOfHeaders
    put_u16(img + opt + 68, 2u);          // GUI
    put_u16(img + opt + 70, 0x0160u);     // DYNAMIC_BASE | NX_COMPAT | HIGH_ENTROPY_VA
    put_u32(img + opt + 108, 16u);        // NumberOfRvaAndSizes
    // DataDirectory[2] = Resource Directory @ 0x2000 (size 0x3000)
    put_u32(img + opt + 112 + 16, (uint32_t)rsrc_rva);
    put_u32(img + opt + 112 + 20, 0x3000u);

    // Section 0: .text @ RVA 0x1000
    const size_t sec0 = opt + 0xF0u;
    memcpy(img + sec0, ".text", 5);
    put_u32(img + sec0 + 8, 0x1000u);
    put_u32(img + sec0 + 12, 0x1000u);
    put_u32(img + sec0 + 16, 0x1000u);
    put_u32(img + sec0 + 20, 0x1000u);
    put_u32(img + sec0 + 36, 0x60000020u); // CODE | EXECUTE | READ

    // Section 1: .rsrc @ RVA 0x2000
    const size_t sec1 = sec0 + 40u;
    memcpy(img + sec1, ".rsrc", 5);
    put_u32(img + sec1 + 8, 0x3000u);
    put_u32(img + sec1 + 12, (uint32_t)rsrc_rva);
    put_u32(img + sec1 + 16, 0x3000u);
    put_u32(img + sec1 + 20, (uint32_t)rsrc_rva);
    put_u32(img + sec1 + 36, 0x40000040u); // INITIALIZED_DATA | READ

    // DllMain @ 0x1000: mov eax, 1; ret
    static const BYTE kDllMain[] = { 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3 };
    memcpy(img + 0x1000u, kDllMain, sizeof(kDllMain));

    BYTE *rsrc = img + rsrc_rva;
    const uint32_t root_ids[1] = { 2u }; // RT_BITMAP
    const uint32_t root_subs[1] = { 0x80000040u };
    write_rsrc_dir(rsrc, 0x000u, root_ids, root_subs, 1u);

    const uint32_t name_ids[3] = { 301u, 302u, 303u };
    const uint32_t name_subs[3] = { 0x80000100u, 0x80000140u, 0x80000180u };
    write_rsrc_dir(rsrc, 0x040u, name_ids, name_subs, 3u);

    const uint32_t lang_id[1] = { 0x0409u };
    const uint32_t leaf_off_301[1] = { 0x200u };
    const uint32_t leaf_off_302[1] = { 0x220u };
    const uint32_t leaf_off_303[1] = { 0x240u };
    write_rsrc_dir(rsrc, 0x100u, lang_id, leaf_off_301, 1u);
    write_rsrc_dir(rsrc, 0x140u, lang_id, leaf_off_302, 1u);
    write_rsrc_dir(rsrc, 0x180u, lang_id, leaf_off_303, 1u);

    // Bitmap #301: 24x16 24bpp bottom-up DIB (stride = 72, total = 40 + 1152 = 1192)
    const size_t off301 = 0x300u;
    BYTE *b301 = rsrc + off301;
    put_u32(b301 + 0, 40u);
    put_u32(b301 + 4, 24u);
    put_u32(b301 + 8, 16u); // bottom-up
    put_u16(b301 + 12, 1u);
    put_u16(b301 + 14, 24u);
    BYTE *p301 = b301 + 40;
    for (int row = 0; row < 16; ++row) {
        int y = 15 - row;
        for (int x = 0; x < 24; ++x) {
            BYTE b, g, r;
            if (x < 12 && y < 8) {
                r = 0xD1; g = 0x22; b = 0x44;
            } else if (x >= 12 && y < 8) {
                r = 0x18; g = 0xA5; b = 0x3C;
            } else if (x < 12 && y >= 8) {
                r = 0x20; g = 0x55; b = 0xE2;
            } else {
                r = 0xF0; g = 0xC4; b = 0x10;
            }
            *p301++ = b;
            *p301++ = g;
            *p301++ = r;
        }
    }
    const uint32_t size301 = (uint32_t)(p301 - b301);
    write_rsrc_leaf(rsrc, 0x200u, (uint32_t)(rsrc_rva + off301), size301);

    // Bitmap #302: 16x12 32bpp top-down DIB (total = 40 + 768 = 808)
    const size_t off302 = 0x900u;
    BYTE *b302 = rsrc + off302;
    put_u32(b302 + 0, 40u);
    put_u32(b302 + 4, 16u);
    put_u32(b302 + 8, (uint32_t)(int32_t)-12); // top-down
    put_u16(b302 + 12, 1u);
    put_u16(b302 + 14, 32u);
    BYTE *p302 = b302 + 40;
    for (int y = 0; y < 12; ++y) {
        for (int x = 0; x < 16; ++x) {
            if (x == 0 && y == 0) {
                *p302++ = 0x99; *p302++ = 0x11; *p302++ = 0xEE; *p302++ = 0xFF;
            } else {
                *p302++ = 0xC8; *p302++ = 0x3B; *p302++ = 0x7A; *p302++ = 0xFF;
            }
        }
    }
    const uint32_t size302 = (uint32_t)(p302 - b302);
    write_rsrc_leaf(rsrc, 0x220u, (uint32_t)(rsrc_rva + off302), size302);

    // Bitmap #303: corrupt 12-byte truncated DIB
    const size_t off303 = 0xE00u;
    put_u32(rsrc + off303 + 0, 40u);
    put_u32(rsrc + off303 + 4, 4u);
    put_u32(rsrc + off303 + 8, 4u);
    write_rsrc_leaf(rsrc, 0x240u, (uint32_t)(rsrc_rva + off303), 12u);

    WCHAR temp[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    if (!n || n >= MAX_PATH - 16) {
        VirtualFree(img, 0, MEM_RELEASE);
        return 0;
    }
    if (!GetTempFileNameW(temp, L"spl", 0, out_path)) {
        VirtualFree(img, 0, MEM_RELEASE);
        return 0;
    }
    HANDLE h = CreateFileW(
        out_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        VirtualFree(img, 0, MEM_RELEASE);
        return 0;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, img, (DWORD)img_size, &written, NULL);
    CloseHandle(h);
    VirtualFree(img, 0, MEM_RELEASE);
    return ok && written == img_size;
}

static void pump_messages(fn_PeekMessageW peek_fn, fn_DispatchMessageW disp_fn, int limit) {
    MSG msg;
    for (int i = 0; i < limit; ++i) {
        memset(&msg, 0, sizeof(msg));
        if (!peek_fn(&msg, NULL, 0, 0, G_PM_REMOVE)) {
            break;
        }
        disp_fn(&msg);
    }
}

int main(void) {
    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE gdi32 = LoadLibraryW(L"gdi32.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(shdocvw && user32 && gdi32 && advapi32);

    // #131 must be private ordinal-only (absent from named exports).
    fn_SHCreateSplashScreen pSHCreateSplashScreen =
        (fn_SHCreateSplashScreen)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(131));
    CHECK(pSHCreateSplashScreen != NULL);
    CHECK(GetProcAddress(shdocvw, "SHCreateSplashScreen") == NULL);
    CHECK(GetProcAddress(shdocvw, "#131") == NULL);

    BIND(user32, fn_IsWindow, IsWindow);
    BIND(user32, fn_IsWindowVisible, IsWindowVisible);
    BIND(user32, fn_DestroyWindow, DestroyWindow);
    BIND(user32, fn_CreateWindowExW, CreateWindowExW);
    BIND(user32, fn_GetClassNameW, GetClassNameW);
    BIND(user32, fn_GetWindowLongW, GetWindowLongW);
    BIND(user32, fn_GetWindowLongPtrW, GetWindowLongPtrW);
    BIND(user32, fn_GetClientRect, GetClientRect);
    BIND(user32, fn_GetWindowRect, GetWindowRect);
    BIND(user32, fn_GetSystemMetrics, GetSystemMetrics);
    BIND(user32, fn_GetDC, GetDC);
    BIND(user32, fn_ReleaseDC, ReleaseDC);
    BIND(user32, fn_InvalidateRect, InvalidateRect);
    BIND(user32, fn_UpdateWindow, UpdateWindow);
    BIND(user32, fn_SendMessageW, SendMessageW);
    BIND(user32, fn_PeekMessageW, PeekMessageW);
    BIND(user32, fn_DispatchMessageW, DispatchMessageW);
    BIND(gdi32, fn_GetPixel, GetPixel);
    BIND(advapi32, fn_RegCreateKeyExW, RegCreateKeyExW);
    BIND(advapi32, fn_RegOpenKeyExW, RegOpenKeyExW);
    BIND(advapi32, fn_RegQueryValueExW, RegQueryValueExW);
    BIND(advapi32, fn_RegSetValueExW, RegSetValueExW);
    BIND(advapi32, fn_RegDeleteValueW, RegDeleteValueW);
    BIND(advapi32, fn_RegCloseKey, RegCloseKey);

    // Guard-page & read-only fixtures (0x4000 page stride on Apple Silicon).
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, G_PAGE_STRIDE * 3u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *rw_page = pages;
    BYTE *guard_page = pages + G_PAGE_STRIDE;
    BYTE *ro_page = pages + G_PAGE_STRIDE * 2u;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_page, G_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, G_PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // ---------------------------------------------------------------------
    // 1. Private COM creation, unaligned/guard/aliasing/tamper/stale checks
    // ---------------------------------------------------------------------
    CHECK(pSHCreateSplashScreen(NULL) == G_E_POINTER);
    CHECK(pSHCreateSplashScreen((void **)(void *)guard_page) == G_E_POINTER);
    CHECK(pSHCreateSplashScreen((void **)(void *)ro_page) == G_E_POINTER);
    CHECK(pSHCreateSplashScreen((void **)(void *)(guard_page - 4)) == G_E_POINTER);

    BYTE raw_out[16];
    memset(raw_out, 0xAA, sizeof(raw_out));
    void **odd_ppss = (void **)(void *)(raw_out + 1);
    CHECK(pSHCreateSplashScreen(odd_ppss) == G_S_OK);
    CHECK(raw_out[0] == 0xAA && raw_out[1 + sizeof(void *)] == 0xAA);
    ISplashScreenObj *ps = NULL;
    memcpy(&ps, raw_out + 1, sizeof(ps));
    CHECK(ps != NULL && ps->lpVtbl != NULL);

    // Reject output pointer overlapping live private COM header.
    CHECK(pSHCreateSplashScreen((void **)(void *)ps) == G_E_POINTER);

    // QueryInterface: IID_IUnknown, odd-aligned IID_ISplashScreen, aliased riid==ppv, errors.
    void *qi_out = (void *)(uintptr_t)0xDEADu;
    CHECK(ps->lpVtbl->QueryInterface(ps, &kIidIUnknown, &qi_out) == G_S_OK);
    CHECK(qi_out == (void *)ps);
    CHECK(ps->lpVtbl->Release(ps) == 1u);

    BYTE odd_iid_buf[24];
    BYTE odd_ppv_buf[16];
    memset(odd_iid_buf, 0x33, sizeof(odd_iid_buf));
    memset(odd_ppv_buf, 0x44, sizeof(odd_ppv_buf));
    memcpy(odd_iid_buf + 1, &kIidISplashScreen, sizeof(GUID));
    CHECK(ps->lpVtbl->QueryInterface(
              ps, (const GUID *)(void *)(odd_iid_buf + 1), (void **)(void *)(odd_ppv_buf + 1)) ==
          G_S_OK);
    CHECK(odd_ppv_buf[0] == 0x44 && odd_ppv_buf[1 + sizeof(void *)] == 0x44);
    memcpy(&qi_out, odd_ppv_buf + 1, sizeof(qi_out));
    CHECK(qi_out == (void *)ps);
    CHECK(ps->lpVtbl->Release(ps) == 1u);

    // Aliased riid == ppv (odd-aligned).
    memcpy(odd_iid_buf + 3, &kIidISplashScreen, sizeof(GUID));
    CHECK(ps->lpVtbl->QueryInterface(
              ps, (const GUID *)(void *)(odd_iid_buf + 3), (void **)(void *)(odd_iid_buf + 3)) ==
          G_S_OK);
    memcpy(&qi_out, odd_iid_buf + 3, sizeof(qi_out));
    CHECK(qi_out == (void *)ps);
    CHECK(ps->lpVtbl->Release(ps) == 1u);

    qi_out = (void *)(uintptr_t)0xBEEFu;
    CHECK(ps->lpVtbl->QueryInterface(ps, &kIidBogus, &qi_out) == G_E_NOINTERFACE);
    CHECK(qi_out == NULL);

    qi_out = (void *)(uintptr_t)0xBEEFu;
    CHECK(ps->lpVtbl->QueryInterface(ps, NULL, &qi_out) == G_E_POINTER);
    CHECK(qi_out == NULL);
    qi_out = (void *)(uintptr_t)0xBEEFu;
    CHECK(ps->lpVtbl->QueryInterface(ps, (const GUID *)(void *)guard_page, &qi_out) == G_E_POINTER);
    CHECK(qi_out == NULL);
    CHECK(ps->lpVtbl->QueryInterface(ps, &kIidISplashScreen, NULL) == G_E_POINTER);
    CHECK(ps->lpVtbl->QueryInterface(ps, &kIidISplashScreen, (void **)(void *)guard_page) ==
          G_E_POINTER);
    CHECK(ps->lpVtbl->QueryInterface(ps, &kIidISplashScreen, (void **)(void *)ps) == G_E_POINTER);

    // Tamper detection on a separate instance + stale post-release check.
    void *tamper_raw = NULL;
    CHECK(pSHCreateSplashScreen(&tamper_raw) == G_S_OK && tamper_raw != NULL);
    ISplashScreenObj *tamper = (ISplashScreenObj *)tamper_raw;
    const ISplashScreenVtbl *vt = tamper->lpVtbl;
    uintptr_t orig_vt = (uintptr_t)vt;
    uintptr_t bad_vt = orig_vt ^ 0x10u;
    memcpy(tamper_raw, &bad_vt, sizeof(bad_vt));
    CHECK(vt->AddRef(tamper_raw) == 0u);
    CHECK(vt->QueryInterface(tamper_raw, &kIidISplashScreen, &qi_out) == G_E_INVALIDARG);
    HWND dummy_hwnd = NULL;
    CHECK(vt->Show(tamper_raw, NULL, 301u, 302u, &dummy_hwnd) == G_E_INVALIDARG);
    CHECK(vt->Dismiss(tamper_raw) == G_E_INVALIDARG);
    CHECK(vt->Release(tamper_raw) == 0u);
    memcpy(tamper_raw, &orig_vt, sizeof(orig_vt));
    CHECK(vt->AddRef(tamper_raw) == 2u);
    CHECK(vt->Release(tamper_raw) == 1u);
    CHECK(vt->Release(tamper_raw) == 0u);
    // Stale pointer after final Release.
    CHECK(vt->AddRef(tamper_raw) == 0u);
    CHECK(vt->Dismiss(tamper_raw) == G_E_INVALIDARG);
    CHECK(vt->Show(tamper_raw, NULL, 301u, 302u, &dummy_hwnd) == G_E_INVALIDARG);

    // ---------------------------------------------------------------------
    // 2. Build & load genuine AMD64 PE32+ guest bitmap DLL
    // ---------------------------------------------------------------------
    WCHAR dll_path[MAX_PATH];
    memset(dll_path, 0, sizeof(dll_path));
    CHECK(write_bitmap_guest_dll(dll_path));

    HMODULE h_res_dll = LoadLibraryW(dll_path);
    CHECK(h_res_dll != NULL);

    // ---------------------------------------------------------------------
    // 3. Reject unsupported modes (no fake UI / no OEM fallback)
    // ---------------------------------------------------------------------
    CHECK(ps->lpVtbl->Show(ps, h_res_dll, 301u, 302u, NULL) == G_E_INVALIDARG);
    CHECK(ps->lpVtbl->Show(ps, h_res_dll, 301u, 302u, (HWND *)(void *)guard_page) == G_E_POINTER);
    CHECK(ps->lpVtbl->Show(ps, h_res_dll, 301u, 302u, (HWND *)(void *)ro_page) == G_E_POINTER);
    CHECK(ps->lpVtbl->Show(ps, h_res_dll, 301u, 302u, (HWND *)(void *)ps) == G_E_POINTER);

    // Null hInstance must NOT load OEM bitmap 32754.
    HWND bad_hwnd = (HWND)(uintptr_t)0x1111u;
    CHECK(ps->lpVtbl->Show(ps, NULL, 32754u, 32754u, &bad_hwnd) == G_E_UNEXPECTED);
    CHECK(bad_hwnd == NULL);

    // shdocvw.dll self-splash (including -1 sentinel) must fail cleanly without fake UI.
    bad_hwnd = (HWND)(uintptr_t)0x2222u;
    CHECK(ps->lpVtbl->Show(ps, shdocvw, 0x151u, 0x150u, &bad_hwnd) == G_E_UNEXPECTED);
    CHECK(bad_hwnd == NULL);
    bad_hwnd = (HWND)(uintptr_t)0x2222u;
    CHECK(ps->lpVtbl->Show(ps, shdocvw, 0xFFFFFFFFu, 0xFFFFFFFFu, &bad_hwnd) == G_E_UNEXPECTED);
    CHECK(bad_hwnd == NULL);

    // Unmapped/invalid hInstance (guard page), zero/-1/out-of-range/missing/corrupt resource IDs.
    bad_hwnd = (HWND)(uintptr_t)0x3333u;
    CHECK(ps->lpVtbl->Show(ps, (HINSTANCE)(void *)guard_page, 301u, 302u, &bad_hwnd) ==
          G_E_UNEXPECTED);
    CHECK(bad_hwnd == NULL);

    static const UINT kBadIds[] = { 0u, 0xFFFFFFFFu, 0x0001012Du, 999u, 303u };
    for (size_t i = 0; i < sizeof(kBadIds) / sizeof(kBadIds[0]); ++i) {
        bad_hwnd = (HWND)(uintptr_t)0x4444u;
        CHECK(ps->lpVtbl->Show(ps, h_res_dll, kBadIds[i], 302u, &bad_hwnd) == G_E_UNEXPECTED);
        CHECK(bad_hwnd == NULL);
    }

    // REST_NOSPLASH policy restriction blocks Show cleanly; restore previous HKCU state.
    static const WCHAR kPolicyKey[] =
        L"Software\\Policies\\Microsoft\\Internet Explorer\\Infodelivery\\Restrictions";
    static const WCHAR kNoSplashVal[] = L"NoSplash";
    int had_prev_val = 0;
    DWORD prev_type = 0;
    DWORD prev_val = 0;
    DWORD prev_len = sizeof(prev_val);
    HKEY hk_old = NULL;
    if (p_RegOpenKeyExW(G_HKEY_CURRENT_USER, kPolicyKey, 0, G_KEY_READ, &hk_old) == 0) {
        if (p_RegQueryValueExW(
                hk_old, kNoSplashVal, NULL, &prev_type, (BYTE *)&prev_val, &prev_len) == 0) {
            had_prev_val = 1;
        }
        p_RegCloseKey(hk_old);
    }

    HKEY hk_pol = NULL;
    CHECK(p_RegCreateKeyExW(
              G_HKEY_CURRENT_USER, kPolicyKey, 0, NULL, 0, G_KEY_SET_VALUE, NULL, &hk_pol, NULL) ==
          0);
    DWORD one = 1u;
    CHECK(p_RegSetValueExW(hk_pol, kNoSplashVal, 0, G_REG_DWORD, (const BYTE *)&one, 4u) == 0);

    bad_hwnd = (HWND)(uintptr_t)0x5555u;
    CHECK(ps->lpVtbl->Show(ps, h_res_dll, 301u, 302u, &bad_hwnd) == G_E_UNEXPECTED);
    CHECK(bad_hwnd == NULL);

    if (had_prev_val) {
        CHECK(p_RegSetValueExW(
                  hk_pol, kNoSplashVal, 0, prev_type, (const BYTE *)&prev_val, prev_len) == 0);
    } else {
        p_RegDeleteValueW(hk_pol, kNoSplashVal);
    }
    CHECK(p_RegCloseKey(hk_pol) == 0);

    // ---------------------------------------------------------------------
    // 4. Genuine guest bitmap #301 -> live painted window -> dismissal
    // ---------------------------------------------------------------------
    BYTE raw_hwnd[16];
    memset(raw_hwnd, 0x77, sizeof(raw_hwnd));
    CHECK(ps->lpVtbl->Show(ps, h_res_dll, 301u, 302u, (HWND *)(void *)(raw_hwnd + 1)) == G_S_OK);
    CHECK(raw_hwnd[0] == 0x77 && raw_hwnd[1 + sizeof(HWND)] == 0x77);
    HWND hwnd = NULL;
    memcpy(&hwnd, raw_hwnd + 1, sizeof(hwnd));
    CHECK(hwnd != NULL);
    CHECK(p_IsWindow(hwnd));
    CHECK(p_IsWindowVisible(hwnd));

    // Verify class name, window style, centered bitmap geometry, and opaque slot 0.
    WCHAR cls_name[32];
    memset(cls_name, 0, sizeof(cls_name));
    int cls_len = p_GetClassNameW(hwnd, cls_name, 32);
    CHECK(cls_len == 15 && wcscmp(cls_name, L"CIESplashScreen") == 0);

    DWORD ex_style = (DWORD)p_GetWindowLongW(hwnd, G_GWL_EXSTYLE);
    CHECK((ex_style & G_WS_EX_TOOLWINDOW) != 0u);
    CHECK((ex_style & G_WS_EX_LAYOUTRTL) == 0u);

    DWORD style = (DWORD)p_GetWindowLongW(hwnd, G_GWL_STYLE);
    CHECK((style & G_SPLASH_STRIPPED_STYLE_BITS) == 0u);

    LONG_PTR slot0 = p_GetWindowLongPtrW(hwnd, 0);
    CHECK(slot0 != 0 && (uintptr_t)slot0 != (uintptr_t)ps);

    RECT client_rc;
    RECT win_rc;
    memset(&client_rc, 0, sizeof(client_rc));
    memset(&win_rc, 0, sizeof(win_rc));
    CHECK(p_GetClientRect(hwnd, &client_rc));
    CHECK(client_rc.left == 0 && client_rc.top == 0 && client_rc.right == 24 &&
          client_rc.bottom == 16);
    CHECK(p_GetWindowRect(hwnd, &win_rc));
    int cx_screen = p_GetSystemMetrics(G_SM_CXSCREEN);
    int cy_screen = p_GetSystemMetrics(G_SM_CYSCREEN);
    CHECK(win_rc.left == (cx_screen - 24) / 2);
    CHECK(win_rc.top == (cy_screen - 16) / 2);
    CHECK(win_rc.right - win_rc.left == 24 && win_rc.bottom - win_rc.top == 16);

    // Verify genuine painted pixels of bitmap #301 on the live window DC.
    HDC hdc = p_GetDC(hwnd);
    CHECK(hdc != NULL);
    CHECK(p_GetPixel(hdc, 1, 1) == G_RGB(0xD1, 0x22, 0x44));
    CHECK(p_GetPixel(hdc, 22, 1) == G_RGB(0x18, 0xA5, 0x3C));
    CHECK(p_GetPixel(hdc, 1, 14) == G_RGB(0x20, 0x55, 0xE2));
    CHECK(p_GetPixel(hdc, 22, 14) == G_RGB(0xF0, 0xC4, 0x10));
    CHECK(p_ReleaseDC(hwnd, hdc) == 1);

    // Repaint path preserves exact guest bitmap pixels.
    CHECK(p_InvalidateRect(hwnd, NULL, TRUE));
    CHECK(p_UpdateWindow(hwnd));
    hdc = p_GetDC(hwnd);
    CHECK(hdc != NULL);
    CHECK(p_GetPixel(hdc, 1, 1) == G_RGB(0xD1, 0x22, 0x44));
    CHECK(p_GetPixel(hdc, 22, 14) == G_RGB(0xF0, 0xC4, 0x10));
    CHECK(p_ReleaseDC(hwnd, hdc) == 1);

    // While live, second Show returns S_OK without creating another window.
    HWND untouched = (HWND)(uintptr_t)0xCAFEu;
    CHECK(ps->lpVtbl->Show(ps, h_res_dll, 302u, 301u, &untouched) == G_S_OK);
    CHECK(untouched == (HWND)(uintptr_t)0xCAFEu);

    // Forged direct CreateWindowExW for CIESplashScreen is rejected.
    CHECK(p_CreateWindowExW(
              G_WS_EX_TOOLWINDOW, L"CIESplashScreen", NULL, G_WS_CLIPCHILDREN,
              0, 0, 24, 16, NULL, NULL, NULL, NULL) == NULL);

    // Synthetic WM_NCDESTROY does not detach live window.
    p_SendMessageW(hwnd, G_WM_NCDESTROY, 0, 0);
    CHECK(p_IsWindow(hwnd));
    CHECK(p_GetWindowLongPtrW(hwnd, 0) == slot0);

    // WM_ACTIVATE(WA_INACTIVE) returns 0.
    CHECK(p_SendMessageW(hwnd, G_WM_ACTIVATE, 0, 0) == 0);

    // Dismiss hides immediately, clears slot 0, and posts WM_CLOSE.
    CHECK(ps->lpVtbl->Dismiss(ps) == G_S_OK);
    CHECK(!p_IsWindowVisible(hwnd));
    CHECK(p_GetWindowLongPtrW(hwnd, 0) == 0);
    CHECK(ps->lpVtbl->Dismiss(ps) == G_S_OK); // idempotent

    pump_messages(p_PeekMessageW, p_DispatchMessageW, 16);
    CHECK(!p_IsWindow(hwnd));
    CHECK(ps->lpVtbl->Release(ps) == 0u);

    // ---------------------------------------------------------------------
    // 5. Second lifetime: LOAD_LIBRARY_AS_DATAFILE + bitmap #302 + WM_TIMER
    // ---------------------------------------------------------------------
    HMODULE h_datafile = LoadLibraryExW(dll_path, NULL, G_LOAD_LIBRARY_AS_DATAFILE);
    CHECK(h_datafile != NULL);

    void *ps2_raw = NULL;
    CHECK(pSHCreateSplashScreen(&ps2_raw) == G_S_OK && ps2_raw != NULL);
    ISplashScreenObj *ps2 = (ISplashScreenObj *)ps2_raw;

    HWND hwnd2 = NULL;
    CHECK(ps2->lpVtbl->Show(ps2, h_datafile, 302u, 301u, &hwnd2) == G_S_OK);
    CHECK(hwnd2 != NULL && p_IsWindow(hwnd2) && p_IsWindowVisible(hwnd2));
    CHECK(p_GetClientRect(hwnd2, &client_rc));
    CHECK(client_rc.right == 16 && client_rc.bottom == 12);

    HDC hdc2 = p_GetDC(hwnd2);
    CHECK(hdc2 != NULL);
    CHECK(p_GetPixel(hdc2, 0, 0) == G_RGB(0xEE, 0x11, 0x99));
    CHECK(p_GetPixel(hdc2, 8, 6) == G_RGB(0x7A, 0x3B, 0xC8));
    CHECK(p_ReleaseDC(hwnd2, hdc2) == 1);

    // WM_TIMER ID 1 posts WM_CLOSE and destroys window on dispatch.
    CHECK(p_SendMessageW(hwnd2, G_WM_TIMER, 1u, 0) == 0);
    pump_messages(p_PeekMessageW, p_DispatchMessageW, 16);
    CHECK(!p_IsWindow(hwnd2));

    // Dismiss after destruction is a safe no-op.
    CHECK(ps2->lpVtbl->Dismiss(ps2) == G_S_OK);
    CHECK(ps2->lpVtbl->Release(ps2) == 0u);

    // ---------------------------------------------------------------------
    // 6. Third lifetime: COM Release before DestroyWindow cleans GDI safely
    // ---------------------------------------------------------------------
    void *ps3_raw = NULL;
    CHECK(pSHCreateSplashScreen(&ps3_raw) == G_S_OK && ps3_raw != NULL);
    ISplashScreenObj *ps3 = (ISplashScreenObj *)ps3_raw;
    HWND hwnd3 = NULL;
    CHECK(ps3->lpVtbl->Show(ps3, h_res_dll, 301u, 302u, &hwnd3) == G_S_OK);
    CHECK(hwnd3 != NULL && p_IsWindow(hwnd3));
    CHECK(ps3->lpVtbl->Release(ps3) == 0u);

    HDC hdc3 = p_GetDC(hwnd3);
    CHECK(hdc3 != NULL);
    p_SendMessageW(hwnd3, G_WM_ERASEBKGND, (WPARAM)hdc3, 0);
    CHECK(p_ReleaseDC(hwnd3, hdc3) == 1);
    CHECK(p_DestroyWindow(hwnd3));
    CHECK(!p_IsWindow(hwnd3));

    // ---------------------------------------------------------------------
    // 7. Bounded PrivateComTable allocation cap (64 live max)
    // ---------------------------------------------------------------------
    void *pool[64];
    memset(pool, 0, sizeof(pool));
    for (int i = 0; i < 64; ++i) {
        CHECK(pSHCreateSplashScreen(&pool[i]) == G_S_OK && pool[i] != NULL);
    }
    void *overflow = (void *)(uintptr_t)0x9999u;
    CHECK(pSHCreateSplashScreen(&overflow) == G_E_OUTOFMEMORY);
    CHECK(overflow == NULL);
    for (int i = 0; i < 64; ++i) {
        ISplashScreenObj *o = (ISplashScreenObj *)pool[i];
        CHECK(o->lpVtbl->Release(o) == 0u);
    }

    (void)rw_page;
    CHECK(FreeLibrary(h_datafile));
    CHECK(FreeLibrary(h_res_dll));
    CHECK(DeleteFileW(dll_path));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(advapi32));
    CHECK(FreeLibrary(gdi32));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(shdocvw));

    puts("PASS zero_splash438");
    return 0;
}
