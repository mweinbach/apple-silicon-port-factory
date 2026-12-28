// Dynamic Win64 guest-only positive fixture for msctf.dll!TF_RunInputCPL()
// (HRESULT WINAPI TF_RunInputCPL(void), retail x64 msctf.dll RVA 0x94c90):
//   - Runs inside the harness's isolated per-test guest C: drive
//     (TRANSLATOR_HOME / AW2_DRIVE_C set per test and per execution mode).
//   - Confirms TF_RunInputCPL() fails when guest C:\Windows\System32\Rundll32.exe
//     is absent, then exclusively installs:
//       * C:\Windows\System32\Rundll32.exe via CopyFileW(self, ..., TRUE)
//       * C:\Windows\System32\input.dll as a real standalone relocatable PE32+
//         AMD64 DLL exporting CPlApplet (no host interaction or overwrites)
//   - Calls msctf!TF_RunInputCPL() via dynamic LoadLibraryW/GetProcAddress and
//     waits (bounded) for a unique guest completion signal written atomically
//     by the spawned Rundll32.exe child.
//   - In child mode (guarded against recursion by image name + env sentinel),
//     verifies the exact guest image path and exact command line
//     "RunDll32.exe shell32.dll,Control_RunDLL C:\Windows\System32\input.dll",
//     loads C:\Windows\System32\input.dll via LoadLibraryW/GetProcAddress,
//     exercises CPlApplet lifecycle messages, unloads input.dll, and writes
//     the real applet data into the unique guest signal file.
//   - Cleans up only files exclusively created by this run.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define CPL_MSG_INIT       1u
#define CPL_MSG_GETCOUNT   2u
#define CPL_MSG_INQUIRE    3u
#define CPL_MSG_DBLCLK     5u
#define CPL_MSG_STOP       6u
#define CPL_MSG_EXIT       7u
#define CPL_MSG_NEWINQUIRE 8u

#define SIGNAL_MAGIC       0x3970C940u
#define SIGNAL_VERSION     1u
#define APPLET_LDATA       0x3970C940A1B2C3D4ull
#define APPLET_HELP_CTX    0x397u
#define WAIT_POLL_MS       25u
#define WAIT_MAX_POLLS     400u /* 10 seconds bounded wait */

typedef HRESULT (WINAPI *fn_tf_run_input_cpl)(void);
typedef LONG (WINAPI *fn_cpl_applet)(HWND, UINT, LPARAM, LPARAM);

#pragma pack(push, 1)
typedef struct TestCplInfo {
    int32_t idIcon;
    int32_t idName;
    int32_t idInfo;
    int64_t lData;
} TestCplInfo;

typedef struct TestNewCplInfoW {
    uint32_t dwSize;
    uint32_t dwFlags;
    uint32_t dwHelpContext;
    int64_t  lData;
    uint64_t hIcon;
    wchar_t  szName[32];
    wchar_t  szInfo[64];
    wchar_t  szHelpFile[128];
} TestNewCplInfoW;
#pragma pack(pop)

_Static_assert(sizeof(wchar_t) == 2u, "Win64 wchar_t must be UTF-16");
_Static_assert(sizeof(TestCplInfo) == 20u, "CPLINFO packed size");
_Static_assert(offsetof(TestCplInfo, lData) == 0x0Cu, "CPLINFO.lData offset");
_Static_assert(sizeof(TestNewCplInfoW) == 0x1DCu, "NEWCPLINFOW packed size");
_Static_assert(offsetof(TestNewCplInfoW, lData) == 0x0Cu, "NEWCPLINFOW.lData offset");
_Static_assert(offsetof(TestNewCplInfoW, hIcon) == 0x14u, "NEWCPLINFOW.hIcon offset");
_Static_assert(offsetof(TestNewCplInfoW, szName) == 0x1Cu, "NEWCPLINFOW.szName offset");
_Static_assert(offsetof(TestNewCplInfoW, szInfo) == 0x5Cu, "NEWCPLINFOW.szInfo offset");

typedef struct ChildSignal {
    uint32_t magic;
    uint32_t version;
    uint32_t child_pid;
    uint32_t ok;
    uint32_t fail_line;
    uint32_t init_ret;
    uint32_t count_ret;
    uint32_t attach_count;
    uint32_t init_count;
    uint32_t dblclk_before;
    uint32_t dblclk_after;
    uint32_t newinfo_size;
    uint32_t help_context;
    uint32_t reserved;
    uint64_t ldata;
    uint64_t nonce;
    wchar_t  applet_name[32];
    wchar_t  applet_info[64];
    wchar_t  child_image[128];
    wchar_t  child_cmdline[160];
} ChildSignal;

static const wchar_t k_env_child[]   = L"ZERO_INPUT397_CHILD";
static const wchar_t k_env_signal[]  = L"ZERO_INPUT397_SIGNAL";
static const wchar_t k_env_staging[] = L"ZERO_INPUT397_STAGING";
static const wchar_t k_env_nonce[]   = L"ZERO_INPUT397_NONCE";

static const wchar_t k_sys32_dir[]   = L"C:\\Windows\\System32";
static const wchar_t k_rundll32[]    = L"C:\\Windows\\System32\\Rundll32.exe";
static const wchar_t k_input_dll[]   = L"C:\\Windows\\System32\\input.dll";
static const wchar_t k_expect_cmd[]  =
    L"RunDll32.exe shell32.dll,Control_RunDLL C:\\Windows\\System32\\input.dll";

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

static wchar_t ascii_lower_w(wchar_t c) {
    return (c >= L'A' && c <= L'Z') ? (wchar_t)(c + (L'a' - L'A')) : c;
}

static int wcsieq(const wchar_t *a, const wchar_t *b) {
    while (*a && *b) {
        if (ascii_lower_w(*a) != ascii_lower_w(*b)) {
            return 0;
        }
        a++;
        b++;
    }
    return *a == 0 && *b == 0;
}

static int ends_with_icase_w(const wchar_t *s, const wchar_t *suffix) {
    size_t slen = wcslen(s);
    size_t suflen = wcslen(suffix);
    if (suflen > slen) {
        return 0;
    }
    return wcsieq(s + (slen - suflen), suffix);
}

static int is_guest_drive_c(const wchar_t *path) {
    return (path[0] == L'C' || path[0] == L'c') && path[1] == L':' && path[2] == L'\\';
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

static int append_hex_u64_w(wchar_t *dst, size_t cap, uint64_t val, int digits) {
    static const wchar_t hex[] = L"0123456789abcdef";
    wchar_t tmp[17];
    if (digits < 1 || digits > 16) {
        return 0;
    }
    for (int i = digits - 1; i >= 0; i--) {
        tmp[i] = hex[val & 0xFu];
        val >>= 4;
    }
    tmp[digits] = 0;
    return wappend(dst, cap, tmp);
}

static int parse_hex_u64_w(const wchar_t *s, uint64_t *out) {
    if (!s || !s[0]) {
        return 0;
    }
    uint64_t v = 0;
    size_t n = 0;
    while (*s) {
        uint64_t d = 0;
        if (*s >= L'0' && *s <= L'9') {
            d = (uint64_t)(*s - L'0');
        } else if (*s >= L'a' && *s <= L'f') {
            d = (uint64_t)(*s - L'a' + 10);
        } else if (*s >= L'A' && *s <= L'F') {
            d = (uint64_t)(*s - L'A' + 10);
        } else {
            return 0;
        }
        if (++n > 16u) {
            return 0;
        }
        v = (v << 4) | d;
        s++;
    }
    *out = v;
    return 1;
}

static int write_new_file_w(const wchar_t *path, const void *data, DWORD len, int *created) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    if (created) {
        *created = 1;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok ? 1 : 0;
}

// Build a standalone relocatable Win64 PE32+ Control Panel applet DLL
// (0x800 bytes on disk, 0x4000 mapped: .text @0x1000, .rdata @0x2000,
// .data @0x3000) exporting CPlApplet:
//   - Pure RIP-relative leaf AMD64 code using only Win64 volatile registers.
//   - DllMain @ RVA 0x1000 increments .data+0x00 (attach) / .data+0x04 (detach).
//   - CPlApplet @ RVA 0x1040 handles CPL_INIT(1), CPL_GETCOUNT(2),
//     CPL_INQUIRE(3) (reports attach/init/dblclk counts and k_ldata),
//     CPL_NEWINQUIRE(8) (dwSize=0x1DC, dwHelpContext=0x397, lData=k_ldata,
//     szName=L"Input397", szInfo=L"TF_RunInputCPL"), CPL_DBLCLK(5),
//     CPL_STOP(6), and CPL_EXIT(7).
static void build_input_dll(BYTE img[0x800]) {
    memset(img, 0, 0x800);
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // AMD64
    put_u16(img + 0x86, 3u);      // NumberOfSections
    put_u16(img + 0x94, 240u);    // SizeOfOptionalHeader (PE32+)
    put_u16(img + 0x96, 0x2022u); // DLL | LARGE_ADDRESS_AWARE | EXECUTABLE_IMAGE

    size_t opt = 0x98;
    put_u16(img + opt + 0, 0x020Bu);          // PE32+
    put_u32(img + opt + 16, 0x1000u);         // AddressOfEntryPoint (DllMain)
    put_u64(img + opt + 24, 0x180000000ull);  // ImageBase
    put_u32(img + opt + 32, 0x1000u);         // SectionAlignment
    put_u32(img + opt + 36, 0x200u);          // FileAlignment
    put_u16(img + opt + 40, 6u);
    put_u16(img + opt + 48, 6u);
    put_u32(img + opt + 56, 0x4000u);         // SizeOfImage
    put_u32(img + opt + 60, 0x200u);          // SizeOfHeaders
    put_u16(img + opt + 68, 3u);              // Subsystem = CUI
    put_u16(img + opt + 70, 0x0040u);         // DYNAMIC_BASE
    put_u64(img + opt + 72, 0x100000ull);
    put_u64(img + opt + 80, 0x10000ull);
    put_u64(img + opt + 88, 0x100000ull);
    put_u64(img + opt + 96, 0x10000ull);
    put_u32(img + opt + 108, 16u);
    // DataDirectory[0]: Export Directory @ RVA 0x2000, size 0x80
    put_u32(img + opt + 112, 0x2000u);
    put_u32(img + opt + 116, 0x80u);

    size_t sh = opt + 240u;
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

    // RVA 0x1000: DllMain (increments .data+0x00 on attach, .data+0x04 on detach)
    static const BYTE code_dllmain[] = {
        0x83, 0xFA, 0x01, 0x75, 0x08, 0xFF, 0x05, 0xF5, 0x1F, 0x00, 0x00, 0xEB,
        0x0A, 0x85, 0xD2, 0x75, 0x06, 0xFF, 0x05, 0xED, 0x1F, 0x00, 0x00, 0xB8,
        0x01, 0x00, 0x00, 0x00, 0xC3,
    };
    memcpy(img + 0x200, code_dllmain, sizeof(code_dllmain));

    // RVA 0x1040: CPlApplet(rcx=hwnd, edx=uMsg, r8=lParam1, r9=lParam2)
    static const BYTE code_cpl_applet[] = {
        0x4C, 0x8D, 0x15, 0xB9, 0x1F, 0x00, 0x00, 0x83, 0xFA, 0x01, 0x75, 0x0A,
        0x41, 0xFF, 0x42, 0x08, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3, 0x83, 0xFA,
        0x02, 0x75, 0x06, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3, 0x83, 0xFA, 0x03,
        0x75, 0x36, 0x4D, 0x85, 0xC0, 0x0F, 0x85, 0xE5, 0x00, 0x00, 0x00, 0x4D,
        0x85, 0xC9, 0x0F, 0x84, 0xDC, 0x00, 0x00, 0x00, 0x41, 0x8B, 0x02, 0x41,
        0x89, 0x01, 0x41, 0x8B, 0x42, 0x08, 0x41, 0x89, 0x41, 0x04, 0x41, 0x8B,
        0x42, 0x0C, 0x41, 0x89, 0x41, 0x08, 0x48, 0x8B, 0x05, 0xEB, 0x0F, 0x00,
        0x00, 0x49, 0x89, 0x41, 0x0C, 0x31, 0xC0, 0xC3, 0x83, 0xFA, 0x08, 0x75,
        0x73, 0x4D, 0x85, 0xC0, 0x0F, 0x85, 0xAA, 0x00, 0x00, 0x00, 0x4D, 0x85,
        0xC9, 0x0F, 0x84, 0xA1, 0x00, 0x00, 0x00, 0x41, 0xC7, 0x01, 0xDC, 0x01,
        0x00, 0x00, 0x41, 0x8B, 0x42, 0x0C, 0x41, 0x89, 0x41, 0x04, 0x41, 0xC7,
        0x41, 0x08, 0x97, 0x03, 0x00, 0x00, 0x48, 0x8B, 0x05, 0xAF, 0x0F, 0x00,
        0x00, 0x49, 0x89, 0x41, 0x0C, 0x31, 0xC0, 0x49, 0x89, 0x41, 0x14, 0x4C,
        0x8D, 0x1D, 0xAE, 0x0F, 0x00, 0x00, 0x31, 0xC9, 0x66, 0x41, 0x8B, 0x04,
        0x4B, 0x66, 0x41, 0x89, 0x44, 0x49, 0x1C, 0xFF, 0xC1, 0x83, 0xF9, 0x09,
        0x72, 0xEE, 0x4C, 0x8D, 0x1D, 0xC3, 0x0F, 0x00, 0x00, 0x31, 0xC9, 0x66,
        0x41, 0x8B, 0x04, 0x4B, 0x66, 0x41, 0x89, 0x44, 0x49, 0x5C, 0xFF, 0xC1,
        0x83, 0xF9, 0x0F, 0x72, 0xEE, 0x31, 0xC0, 0xC3, 0x83, 0xFA, 0x05, 0x75,
        0x15, 0x4D, 0x85, 0xC0, 0x75, 0x36, 0x4C, 0x3B, 0x0D, 0x5B, 0x0F, 0x00,
        0x00, 0x75, 0x2D, 0x41, 0xFF, 0x42, 0x0C, 0x31, 0xC0, 0xC3, 0x83, 0xFA,
        0x06, 0x75, 0x15, 0x4D, 0x85, 0xC0, 0x75, 0x1C, 0x4C, 0x3B, 0x0D, 0x41,
        0x0F, 0x00, 0x00, 0x75, 0x13, 0x41, 0xFF, 0x42, 0x10, 0x31, 0xC0, 0xC3,
        0x83, 0xFA, 0x07, 0x75, 0x04, 0x41, 0xFF, 0x42, 0x14, 0x31, 0xC0, 0xC3,
        0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3,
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

    static const char dll_name[] = "input.dll";
    static const char exp_name[] = "CPlApplet";
    memcpy(img + 0x440, dll_name, sizeof(dll_name));
    memcpy(img + 0x450, exp_name, sizeof(exp_name));

    // RVA 0x2080 (raw 0x480): 64-bit applet lData constant.
    put_u64(img + 0x480, APPLET_LDATA);

    // RVA 0x2090 (raw 0x490): L"Input397\0" (9 UTF-16 code units).
    static const uint16_t k_name[] = {
        'I', 'n', 'p', 'u', 't', '3', '9', '7', 0
    };
    memcpy(img + 0x490, k_name, sizeof(k_name));

    // RVA 0x20C0 (raw 0x4C0): L"TF_RunInputCPL\0" (15 UTF-16 code units).
    static const uint16_t k_info[] = {
        'T', 'F', '_', 'R', 'u', 'n', 'I', 'n', 'p', 'u', 't', 'C', 'P', 'L', 0
    };
    memcpy(img + 0x4C0, k_info, sizeof(k_info));
}

static int next_ws_token(const wchar_t **cursor, wchar_t *out, size_t cap) {
    const wchar_t *p = *cursor;
    while (*p == L' ' || *p == L'\t') {
        p++;
    }
    if (*p == 0) {
        *cursor = p;
        return 0;
    }
    size_t n = 0;
    while (*p && *p != L' ' && *p != L'\t') {
        if (n + 1u >= cap) {
            return -1;
        }
        out[n++] = *p++;
    }
    out[n] = 0;
    *cursor = p;
    return 1;
}

static void publish_child_signal(
    const wchar_t *staging_path,
    const wchar_t *signal_path,
    const ChildSignal *sig
) {
    if (!staging_path[0] || !signal_path[0]) {
        return;
    }
    if (!is_guest_drive_c(staging_path) || !is_guest_drive_c(signal_path)) {
        return;
    }
    int created = 0;
    if (write_new_file_w(staging_path, sig, (DWORD)sizeof(*sig), &created)) {
        if (!MoveFileW(staging_path, signal_path)) {
            DeleteFileW(staging_path);
        }
    } else if (created) {
        DeleteFileW(staging_path);
    }
}

#define CHILD_EXPECT(expr) do { if (!(expr)) { \
    sig.fail_line = (uint32_t)__LINE__; \
    fprintf(stderr, "FAIL: child line %d: %s (last error %lu)\n", \
            __LINE__, #expr, (unsigned long)GetLastError()); \
    goto child_done; \
} } while (0)

static int run_as_child(const wchar_t *self_path) {
    ChildSignal sig;
    memset(&sig, 0, sizeof(sig));
    sig.magic = SIGNAL_MAGIC;
    sig.version = SIGNAL_VERSION;
    sig.child_pid = GetCurrentProcessId();

    wchar_t signal_path[MAX_PATH];
    wchar_t staging_path[MAX_PATH];
    wchar_t nonce_str[32];
    memset(signal_path, 0, sizeof(signal_path));
    memset(staging_path, 0, sizeof(staging_path));
    memset(nonce_str, 0, sizeof(nonce_str));

    DWORD slen = GetEnvironmentVariableW(k_env_signal, signal_path, MAX_PATH);
    DWORD tlen = GetEnvironmentVariableW(k_env_staging, staging_path, MAX_PATH);
    DWORD nlen = GetEnvironmentVariableW(k_env_nonce, nonce_str, 32u);

    HMODULE h_input = NULL;

    CHILD_EXPECT(slen > 0 && slen < MAX_PATH && is_guest_drive_c(signal_path));
    CHILD_EXPECT(tlen > 0 && tlen < MAX_PATH && is_guest_drive_c(staging_path));
    CHILD_EXPECT(nlen > 0 && nlen < 32u);
    CHILD_EXPECT(parse_hex_u64_w(nonce_str, &sig.nonce) && sig.nonce != 0ull);

    CHILD_EXPECT(wcsieq(self_path, k_rundll32));
    CHILD_EXPECT(wcopy(sig.child_image, sizeof(sig.child_image) / sizeof(sig.child_image[0]), self_path));

    const wchar_t *cmdline = GetCommandLineW();
    CHILD_EXPECT(cmdline != NULL);
    CHILD_EXPECT(wcopy(sig.child_cmdline, sizeof(sig.child_cmdline) / sizeof(sig.child_cmdline[0]), cmdline));
    CHILD_EXPECT(wcscmp(cmdline, k_expect_cmd) == 0);

    wchar_t tok0[64];
    wchar_t tok1[64];
    wchar_t tok2[MAX_PATH];
    wchar_t tok3[16];
    const wchar_t *cur = cmdline;
    CHILD_EXPECT(next_ws_token(&cur, tok0, 64u) == 1 && wcscmp(tok0, L"RunDll32.exe") == 0);
    CHILD_EXPECT(next_ws_token(&cur, tok1, 64u) == 1 && wcscmp(tok1, L"shell32.dll,Control_RunDLL") == 0);
    CHILD_EXPECT(next_ws_token(&cur, tok2, MAX_PATH) == 1 && wcscmp(tok2, k_input_dll) == 0);
    CHILD_EXPECT(next_ws_token(&cur, tok3, 16u) == 0);

    // Load the real guest C:\Windows\System32\input.dll PE32+ and invoke CPlApplet.
    h_input = LoadLibraryW(tok2);
    CHILD_EXPECT(h_input != NULL && !is_port_builtin(h_input));
    CHILD_EXPECT(GetModuleHandleW(tok2) == h_input);

    fn_cpl_applet pCPlApplet = (fn_cpl_applet)(void *)GetProcAddress(h_input, "CPlApplet");
    CHILD_EXPECT(pCPlApplet != NULL);

    LONG r_init = pCPlApplet(NULL, CPL_MSG_INIT, 0, 0);
    CHILD_EXPECT(r_init == 1);
    sig.init_ret = (uint32_t)r_init;

    LONG r_count = pCPlApplet(NULL, CPL_MSG_GETCOUNT, 0, 0);
    CHILD_EXPECT(r_count == 1);
    sig.count_ret = (uint32_t)r_count;

    TestCplInfo info_before;
    memset(&info_before, 0, sizeof(info_before));
    CHILD_EXPECT(pCPlApplet(NULL, CPL_MSG_INQUIRE, 0, (LPARAM)&info_before) == 0);
    CHILD_EXPECT(info_before.idIcon == 1 && info_before.idName == 1 && info_before.idInfo == 0);
    CHILD_EXPECT((uint64_t)info_before.lData == APPLET_LDATA);
    sig.dblclk_before = (uint32_t)info_before.idInfo;

    TestNewCplInfoW ninfo;
    memset(&ninfo, 0, sizeof(ninfo));
    CHILD_EXPECT(pCPlApplet(NULL, CPL_MSG_NEWINQUIRE, 0, (LPARAM)&ninfo) == 0);
    CHILD_EXPECT(ninfo.dwSize == sizeof(TestNewCplInfoW));
    CHILD_EXPECT(ninfo.dwHelpContext == APPLET_HELP_CTX);
    CHILD_EXPECT((uint64_t)ninfo.lData == APPLET_LDATA);
    CHILD_EXPECT(wcscmp(ninfo.szName, L"Input397") == 0);
    CHILD_EXPECT(wcscmp(ninfo.szInfo, L"TF_RunInputCPL") == 0);

    CHILD_EXPECT(pCPlApplet(NULL, CPL_MSG_DBLCLK, 0, (LPARAM)info_before.lData) == 0);

    TestCplInfo info_after;
    memset(&info_after, 0, sizeof(info_after));
    CHILD_EXPECT(pCPlApplet(NULL, CPL_MSG_INQUIRE, 0, (LPARAM)&info_after) == 0);
    CHILD_EXPECT(info_after.idIcon == 1 && info_after.idName == 1 && info_after.idInfo == 1);
    CHILD_EXPECT((uint64_t)info_after.lData == APPLET_LDATA);

    CHILD_EXPECT(pCPlApplet(NULL, CPL_MSG_STOP, 0, (LPARAM)info_before.lData) == 0);
    CHILD_EXPECT(pCPlApplet(NULL, CPL_MSG_EXIT, 0, 0) == 0);

    CHILD_EXPECT(FreeLibrary(h_input) != 0);
    h_input = NULL;
    CHILD_EXPECT(GetModuleHandleW(tok2) == NULL);

    sig.attach_count = (uint32_t)info_after.idIcon;
    sig.init_count = (uint32_t)info_after.idName;
    sig.dblclk_after = (uint32_t)info_after.idInfo;
    sig.newinfo_size = ninfo.dwSize;
    sig.help_context = ninfo.dwHelpContext;
    sig.ldata = (uint64_t)ninfo.lData;
    CHILD_EXPECT(wcopy(sig.applet_name, 32u, ninfo.szName));
    CHILD_EXPECT(wcopy(sig.applet_info, 64u, ninfo.szInfo));
    sig.ok = 1u;

child_done:
    if (h_input != NULL) {
        FreeLibrary(h_input);
    }
    publish_child_signal(staging_path, signal_path, &sig);
    return sig.ok ? 0 : 1;
}

#define PARENT_EXPECT(expr) do { if (!(expr)) { \
    fprintf(stderr, "FAIL: line %d: %s (last error %lu)\n", \
            __LINE__, #expr, (unsigned long)GetLastError()); \
    goto cleanup; \
} } while (0)

int main(void) {
    wchar_t self_path[MAX_PATH];
    memset(self_path, 0, sizeof(self_path));
    DWORD self_len = GetModuleFileNameW(NULL, self_path, MAX_PATH);
    CHECK(self_len > 0 && self_len < MAX_PATH);

    // Recursion guard: if launched as Rundll32.exe or with child sentinel set,
    // never re-invoke TF_RunInputCPL or touch guest System32 files.
    wchar_t guard_buf[8];
    if (ends_with_icase_w(self_path, L"\\Rundll32.exe") ||
        GetEnvironmentVariableW(k_env_child, guard_buf, 8u) > 0) {
        return run_as_child(self_path);
    }

    int rc = 1;
    int created_rundll32 = 0;
    int created_input_dll = 0;
    int owned_signal = 0;
    int env_set = 0;
    HMODULE msctf = NULL;

    wchar_t signal_path[MAX_PATH];
    wchar_t staging_path[MAX_PATH];
    memset(signal_path, 0, sizeof(signal_path));
    memset(staging_path, 0, sizeof(staging_path));

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    PARENT_EXPECT(k32 != NULL && is_port_builtin(k32));

    msctf = LoadLibraryW(L"msctf.dll");
    PARENT_EXPECT(msctf != NULL && is_port_builtin(msctf));

    fn_tf_run_input_cpl pTF_RunInputCPL =
        (fn_tf_run_input_cpl)(void *)GetProcAddress(msctf, "TF_RunInputCPL");
    PARENT_EXPECT(pTF_RunInputCPL != NULL);

    // Verify private guest C:\Windows\System32 and C:\ temp root are clean.
    wchar_t sys_dir[MAX_PATH];
    memset(sys_dir, 0, sizeof(sys_dir));
    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    PARENT_EXPECT(sys_len > 0 && sys_len < MAX_PATH && wcsieq(sys_dir, k_sys32_dir));

    DWORD sys_attr = GetFileAttributesW(k_sys32_dir);
    PARENT_EXPECT(sys_attr != INVALID_FILE_ATTRIBUTES && (sys_attr & FILE_ATTRIBUTE_DIRECTORY) != 0);

    // Never overwrite pre-existing guest System32 files.
    PARENT_EXPECT(GetFileAttributesW(k_rundll32) == INVALID_FILE_ATTRIBUTES);
    PARENT_EXPECT(GetFileAttributesW(k_input_dll) == INVALID_FILE_ATTRIBUTES);

    // Without guest C:\Windows\System32\Rundll32.exe, TF_RunInputCPL must fail.
    HRESULT hr_missing = pTF_RunInputCPL();
    PARENT_EXPECT(FAILED(hr_missing));

    // Exclusively install guest Rundll32.exe (copy of self) and real PE32+ input.dll.
    PARENT_EXPECT(CopyFileW(self_path, k_rundll32, TRUE) != 0);
    created_rundll32 = 1;

    BYTE input_pe[0x800];
    build_input_dll(input_pe);
    PARENT_EXPECT(write_new_file_w(k_input_dll, input_pe, (DWORD)sizeof(input_pe), &created_input_dll));

    // Construct unique guest completion signal paths strictly under GetTempPathW.
    wchar_t tmp_root[MAX_PATH];
    memset(tmp_root, 0, sizeof(tmp_root));
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_root);
    PARENT_EXPECT(tmp_len > 0 && tmp_len < MAX_PATH - 64u && is_guest_drive_c(tmp_root));

    DWORD parent_pid = GetCurrentProcessId();
    DWORD tick = GetTickCount();
    uint64_t expected_nonce = (((uint64_t)parent_pid << 32) | (uint64_t)tick) ^ 0xA55A397013572468ull;
    if (expected_nonce == 0ull) {
        expected_nonce = 0x397013572468ACE1ull;
    }

    PARENT_EXPECT(wcopy(signal_path, MAX_PATH, tmp_root));
    PARENT_EXPECT(wappend(signal_path, MAX_PATH, L"z397_"));
    PARENT_EXPECT(append_hex_u64_w(signal_path, MAX_PATH, (uint64_t)parent_pid, 8));
    PARENT_EXPECT(wappend(signal_path, MAX_PATH, L"_"));
    PARENT_EXPECT(append_hex_u64_w(signal_path, MAX_PATH, (uint64_t)tick, 8));
    PARENT_EXPECT(wcopy(staging_path, MAX_PATH, signal_path));
    PARENT_EXPECT(wappend(signal_path, MAX_PATH, L".sig"));
    PARENT_EXPECT(wappend(staging_path, MAX_PATH, L".tmp"));

    PARENT_EXPECT(GetFileAttributesW(signal_path) == INVALID_FILE_ATTRIBUTES);
    PARENT_EXPECT(GetFileAttributesW(staging_path) == INVALID_FILE_ATTRIBUTES);
    owned_signal = 1;

    wchar_t nonce_str[20];
    nonce_str[0] = 0;
    PARENT_EXPECT(append_hex_u64_w(nonce_str, 20u, expected_nonce, 16));

    PARENT_EXPECT(SetEnvironmentVariableW(k_env_child, L"1") != 0);
    env_set = 1;
    PARENT_EXPECT(SetEnvironmentVariableW(k_env_signal, signal_path) != 0);
    PARENT_EXPECT(SetEnvironmentVariableW(k_env_staging, staging_path) != 0);
    PARENT_EXPECT(SetEnvironmentVariableW(k_env_nonce, nonce_str) != 0);

    // Positive call: interactive SID check passes and launches guest Rundll32.exe.
    HRESULT hr = pTF_RunInputCPL();
    PARENT_EXPECT(hr == S_OK);

    // Clear child env vars in parent immediately after CreateProcessW returns.
    SetEnvironmentVariableW(k_env_child, NULL);
    SetEnvironmentVariableW(k_env_signal, NULL);
    SetEnvironmentVariableW(k_env_staging, NULL);
    SetEnvironmentVariableW(k_env_nonce, NULL);
    env_set = 0;

    // Bounded wait for child's atomic completion signal.
    ChildSignal sig;
    memset(&sig, 0, sizeof(sig));
    int got_signal = 0;
    for (DWORD i = 0; i < WAIT_MAX_POLLS; i++) {
        HANDLE h = CreateFileW(
            signal_path, GENERIC_READ, FILE_SHARE_READ, NULL,
            OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL
        );
        if (h != INVALID_HANDLE_VALUE) {
            DWORD got = 0;
            BOOL ok = ReadFile(h, &sig, (DWORD)sizeof(sig), &got, NULL);
            CloseHandle(h);
            PARENT_EXPECT(ok && got == (DWORD)sizeof(sig));
            got_signal = 1;
            break;
        }
        Sleep(WAIT_POLL_MS);
    }
    PARENT_EXPECT(got_signal == 1);

    PARENT_EXPECT(sig.magic == SIGNAL_MAGIC);
    PARENT_EXPECT(sig.version == SIGNAL_VERSION);
    PARENT_EXPECT(sig.ok == 1u && sig.fail_line == 0u);
    PARENT_EXPECT(sig.child_pid != 0u && sig.child_pid != parent_pid);
    PARENT_EXPECT(sig.nonce == expected_nonce);
    PARENT_EXPECT(sig.init_ret == 1u);
    PARENT_EXPECT(sig.count_ret == 1u);
    PARENT_EXPECT(sig.attach_count == 1u);
    PARENT_EXPECT(sig.init_count == 1u);
    PARENT_EXPECT(sig.dblclk_before == 0u);
    PARENT_EXPECT(sig.dblclk_after == 1u);
    PARENT_EXPECT(sig.newinfo_size == sizeof(TestNewCplInfoW));
    PARENT_EXPECT(sig.help_context == APPLET_HELP_CTX);
    PARENT_EXPECT(sig.ldata == APPLET_LDATA);
    PARENT_EXPECT(wcscmp(sig.applet_name, L"Input397") == 0);
    PARENT_EXPECT(wcscmp(sig.applet_info, L"TF_RunInputCPL") == 0);
    PARENT_EXPECT(wcsieq(sig.child_image, k_rundll32));
    PARENT_EXPECT(wcscmp(sig.child_cmdline, k_expect_cmd) == 0);

    rc = 0;

cleanup:
    if (env_set) {
        SetEnvironmentVariableW(k_env_child, NULL);
        SetEnvironmentVariableW(k_env_signal, NULL);
        SetEnvironmentVariableW(k_env_staging, NULL);
        SetEnvironmentVariableW(k_env_nonce, NULL);
    }
    if (owned_signal) {
        if (signal_path[0]) {
            DeleteFileW(signal_path);
        }
        if (staging_path[0]) {
            DeleteFileW(staging_path);
        }
    }
    if (created_input_dll) {
        DeleteFileW(k_input_dll);
    }
    if (created_rundll32) {
        DeleteFileW(k_rundll32);
    }
    if (msctf != NULL) {
        FreeLibrary(msctf);
    }
    if (rc == 0) {
        puts("PASS zero_input397");
    }
    return rc;
}
