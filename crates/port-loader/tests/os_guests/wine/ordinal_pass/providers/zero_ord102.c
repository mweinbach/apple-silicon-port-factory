// Dynamic Win64 guest checks for verified historical retail shlwapi.dll
// ordinal-only (-noname) exports:
//   #246 StopWatch_CheckMsg
//   #248 StopWatch_MarkSameFrameStart
//   #251 StopWatch_DispatchTime
//   #253 StopWatchExA
//   #254 StopWatchExW
//   #255 EventTraceHandler
//   #396 MLHtmlHelpA
//   #398 MLHtmlHelpW
//   #414 SHHtmlHelpOnDemandW
//   #415 SHHtmlHelpOnDemandA
//   #488 SHConvertGraphicsFile
// Withheld / unwired (unbacked modal UI): #482 SHMessageBoxHelpA, #483 SHMessageBoxHelpW.
// Strictly guest-local; restores all temporary files and guest registry keys.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define HR_ALREADY_EXISTS ((HRESULT)0x800700B7u)
#define HR_FILE_NOT_FOUND ((HRESULT)0x80070002u)
#define HR_NOACCESS       ((HRESULT)0x800703E6u)

#define SPMODE_SHELL      0x0001u
#define SPMODE_BROWSER    0x0008u
#define SPMODE_FLUSH      0x0010u
#define SPMODE_EVENT      0x0020u
#define SPMODE_JAVA       0x0040u
#define SPMODE_FORMAT     0x0080u
#define SPMODE_MSGTRACE   0x0400u
#define SPMODE_EVENTTRACE 0x8000u

#define ID_STOPWATCH_TIMER ((UINT_PTR)0xABCDu)
#define WNODE_FLAG_TRACED_GUID_V 0x00020000u

typedef void    (WINAPI *sw_check_msg_fn)(HWND, MSG, LPCSTR);
typedef void    (WINAPI *sw_check_msg_raw_fn)(HWND, const MSG *, LPCSTR);
typedef void    (WINAPI *sw_mark_same_fn)(HWND);
typedef DWORD   (WINAPI *sw_dispatch_fn)(BOOL, MSG, DWORD);
typedef DWORD   (WINAPI *sw_dispatch_raw_fn)(BOOL, const MSG *, DWORD);
typedef DWORD   (WINAPI *sw_ex_a_fn)(DWORD, LPCSTR, DWORD, DWORD, DWORD, DWORD);
typedef DWORD   (WINAPI *sw_ex_w_fn)(DWORD, LPCWSTR, DWORD, DWORD, DWORD, DWORD);
typedef void    (WINAPI *event_trace_fn)(DWORD, LPCWSTR);
typedef HWND    (WINAPI *ml_hh_a_fn)(HWND, LPCSTR, UINT, DWORD_PTR, DWORD);
typedef HWND    (WINAPI *ml_hh_w_fn)(HWND, LPCWSTR, UINT, DWORD_PTR, DWORD);
typedef HWND    (WINAPI *hh_od_w_fn)(HWND, LPCWSTR, UINT, DWORD_PTR, DWORD, BOOL);
typedef HWND    (WINAPI *hh_od_a_fn)(HWND, LPCSTR, UINT, DWORD_PTR, DWORD, BOOL);
typedef HRESULT (WINAPI *convert_gfx_fn)(LPCWSTR, LPCWSTR, DWORD);

typedef LONG    (WINAPI *reg_create_a_fn)(
    HKEY, LPCSTR, DWORD, LPSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *reg_set_a_fn)(HKEY, LPCSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *reg_close_fn)(HKEY);
typedef LONG    (WINAPI *reg_del_tree_a_fn)(HKEY, LPCSTR);

typedef ULONG   (WINAPI *start_trace_a_fn)(uint64_t *, LPCSTR, void *);
typedef ULONG   (WINAPI *stop_trace_a_fn)(uint64_t, LPCSTR, void *);
typedef ULONG   (WINAPI *enable_trace_ex2_fn)(
    uint64_t, const GUID *, ULONG, UCHAR, uint64_t, uint64_t, ULONG, const void *);
typedef uint64_t (WINAPI *open_trace_a_fn)(void *);
typedef ULONG   (WINAPI *process_trace_fn)(const uint64_t *, ULONG, const FILETIME *, const FILETIME *);
typedef ULONG   (WINAPI *close_trace_fn)(uint64_t);

typedef HRESULT (WINAPI *co_reg_class_fn)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *co_revoke_class_fn)(DWORD);

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name)

#define SLOT(type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(ord)); \
    CHECK(var && !GetProcAddress(shlwapi, hidden) && !GetProcAddress(shlwapi, "#" #ord))

static const GUID kBrowserControlGuid =
    { 0x5576F62E, 0x4142, 0x45A8, { 0x95, 0x16, 0x26, 0x2A, 0x51, 0x0C, 0x13, 0xF0 } };
static const GUID kBrowserTraceGuid =
    { 0x2B992163, 0x736F, 0x4A68, { 0x91, 0x53, 0x95, 0xBC, 0x5F, 0x34, 0xD8, 0x84 } };
static const GUID kClsidShellImageDataFactory =
    { 0x66E4E4FB, 0xF385, 0x4DD0, { 0x8D, 0x74, 0xA2, 0xEF, 0xD1, 0xBC, 0x61, 0x78 } };
static const GUID kIidPersistFile =
    { 0x0000010B, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };

static const char kPerfKey[] = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Performance";
static const char kHhClsidRoot[] = "CLSID\\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}";
static const char kHhInprocKey[] = "CLSID\\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}\\InprocServer32";

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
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

// ---- ETW event capture for #255 EventTraceHandler ----

typedef struct {
    int count;
    GUID guids[4];
    uint8_t opcodes[4];
    uint16_t lengths[4];
    BYTE payloads[4][128];
} EtwCapture;

static void WINAPI etw_record_cb(const BYTE *rec) {
    EtwCapture *cap = NULL;
    memcpy(&cap, rec + 104, sizeof(cap));
    if (!cap || cap->count >= 4) {
        return;
    }
    int idx = cap->count++;
    memcpy(&cap->guids[idx], rec + 24, sizeof(GUID));
    cap->opcodes[idx] = rec[45];
    uint16_t len = 0;
    memcpy(&len, rec + 86, sizeof(len));
    cap->lengths[idx] = len;
    const BYTE *data = NULL;
    memcpy(&data, rec + 96, sizeof(data));
    if (data && len > 0) {
        uint16_t n = len < sizeof(cap->payloads[idx]) ? len : (uint16_t)sizeof(cap->payloads[idx]);
        memcpy(cap->payloads[idx], data, n);
    }
}

// ---- Synthetic Win64 PE32+ hhctrl DLL exporting #14 (HtmlHelpA) and #15 (HtmlHelpW) ----

typedef struct {
    uint64_t tag;      // +0x00: 14 (ANSI) or 15 (Unicode)
    uint64_t got_hwnd; // +0x08
    uint64_t got_file; // +0x10
    uint64_t got_cmd;  // +0x18
    uint64_t ret_hwnd; // +0x20
} HhCapture;

_Static_assert(offsetof(HhCapture, got_hwnd) == 0x08, "got_hwnd offset");
_Static_assert(offsetof(HhCapture, got_file) == 0x10, "got_file offset");
_Static_assert(offsetof(HhCapture, got_cmd) == 0x18, "got_cmd offset");
_Static_assert(offsetof(HhCapture, ret_hwnd) == 0x20, "ret_hwnd offset");

static int write_hhctrl_test_dll(const char *path) {
    BYTE *img = (BYTE *)VirtualAlloc(NULL, 0x3000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!img) {
        return 0;
    }
    memset(img, 0, 0x3000u);

    // DOS & PE32+ headers (1:1 file offset == RVA layout, matching port-loader).
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // AMD64
    put_u16(img + 0x86, 2u);      // .text, .rdata
    put_u32(img + 0x88, 0x67001020u);
    put_u16(img + 0x94, 0xF0u);   // SizeOfOptionalHeader
    put_u16(img + 0x96, 0x2022u); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE | DLL

    const size_t opt = 0x98u;
    put_u16(img + opt, 0x020Bu);          // PE32+
    put_u32(img + opt + 16, 0x1000u);     // AddressOfEntryPoint = DllMain
    put_u32(img + opt + 20, 0x1000u);     // BaseOfCode
    put_u64(img + opt + 24, 0x182000000ULL);
    put_u32(img + opt + 32, 0x1000u);     // SectionAlignment
    put_u32(img + opt + 36, 0x1000u);     // FileAlignment
    put_u16(img + opt + 40, 6u);
    put_u16(img + opt + 48, 6u);
    put_u32(img + opt + 56, 0x3000u);     // SizeOfImage
    put_u32(img + opt + 60, 0x400u);      // SizeOfHeaders
    put_u16(img + opt + 68, 3u);          // CUI
    put_u16(img + opt + 70, 0x0160u);     // DYNAMIC_BASE | NX_COMPAT | HIGH_ENTROPY_VA
    put_u32(img + opt + 108, 16u);        // NumberOfRvaAndSizes
    // DataDirectory[0] = Export Directory @ 0x2000 (size 0x80)
    put_u32(img + opt + 112, 0x2000u);
    put_u32(img + opt + 116, 0x80u);

    // Section 0: .text @ RVA 0x1000
    const size_t sec0 = opt + 0xF0u;
    memcpy(img + sec0, ".text", 5);
    put_u32(img + sec0 + 8, 0x1000u);
    put_u32(img + sec0 + 12, 0x1000u);
    put_u32(img + sec0 + 16, 0x1000u);
    put_u32(img + sec0 + 20, 0x1000u);
    put_u32(img + sec0 + 36, 0x60000020u); // CODE | EXECUTE | READ

    // Section 1: .rdata @ RVA 0x2000
    const size_t sec1 = sec0 + 40u;
    memcpy(img + sec1, ".rdata", 6);
    put_u32(img + sec1 + 8, 0x1000u);
    put_u32(img + sec1 + 12, 0x2000u);
    put_u32(img + sec1 + 16, 0x1000u);
    put_u32(img + sec1 + 20, 0x2000u);
    put_u32(img + sec1 + 36, 0x40000040u); // INITIALIZED_DATA | READ

    // DllMain @ 0x1000: mov eax, 1; ret
    static const BYTE kDllMain[] = { 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3 };
    memcpy(img + 0x1000u, kDllMain, sizeof(kDllMain));

    // Export #14 (HtmlHelpA) @ 0x1020 and #15 (HtmlHelpW) @ 0x1060:
    //   test r9, r9; jz +0x18;
    //   mov qword ptr [r9+0], 14/15;
    //   mov [r9+8], rcx; mov [r9+16], rdx; mov [r9+24], r8;
    //   mov rax, [r9+32]; ret;
    //   xor eax, eax; ret
    static const BYTE kHhA[] = {
        0x4D, 0x85, 0xC9,
        0x74, 0x18,
        0x49, 0xC7, 0x01, 0x0E, 0x00, 0x00, 0x00,
        0x49, 0x89, 0x49, 0x08,
        0x49, 0x89, 0x51, 0x10,
        0x4D, 0x89, 0x41, 0x18,
        0x49, 0x8B, 0x41, 0x20,
        0xC3,
        0x31, 0xC0,
        0xC3
    };
    static const BYTE kHhW[] = {
        0x4D, 0x85, 0xC9,
        0x74, 0x18,
        0x49, 0xC7, 0x01, 0x0F, 0x00, 0x00, 0x00,
        0x49, 0x89, 0x49, 0x08,
        0x49, 0x89, 0x51, 0x10,
        0x4D, 0x89, 0x41, 0x18,
        0x49, 0x8B, 0x41, 0x20,
        0xC3,
        0x31, 0xC0,
        0xC3
    };
    memcpy(img + 0x1020u, kHhA, sizeof(kHhA));
    memcpy(img + 0x1060u, kHhW, sizeof(kHhW));

    // Export Directory @ 0x2000: Base = 14, NumberOfFunctions = 2 (ordinals 14 & 15)
    put_u32(img + 0x2000u + 12, 0x2060u); // Name RVA
    put_u32(img + 0x2000u + 16, 14u);     // Base = 14
    put_u32(img + 0x2000u + 20, 2u);      // NumberOfFunctions = 2
    put_u32(img + 0x2000u + 24, 0u);      // NumberOfNames = 0 (ordinal-only)
    put_u32(img + 0x2000u + 28, 0x2040u); // AddressOfFunctions
    put_u32(img + 0x2040u, 0x1020u);      // ord 14 -> HtmlHelpA
    put_u32(img + 0x2044u, 0x1060u);      // ord 15 -> HtmlHelpW
    memcpy(img + 0x2060u, "zero_ord102_hhctrl.dll", 23);

    HANDLE h = CreateFileA(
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

// ---- Guest COM mock for CLSID_ShellImageDataFactory (#488 COM override) ----

typedef struct {
    void *const *vtbl;
    uint32_t steps;
    WCHAR last_from[MAX_PATH];
    WCHAR last_to[MAX_PATH];
    BOOL last_remember;
} GuestImgObj;

typedef struct {
    void *const *vtbl;
    GuestImgObj *img;
} GuestImgFactory;

static HRESULT WINAPI img_qi(void *self, const GUID *riid, void **out) {
    GuestImgObj *o = (GuestImgObj *)self;
    if (!out) return E_POINTER;
    if (guid_eq(riid, &kIidPersistFile)) {
        o->steps |= 0x08u;
    }
    *out = self;
    return S_OK;
}
static ULONG WINAPI com_addref(void *self) { (void)self; return 1u; }
static ULONG WINAPI com_release(void *self) { (void)self; return 0u; }
static HRESULT WINAPI img_decode(void *self, DWORD f, ULONG cx, ULONG cy) {
    GuestImgObj *o = (GuestImgObj *)self;
    if (f == 0 && cx == 0 && cy == 0) {
        o->steps |= 0x04u;
    }
    return S_OK;
}
static HRESULT WINAPI img_save(void *self, LPCWSTR path, BOOL remember) {
    GuestImgObj *o = (GuestImgObj *)self;
    o->steps |= 0x10u;
    o->last_remember = remember;
    if (path) {
        wcsncpy(o->last_to, path, MAX_PATH - 1);
        o->last_to[MAX_PATH - 1] = 0;
    }
    return S_OK;
}
static void *const kImgVtbl[7] = {
    (void *)img_qi,
    (void *)com_addref,
    (void *)com_release,
    (void *)img_decode,
    NULL,
    NULL,
    (void *)img_save,
};

static HRESULT WINAPI fac_qi(void *self, const GUID *riid, void **out) {
    (void)riid;
    if (!out) return E_POINTER;
    *out = self;
    return S_OK;
}
static HRESULT WINAPI fac_create_inst(void *self, void *outer, const GUID *riid, void **out) {
    (void)outer;
    (void)riid;
    if (!out) return E_POINTER;
    *out = self;
    return S_OK;
}
static HRESULT WINAPI fac_create_from_file(void *self, LPCWSTR path, void **out) {
    GuestImgFactory *f = (GuestImgFactory *)self;
    if (!out) return E_POINTER;
    f->img->steps |= 0x02u;
    if (path) {
        wcsncpy(f->img->last_from, path, MAX_PATH - 1);
        f->img->last_from[MAX_PATH - 1] = 0;
    }
    *out = f->img;
    return S_OK;
}
static HRESULT WINAPI fac_get_fmt(void *self, LPCWSTR path, GUID *fmt) {
    GuestImgFactory *f = (GuestImgFactory *)self;
    (void)path;
    f->img->steps |= 0x01u;
    if (fmt) {
        memset(fmt, 0xAA, sizeof(GUID));
    }
    return S_OK;
}
static void *const kFacVtbl[7] = {
    (void *)fac_qi,
    (void *)com_addref,
    (void *)com_release,
    (void *)fac_create_inst,
    (void *)fac_create_from_file,
    NULL,
    (void *)fac_get_fmt,
};

// ---- Helpers ----

static int set_perf_dwords(
    reg_create_a_fn p_create,
    reg_set_a_fn p_set,
    reg_close_fn p_close,
    reg_del_tree_a_fn p_del,
    const char *const *names,
    const DWORD *vals,
    size_t count
) {
    p_del(HKEY_LOCAL_MACHINE, kPerfKey);
    HKEY hkey = NULL;
    if (p_create(HKEY_LOCAL_MACHINE, kPerfKey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, NULL) != 0) {
        return 0;
    }
    for (size_t i = 0; i < count; i++) {
        if (p_set(hkey, names[i], 0, REG_DWORD, (const BYTE *)&vals[i], sizeof(DWORD)) != 0) {
            p_close(hkey);
            return 0;
        }
    }
    p_close(hkey);
    return 1;
}

static int write_2x2_bmp(LPCWSTR path) {
    BYTE bmp[54 + 16];
    memset(bmp, 0, sizeof(bmp));
    bmp[0] = 'B';
    bmp[1] = 'M';
    put_u32(bmp + 2, (uint32_t)sizeof(bmp));
    put_u32(bmp + 10, 54u);
    put_u32(bmp + 14, 40u);
    put_u32(bmp + 18, 2u);
    put_u32(bmp + 22, 2u);
    put_u16(bmp + 26, 1u);
    put_u16(bmp + 28, 24u);
    put_u32(bmp + 34, 16u);
    // Row 0: red, green; Row 1: blue, white (BGR + 2 pad bytes/row).
    bmp[54] = 0x00; bmp[55] = 0x00; bmp[56] = 0xFF;
    bmp[57] = 0x00; bmp[58] = 0xFF; bmp[59] = 0x00;
    bmp[62] = 0xFF; bmp[63] = 0x00; bmp[64] = 0x00;
    bmp[65] = 0xFF; bmp[66] = 0xFF; bmp[67] = 0xFF;
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, bmp, (DWORD)sizeof(bmp), &written, NULL) && written == sizeof(bmp);
    CloseHandle(h);
    return ok ? 1 : 0;
}

static int read_file_head(LPCWSTR path, BYTE *out, DWORD cap, DWORD *got_out) {
    HANDLE h = CreateFileW(
        path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD got = 0;
    BOOL ok = ReadFile(h, out, cap, &got, NULL);
    CloseHandle(h);
    if (got_out) *got_out = got;
    return ok ? 1 : 0;
}

int main(void) {
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    HMODULE advapi = LoadLibraryA("advapi32.dll");
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    CHECK(shlwapi && advapi && ole32);

    BIND(advapi, RegCreateKeyExA, reg_create_a_fn);
    BIND(advapi, RegSetValueExA, reg_set_a_fn);
    BIND(advapi, RegCloseKey, reg_close_fn);
    BIND(advapi, RegDeleteTreeA, reg_del_tree_a_fn);
    BIND(advapi, StartTraceA, start_trace_a_fn);
    BIND(advapi, StopTraceA, stop_trace_a_fn);
    BIND(advapi, EnableTraceEx2, enable_trace_ex2_fn);
    BIND(advapi, OpenTraceA, open_trace_a_fn);
    BIND(advapi, ProcessTrace, process_trace_fn);
    BIND(advapi, CloseTrace, close_trace_fn);
    BIND(ole32, CoRegisterClassObject, co_reg_class_fn);
    BIND(ole32, CoRevokeClassObject, co_revoke_class_fn);

    // 1. Ordinal-only (-noname) resolution & withheld modal-UI verification.
    SLOT(sw_check_msg_fn, p_check_msg, 246, "StopWatch_CheckMsg");
    SLOT(sw_mark_same_fn, p_mark_same, 248, "StopWatch_MarkSameFrameStart");
    SLOT(sw_dispatch_fn, p_dispatch, 251, "StopWatch_DispatchTime");
    SLOT(sw_ex_a_fn, p_sw_ex_a, 253, "StopWatchExA");
    SLOT(sw_ex_w_fn, p_sw_ex_w, 254, "StopWatchExW");
    SLOT(event_trace_fn, p_event_trace, 255, "EventTraceHandler");
    SLOT(ml_hh_a_fn, p_ml_hh_a, 396, "MLHtmlHelpA");
    SLOT(ml_hh_w_fn, p_ml_hh_w, 398, "MLHtmlHelpW");
    SLOT(hh_od_w_fn, p_hh_od_w, 414, "SHHtmlHelpOnDemandW");
    SLOT(hh_od_a_fn, p_hh_od_a, 415, "SHHtmlHelpOnDemandA");
    SLOT(convert_gfx_fn, p_convert_gfx, 488, "SHConvertGraphicsFile");


    // Guard-page setup with 0x4000 (16 KB) Apple Silicon host page stride.
    const SIZE_T k_stride = 0x4000u;
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, k_stride * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(region != NULL);
    BYTE *guard = region + k_stride;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, k_stride, PAGE_NOACCESS, &old_prot));

    // 2. #253 StopWatchExA & #254 StopWatchExW (disabled, guard pages, ring limit, flush).
    {
        p_RegDeleteTreeA(HKEY_LOCAL_MACHINE, kPerfKey);
        CHECK(p_sw_ex_w(1, NULL, 1, 1, 0, 0) == ERROR_NOT_ENOUGH_MEMORY);
        CHECK(p_sw_ex_w(1, (LPCWSTR)(const void *)guard, 1, 1, 0, 0) == ERROR_NOT_ENOUGH_MEMORY);
        WCHAR long_w[300];
        for (int i = 0; i < 299; i++) long_w[i] = L'x';
        long_w[299] = 0;
        CHECK(p_sw_ex_w(1, long_w, 1, 1, 0, 0) == ERROR_NOT_ENOUGH_MEMORY);

        CHECK(p_sw_ex_a(1, NULL, 1, 1, 0, 0) == ERROR_SUCCESS);
        CHECK(p_sw_ex_a(1, (LPCSTR)(const void *)guard, 1, 1, 0, 0) == ERROR_NOACCESS);
        // Straddling unterminated string across 0x4000 guard boundary.
        memset(guard - 8, 'A', 8);
        CHECK(p_sw_ex_a(1, (LPCSTR)(const void *)(guard - 8), 1, 1, 0, 0) == ERROR_NOACCESS);

        const char *kNames1[] = { "Mode", "Nodes" };
        const DWORD kVals1[] = { SPMODE_SHELL | SPMODE_BROWSER | SPMODE_FLUSH, 3u };
        CHECK(set_perf_dwords(p_RegCreateKeyExA, p_RegSetValueExA, p_RegCloseKey, p_RegDeleteTreeA,
                              kNames1, kVals1, 2));

        // Unaligned UTF-16 input.
        BYTE odd_w[16];
        memset(odd_w, 0xCC, sizeof(odd_w));
        static const WCHAR kEv0[] = L"ev0";
        memcpy(odd_w + 1, kEv0, sizeof(kEv0));
        CHECK(p_sw_ex_w(4u, (LPCWSTR)(const void *)(odd_w + 1), 1u,
                        SPMODE_BROWSER | SPMODE_FORMAT, 100u, 777u) == ERROR_SUCCESS);
        // Non-matching mode bits do not consume a node.
        CHECK(p_sw_ex_a(5u, "skip", 1u, SPMODE_JAVA, 0u, 0u) == ERROR_SUCCESS);
        // Second matching node fills Nodes - 1 == 2 usable slots.
        CHECK(p_sw_ex_a(1u, "ev1", 1u, SPMODE_SHELL, 0u, 0u) == ERROR_SUCCESS);
        // Third matching node overflows with ERROR_NOT_ENOUGH_MEMORY (8).
        CHECK(p_sw_ex_a(1u, "ev2", 1u, SPMODE_SHELL, 0u, 0u) == ERROR_NOT_ENOUGH_MEMORY);

        // Flush on SWTYPE_STOP (3) for SWID_SHELL_FRAME (1) when SPMODE_FLUSH is set.
        const DWORD kVals2[] = { SPMODE_SHELL | SPMODE_FLUSH, 4u };
        CHECK(set_perf_dwords(p_RegCreateKeyExA, p_RegSetValueExA, p_RegCloseKey, p_RegDeleteTreeA,
                              kNames1, kVals2, 2));
        CHECK(p_sw_ex_a(1u, "s0", 1u, SPMODE_SHELL, 0u, 0u) == ERROR_SUCCESS);
        CHECK(p_sw_ex_a(1u, "s1", 3u, SPMODE_SHELL, 0u, 0u) == ERROR_SUCCESS);
        // After flush, 3 more nodes fit cleanly.
        CHECK(p_sw_ex_a(1u, "r0", 1u, SPMODE_SHELL, 0u, 0u) == ERROR_SUCCESS);
        CHECK(p_sw_ex_a(1u, "r1", 1u, SPMODE_SHELL, 0u, 0u) == ERROR_SUCCESS);
        CHECK(p_sw_ex_a(1u, "r2", 1u, SPMODE_SHELL, 0u, 0u) == ERROR_SUCCESS);
        CHECK(p_sw_ex_a(1u, "r3", 1u, SPMODE_SHELL, 0u, 0u) == ERROR_NOT_ENOUGH_MEMORY);
        p_RegDeleteTreeA(HKEY_LOCAL_MACHINE, kPerfKey);
    }

    // 3. #246 StopWatch_CheckMsg, #248 StopWatch_MarkSameFrameStart, #251 StopWatch_DispatchTime.
    {
        WNDCLASSW wc;
        memset(&wc, 0, sizeof(wc));
        wc.lpfnWndProc = DefWindowProcW;
        wc.hInstance = GetModuleHandleW(NULL);
        wc.lpszClassName = L"ZeroOrd102SwWnd";
        CHECK(RegisterClassW(&wc) != 0);
        HWND hwnd = CreateWindowExW(
            0, L"ZeroOrd102SwWnd", L"Ord102SW", WS_POPUP,
            0, 0, 64, 64, NULL, NULL, wc.hInstance, NULL
        );
        CHECK(hwnd != NULL);

        // Disabled mode -> timer 0xabcd not armed.
        p_RegDeleteTreeA(HKEY_LOCAL_MACHINE, kPerfKey);
        p_mark_same(hwnd);
        CHECK(!KillTimer(hwnd, ID_STOPWATCH_TIMER));

        const char *kNames[] = { "Mode", "Nodes", "PaintInterval", "MaxDispatchTime", "TraceMsg" };
        const DWORD kVals[] = { SPMODE_SHELL | SPMODE_MSGTRACE, 4u, 40u, 5u, WM_KEYDOWN };
        CHECK(set_perf_dwords(p_RegCreateKeyExA, p_RegSetValueExA, p_RegCloseKey, p_RegDeleteTreeA,
                              kNames, kVals, 5));

        MSG m;
        memset(&m, 0, sizeof(m));
        m.hwnd = hwnd;
        m.message = WM_KEYDOWN;
        m.wParam = 'A';
        m.time = GetTickCount();
        p_check_msg(hwnd, m, "Ignored");
        CHECK(!KillTimer(hwnd, ID_STOPWATCH_TIMER));

        // WM_KEYDOWN + VK_RETURN arms timer 0xabcd and records a node.
        m.wParam = VK_RETURN;
        p_check_msg(hwnd, m, "(Enter)");
        CHECK(KillTimer(hwnd, ID_STOPWATCH_TIMER));

        // #248 StopWatch_MarkSameFrameStart arms timer 0xabcd.
        p_mark_same(hwnd);
        CHECK(KillTimer(hwnd, ID_STOPWATCH_TIMER));

        // #251 StopWatch_DispatchTime: verify both start (+Dispatch) and slow stop (-Dispatch)
        // record into the node table and return monotonic perf timestamps.
        const char *kDispNames[] = { "Mode", "Nodes", "MaxDispatchTime" };
        const DWORD kDispVals[] = { SPMODE_MSGTRACE | 0x0002u, 3u, 5u };
        CHECK(set_perf_dwords(p_RegCreateKeyExA, p_RegSetValueExA, p_RegCloseKey, p_RegDeleteTreeA,
                              kDispNames, kDispVals, 3));
        DWORD t0 = p_dispatch(TRUE, m, 0u);
        DWORD t1 = p_dispatch(FALSE, m, t0 - 50u);
        CHECK(t1 >= t0);
        // Both slots (Nodes - 1 == 2) consumed -> next matching StopWatchExA hits limit.
        CHECK(p_sw_ex_a(9u, "overflow", 1u, 0x402u, 0u, 0u) == ERROR_NOT_ENOUGH_MEMORY);

        // Guard-page MSG pointers rejected without crashing.
        sw_check_msg_raw_fn p_check_raw = (sw_check_msg_raw_fn)(void *)p_check_msg;
        sw_dispatch_raw_fn p_disp_raw = (sw_dispatch_raw_fn)(void *)p_dispatch;
        SetLastError(0);
        p_check_raw(hwnd, (const MSG *)(const void *)(guard - 16), "x");
        CHECK(GetLastError() == ERROR_NOACCESS);
        SetLastError(0);
        CHECK(p_disp_raw(TRUE, (const MSG *)(const void *)(guard - 16), 0u) == 0u);
        CHECK(GetLastError() == ERROR_NOACCESS);

        DestroyWindow(hwnd);
        UnregisterClassW(L"ZeroOrd102SwWnd", wc.hInstance);
        p_RegDeleteTreeA(HKEY_LOCAL_MACHINE, kPerfKey);
    }

    // 4. #255 EventTraceHandler (classic ETW delivery + STOPWATCH_STOP_EVENT%x signaling).
    {
        const char *kNames[] = { "Mode", "EventTrace" };
        const DWORD kVals[] = { SPMODE_EVENTTRACE | SPMODE_EVENT, 1u };
        CHECK(set_perf_dwords(p_RegCreateKeyExA, p_RegSetValueExA, p_RegCloseKey, p_RegDeleteTreeA,
                              kNames, kVals, 2));

        char ev_name[64];
        snprintf(ev_name, sizeof(ev_name), "STOPWATCH_STOP_EVENT%lx", GetCurrentProcessId());
        HANDLE h_ev = CreateEventA(NULL, TRUE, FALSE, ev_name);
        CHECK(h_ev != NULL);

        const char *sess_name = "zero-ord102-etw";
        BYTE props[256];
        memset(props, 0, sizeof(props));
        put_u32(props + 0, (uint32_t)sizeof(props));
        put_u32(props + 44, WNODE_FLAG_TRACED_GUID_V);
        put_u32(props + 48, 4u);
        put_u32(props + 64, 0x100u); // EVENT_TRACE_REAL_TIME_MODE
        put_u32(props + 116, 120u);  // LoggerNameOffset
        uint64_t sess = 0;
        CHECK(p_StartTraceA(&sess, sess_name, props) == 0u);
        CHECK(p_EnableTraceEx2(sess, &kBrowserControlGuid, 1u, 0u, 0u, 0u, INFINITE, NULL) == 0u);

        EtwCapture cap;
        memset(&cap, 0, sizeof(cap));
        BYTE logfile[448];
        memset(logfile, 0, sizeof(logfile));
        put_u64(logfile + 8, (uint64_t)(uintptr_t)sess_name);
        put_u32(logfile + 28, 0x10000100u); // PROCESS_TRACE_MODE_EVENT_RECORD | REAL_TIME
        put_u64(logfile + 424, (uint64_t)(uintptr_t)&etw_record_cb);
        put_u64(logfile + 440, (uint64_t)(uintptr_t)&cap);
        uint64_t reader = p_OpenTraceA(logfile);
        CHECK(reader != UINT64_MAX);

        // Guard-page payload rejected cleanly.
        SetLastError(0);
        p_event_trace(0x11u, (LPCWSTR)(const void *)guard);
        CHECK(GetLastError() == ERROR_NOACCESS);

        // Unaligned UTF-16 URL on non-stop event 0x11 -> emitted to ETW, stop event NOT signaled.
        static const WCHAR kUrl[] = L"https://ord102.test/";
        BYTE odd_url[sizeof(kUrl) + 2];
        memset(odd_url, 0xEE, sizeof(odd_url));
        memcpy(odd_url + 1, kUrl, sizeof(kUrl));
        p_event_trace(0x11u, (LPCWSTR)(const void *)(odd_url + 1));
        CHECK(WaitForSingleObject(h_ev, 0) == WAIT_TIMEOUT);

        // Stop event 0x12 with NULL payload -> emitted to ETW AND signals STOPWATCH_STOP_EVENT.
        p_event_trace(0x12u, NULL);
        CHECK(WaitForSingleObject(h_ev, 0) == WAIT_OBJECT_0);

        CHECK(p_StopTraceA(sess, NULL, props) == 0u);
        CHECK(p_ProcessTrace(&reader, 1u, NULL, NULL) == 0u);
        CHECK(p_CloseTrace(reader) == 0u);
        CloseHandle(h_ev);
        p_RegDeleteTreeA(HKEY_LOCAL_MACHINE, kPerfKey);

        CHECK(cap.count == 2);
        CHECK(guid_eq(&cap.guids[0], &kBrowserTraceGuid));
        CHECK(cap.opcodes[0] == 0x11u);
        CHECK(cap.lengths[0] == sizeof(kUrl));
        CHECK(memcmp(cap.payloads[0], kUrl, sizeof(kUrl)) == 0);
        CHECK(guid_eq(&cap.guids[1], &kBrowserTraceGuid));
        CHECK(cap.opcodes[1] == 0x12u);
        CHECK(cap.lengths[1] == 0u);
    }

    // 5. #396 MLHtmlHelpA, #398 MLHtmlHelpW, #414 SHHtmlHelpOnDemandW, #415 SHHtmlHelpOnDemandA.
    {
        p_RegDeleteTreeA(HKEY_CLASSES_ROOT, kHhClsidRoot);
        // Without InprocServer32 / hhctrl.ocx, all four return NULL cleanly.
        CHECK(p_ml_hh_a(NULL, "missing.chm", 0u, 0u, 0u) == NULL);
        CHECK(p_ml_hh_w(NULL, L"missing.chm", 0u, 0u, 0u) == NULL);
        CHECK(p_hh_od_w(NULL, L"missing.chm", 0u, 0u, 0u, TRUE) == NULL);
        CHECK(p_hh_od_a(NULL, "missing.chm", 0u, 0u, 0u, FALSE) == NULL);

        char tmp_a[MAX_PATH];
        DWORD tlen = GetTempPathA(MAX_PATH, tmp_a);
        CHECK(tlen > 0 && tlen < MAX_PATH - 40);
        char dll_path[MAX_PATH];
        snprintf(dll_path, sizeof(dll_path), "%szero_ord102_hhctrl.dll", tmp_a);
        CHECK(write_hhctrl_test_dll(dll_path));

        HKEY hkey = NULL;
        CHECK(p_RegCreateKeyExA(
            HKEY_CLASSES_ROOT, kHhInprocKey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, NULL
        ) == 0);
        CHECK(p_RegSetValueExA(
            hkey, "", 0, REG_SZ, (const BYTE *)dll_path, (DWORD)(strlen(dll_path) + 1)
        ) == 0);
        p_RegCloseKey(hkey);

        HWND owner = (HWND)(uintptr_t)0x00001234u;
        BYTE odd_fa[16];
        memset(odd_fa, 0x55, sizeof(odd_fa));
        memcpy(odd_fa + 1, "app.chm", 8);
        const char *fa = (const char *)(odd_fa + 1);

        static const WCHAR kFw[] = L"app.chm";
        BYTE odd_fw[sizeof(kFw) + 2];
        memset(odd_fw, 0x66, sizeof(odd_fw));
        memcpy(odd_fw + 1, kFw, sizeof(kFw));
        const WCHAR *fw = (const WCHAR *)(const void *)(odd_fw + 1);

        HhCapture cap;
        memset(&cap, 0, sizeof(cap));
        cap.ret_hwnd = 0x0000BEEFu;
        CHECK(p_ml_hh_a(owner, fa, 0x0Fu, (DWORD_PTR)&cap, 0u) == (HWND)(uintptr_t)0x0000BEEFu);
        CHECK(cap.tag == 14u && cap.got_hwnd == (uint64_t)(uintptr_t)owner
              && cap.got_file == (uint64_t)(uintptr_t)fa && cap.got_cmd == 0x0Fu);

        memset(&cap, 0, sizeof(cap));
        cap.ret_hwnd = 0x0000CAFEu;
        CHECK(p_ml_hh_w(owner, fw, 0x00u, (DWORD_PTR)&cap, 1u) == (HWND)(uintptr_t)0x0000CAFEu);
        CHECK(cap.tag == 15u && cap.got_hwnd == (uint64_t)(uintptr_t)owner
              && cap.got_file == (uint64_t)(uintptr_t)fw && cap.got_cmd == 0x00u);

        memset(&cap, 0, sizeof(cap));
        cap.ret_hwnd = 0x00001111u;
        CHECK(p_hh_od_w(owner, fw, 0x0Eu, (DWORD_PTR)&cap, 0u, TRUE) == (HWND)(uintptr_t)0x00001111u);
        CHECK(cap.tag == 15u && cap.got_cmd == 0x0Eu);

        memset(&cap, 0, sizeof(cap));
        cap.ret_hwnd = 0x00002222u;
        CHECK(p_hh_od_a(owner, fa, 0x01u, (DWORD_PTR)&cap, 0u, FALSE) == (HWND)(uintptr_t)0x00002222u);
        CHECK(cap.tag == 14u && cap.got_cmd == 0x01u);

        // Guard-page filename rejected cleanly without calling DLL.
        memset(&cap, 0, sizeof(cap));
        cap.ret_hwnd = 0x0000DEADu;
        SetLastError(0);
        CHECK(p_ml_hh_a(owner, (LPCSTR)(const void *)guard, 0u, (DWORD_PTR)&cap, 0u) == NULL);
        CHECK(GetLastError() == ERROR_NOACCESS && cap.tag == 0u);
        SetLastError(0);
        CHECK(p_hh_od_w(owner, (LPCWSTR)(const void *)guard, 0u, (DWORD_PTR)&cap, 0u, TRUE) == NULL);
        CHECK(GetLastError() == ERROR_NOACCESS && cap.tag == 0u);

        p_RegDeleteTreeA(HKEY_CLASSES_ROOT, kHhClsidRoot);
        DeleteFileA(dll_path);
    }

    // 6. #488 SHConvertGraphicsFile (BMP->PNG, overwrite flag, PNG->BMP, guard pages, COM override).
    {
        WCHAR tmp_w[MAX_PATH];
        DWORD wlen = GetTempPathW(MAX_PATH, tmp_w);
        CHECK(wlen > 0 && wlen < MAX_PATH - 40);

        WCHAR p_bmp[MAX_PATH], p_png[MAX_PATH], p_bmp2[MAX_PATH], p_xyz[MAX_PATH], p_missing[MAX_PATH], p_com[MAX_PATH];
        wcscpy(p_bmp, tmp_w); wcscat(p_bmp, L"zero_ord102_in.bmp");
        wcscpy(p_png, tmp_w); wcscat(p_png, L"zero_ord102_out.png");
        wcscpy(p_bmp2, tmp_w); wcscat(p_bmp2, L"zero_ord102_rt.bmp");
        wcscpy(p_xyz, tmp_w); wcscat(p_xyz, L"zero_ord102_bad.xyz");
        wcscpy(p_missing, tmp_w); wcscat(p_missing, L"zero_ord102_nofile.bmp");
        wcscpy(p_com, tmp_w); wcscat(p_com, L"zero_ord102_com.png");

        DeleteFileW(p_bmp);
        DeleteFileW(p_png);
        DeleteFileW(p_bmp2);
        DeleteFileW(p_xyz);
        DeleteFileW(p_missing);
        DeleteFileW(p_com);
        CHECK(write_2x2_bmp(p_bmp));

        // Negative & guard-page checks.
        CHECK(p_convert_gfx(NULL, p_png, 0u) == E_INVALIDARG);
        CHECK(p_convert_gfx(p_bmp, NULL, 0u) == E_INVALIDARG);
        CHECK(p_convert_gfx((LPCWSTR)(const void *)guard, p_png, 0u) == HR_NOACCESS);
        CHECK(p_convert_gfx(p_bmp, (LPCWSTR)(const void *)guard, 0u) == HR_NOACCESS);
        CHECK(p_convert_gfx(p_bmp, p_xyz, 0u) == E_FAIL);
        CHECK(p_convert_gfx(p_missing, p_png, 0u) == HR_FILE_NOT_FOUND);

        // Positive BMP -> PNG with unaligned source/destination paths.
        BYTE odd_src[sizeof(WCHAR) * MAX_PATH + 2];
        BYTE odd_dst[sizeof(WCHAR) * MAX_PATH + 2];
        memset(odd_src, 0x33, sizeof(odd_src));
        memset(odd_dst, 0x44, sizeof(odd_dst));
        memcpy(odd_src + 1, p_bmp, (wcslen(p_bmp) + 1) * sizeof(WCHAR));
        memcpy(odd_dst + 1, p_png, (wcslen(p_png) + 1) * sizeof(WCHAR));
        CHECK(p_convert_gfx((LPCWSTR)(const void *)(odd_src + 1),
                            (LPCWSTR)(const void *)(odd_dst + 1), 0u) == S_OK);
        BYTE head[16];
        DWORD got = 0;
        static const BYTE kPngSig[8] = { 0x89, 'P', 'N', 'G', 0x0D, 0x0A, 0x1A, 0x0A };
        CHECK(read_file_head(p_png, head, sizeof(head), &got) && got >= 8u);
        CHECK(memcmp(head, kPngSig, 8) == 0);

        // Existing destination without replace flag -> 0x800700B7 (ERROR_ALREADY_EXISTS).
        CHECK(p_convert_gfx(p_bmp, p_png, 0u) == HR_ALREADY_EXISTS);
        CHECK(p_convert_gfx(p_missing, p_png, 1u) == HR_FILE_NOT_FOUND);
        CHECK(read_file_head(p_png, head, sizeof(head), &got) && got >= 8u);
        CHECK(memcmp(head, kPngSig, 8) == 0);
        CHECK(p_convert_gfx(p_bmp, p_png, 1u) == S_OK);

        // Positive PNG -> BMP roundtrip.
        CHECK(p_convert_gfx(p_png, p_bmp2, 0u) == S_OK);
        CHECK(read_file_head(p_bmp2, head, sizeof(head), &got) && got >= 2u);
        CHECK(head[0] == 'B' && head[1] == 'M');

        // Positive COM CLSID_ShellImageDataFactory override.
        GuestImgObj img_obj;
        memset(&img_obj, 0, sizeof(img_obj));
        img_obj.vtbl = kImgVtbl;
        GuestImgFactory fac_obj = { kFacVtbl, &img_obj };
        DWORD cookie = 0;
        CHECK(p_CoRegisterClassObject(&kClsidShellImageDataFactory, &fac_obj, 1u, 1u, &cookie) == S_OK);
        CHECK(p_convert_gfx(p_bmp, p_com, 0u) == S_OK);
        CHECK(img_obj.steps == 0x1Fu);
        CHECK(img_obj.last_remember == TRUE);
        CHECK(wcscmp(img_obj.last_from, p_bmp) == 0 && wcscmp(img_obj.last_to, p_com) == 0);
        CHECK(p_CoRevokeClassObject(cookie) == S_OK);

        DeleteFileW(p_bmp);
        DeleteFileW(p_png);
        DeleteFileW(p_bmp2);
        DeleteFileW(p_xyz);
        DeleteFileW(p_com);
    }

    VirtualFree(region, 0, MEM_RELEASE);
    puts("PASS zero_ord102");
    return 0;
}
