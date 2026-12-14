// Dynamic Win64 guest test for verified imm32.dll client/DPI exports:
//   ImmLockClientImc, ImmUnlockClientImc, ImmLockImeDpi, ImmUnlockImeDpi
// Verifies retail Win64 CLIENTIMC (0x58) and IMEDPI (0xE0) layouts, genuine
// shared INPUTCONTEXT backing (LocalLock(hInputContext) == ImmLockIMC(himc)),
// embedded RTL_CRITICAL_SECTION usability, nested/cross-thread locking,
// deferred destroy-while-locked teardown, real staged System32 PE32+ .ime
// loading + live execution through IMEDPI function pointers + ImmFreeLayout
// pin protection, unaligned/forged/RO pointer rejection, per-thread
// ImmDisableLegacyIME gating, and withheld ImmSendMessageToActiveDefImeWndW.
#undef _WIN32_WINNT
#include "check.h"
#include <imm.h>
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define INPUTCONTEXTDX_SIZE  0x190u
#define CLIENTIMC_WIDE       0x0001u
#define CLIENTIMC_DESTROY    0x0040u
#define CLIENTIMC_LOCKED     0x0100u
#define IMEDPI_FLAG_UNLOADED 0x0001u

typedef struct {
    HANDLE           hInputContext; // 0x00
    LONG             cLockObj;      // 0x08
    DWORD            dwFlags;       // 0x0C
    DWORD            dwCompatFlags; // 0x10
    DWORD            _pad0;         // 0x14
    CRITICAL_SECTION cs;            // 0x18..0x40
    UINT             uCodePage;     // 0x40
    DWORD            _pad1;         // 0x44
    HKL              hKL;           // 0x48
    BOOL             fCtfIme;       // 0x50
    DWORD            _pad2;         // 0x54
} CLIENTIMC_W64;

_Static_assert(sizeof(CLIENTIMC_W64) == 0x58, "Win64 CLIENTIMC size");
_Static_assert(offsetof(CLIENTIMC_W64, hInputContext) == 0x00, "hInputContext");
_Static_assert(offsetof(CLIENTIMC_W64, cLockObj) == 0x08, "cLockObj");
_Static_assert(offsetof(CLIENTIMC_W64, dwFlags) == 0x0C, "dwFlags");
_Static_assert(offsetof(CLIENTIMC_W64, dwCompatFlags) == 0x10, "dwCompatFlags");
_Static_assert(offsetof(CLIENTIMC_W64, cs) == 0x18, "cs");
_Static_assert(offsetof(CLIENTIMC_W64, uCodePage) == 0x40, "uCodePage");
_Static_assert(offsetof(CLIENTIMC_W64, hKL) == 0x48, "hKL");
_Static_assert(offsetof(CLIENTIMC_W64, fCtfIme) == 0x50, "fCtfIme");

typedef LRESULT (WINAPI *fn_ImeEscape)(HIMC, UINT, LPVOID);

typedef struct IMEDPI_W64 {
    struct IMEDPI_W64 *pNext;                  // 0x00
    HINSTANCE          hInst;                  // 0x08
    HKL                hKL;                    // 0x10
    DWORD              ImeInfo[7];             // 0x18..0x34
    UINT               uCodePage;              // 0x34
    WCHAR              szUIClass[16];          // 0x38..0x58
    DWORD              cLockObj;               // 0x58
    DWORD              dwFlags;                // 0x5C
    void              *ImeInquire;             // 0x60
    void              *ImeConversionList;      // 0x68
    void              *ImeRegisterWord;        // 0x70
    void              *ImeUnregisterWord;      // 0x78
    void              *ImeGetRegisterWordStyle;// 0x80
    void              *ImeEnumRegisterWord;    // 0x88
    void              *ImeConfigure;           // 0x90
    void              *ImeDestroy;             // 0x98
    void              *ImeEscape;              // 0xA0
    void              *ImeProcessKey;          // 0xA8
    void              *ImeSelect;              // 0xB0
    void              *ImeSetActiveContext;    // 0xB8
    void              *ImeToAsciiEx;           // 0xC0
    void              *NotifyIME;              // 0xC8
    void              *ImeSetCompositionString;// 0xD0
    void              *ImeGetImeMenuItems;     // 0xD8
} IMEDPI_W64;

_Static_assert(sizeof(IMEDPI_W64) == 0xE0, "Win64 IMEDPI size");
_Static_assert(offsetof(IMEDPI_W64, hInst) == 0x08, "hInst");
_Static_assert(offsetof(IMEDPI_W64, hKL) == 0x10, "hKL");
_Static_assert(offsetof(IMEDPI_W64, ImeInfo) == 0x18, "ImeInfo");
_Static_assert(offsetof(IMEDPI_W64, uCodePage) == 0x34, "uCodePage");
_Static_assert(offsetof(IMEDPI_W64, szUIClass) == 0x38, "szUIClass");
_Static_assert(offsetof(IMEDPI_W64, cLockObj) == 0x58, "cLockObj");
_Static_assert(offsetof(IMEDPI_W64, dwFlags) == 0x5C, "dwFlags");
_Static_assert(offsetof(IMEDPI_W64, ImeInquire) == 0x60, "ImeInquire");
_Static_assert(offsetof(IMEDPI_W64, ImeDestroy) == 0x98, "ImeDestroy");
_Static_assert(offsetof(IMEDPI_W64, ImeEscape) == 0xA0, "ImeEscape");
_Static_assert(offsetof(IMEDPI_W64, ImeSelect) == 0xB0, "ImeSelect");
_Static_assert(offsetof(IMEDPI_W64, ImeGetImeMenuItems) == 0xD8, "ImeGetImeMenuItems");

typedef CLIENTIMC_W64 *(WINAPI *fn_ImmLockClientImc)(HIMC);
typedef void           (WINAPI *fn_ImmUnlockClientImc)(CLIENTIMC_W64 *);
typedef IMEDPI_W64    *(WINAPI *fn_ImmLockImeDpi)(HKL);
typedef void           (WINAPI *fn_ImmUnlockImeDpi)(IMEDPI_W64 *);
typedef HIMC           (WINAPI *fn_ImmCreateContext)(void);
typedef BOOL           (WINAPI *fn_ImmDestroyContext)(HIMC);
typedef void          *(WINAPI *fn_ImmLockIMC)(HIMC);
typedef BOOL           (WINAPI *fn_ImmUnlockIMC)(HIMC);
typedef BOOL           (WINAPI *fn_ImmSetOpenStatus)(HIMC, BOOL);
typedef BOOL           (WINAPI *fn_ImmGetOpenStatus)(HIMC);
typedef BOOL           (WINAPI *fn_ImmSetConversionStatus)(HIMC, DWORD, DWORD);
typedef BOOL           (WINAPI *fn_ImmGetConversionStatus)(HIMC, LPDWORD, LPDWORD);
typedef BOOL           (WINAPI *fn_ImmLoadIME)(HKL);
typedef BOOL           (WINAPI *fn_ImmFreeLayout)(HKL);
typedef BOOL           (WINAPI *fn_ImmDisableLegacyIME)(void);
typedef LSTATUS        (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS        (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS        (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LSTATUS        (WINAPI *fn_RegCloseKey)(HKEY);

static void wr16(BYTE *p, size_t off, WORD v) { memcpy(p + off, &v, 2); }
static void wr32(BYTE *p, size_t off, DWORD v) { memcpy(p + off, &v, 4); }
static void wr64(BYTE *p, size_t off, uint64_t v) { memcpy(p + off, &v, 8); }

// Emit a minimal, self-contained, position-independent Win64 PE32+ IME DLL
// exporting all 16 required entry points in .text so ImmLoadIME + ImmLockImeDpi
// exercise genuine guest PE loading and live execution through IMEDPI.
static BOOL write_guest_ime_pe(LPCWSTR path) {
    BYTE pe[0x800];
    memset(pe, 0, sizeof(pe));

    // DOS header
    pe[0] = 'M';
    pe[1] = 'Z';
    wr32(pe, 0x3C, 0x80u);

    // COFF header at 0x80
    memcpy(pe + 0x80, "PE\0\0", 4);
    wr16(pe, 0x84, 0x8664u); // AMD64
    wr16(pe, 0x86, 2u);      // .text + .rdata
    wr16(pe, 0x94, 240u);    // SizeOfOptionalHeader
    wr16(pe, 0x96, 0x2022u); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE | DLL

    // Optional header PE32+ at 0x98
    const size_t opt = 0x98;
    wr16(pe, opt + 0x00, 0x020Bu);
    pe[opt + 0x02] = 14;
    wr32(pe, opt + 0x04, 0x200u);        // SizeOfCode
    wr32(pe, opt + 0x08, 0x400u);        // SizeOfInitializedData
    wr32(pe, opt + 0x10, 0x1000u);       // AddressOfEntryPoint (DllMain)
    wr32(pe, opt + 0x14, 0x1000u);       // BaseOfCode
    wr64(pe, opt + 0x18, 0x180000000ULL);// ImageBase
    wr32(pe, opt + 0x20, 0x1000u);       // SectionAlignment
    wr32(pe, opt + 0x24, 0x200u);        // FileAlignment
    wr16(pe, opt + 0x28, 6u);            // MajorOSystemVersion
    wr16(pe, opt + 0x30, 6u);            // MajorSubsystemVersion
    wr32(pe, opt + 0x38, 0x3000u);       // SizeOfImage
    wr32(pe, opt + 0x3C, 0x200u);        // SizeOfHeaders
    wr16(pe, opt + 0x44, 3u);            // Subsystem CUI
    wr16(pe, opt + 0x46, 0x0040u);       // DYNAMIC_BASE
    wr64(pe, opt + 0x48, 0x100000ULL);
    wr64(pe, opt + 0x50, 0x1000ULL);
    wr64(pe, opt + 0x58, 0x100000ULL);
    wr64(pe, opt + 0x60, 0x1000ULL);
    wr32(pe, opt + 0x6C, 16u);           // NumberOfRvaAndSizes
    wr32(pe, opt + 0x70, 0x2000u);       // Export Directory RVA
    wr32(pe, opt + 0x74, 0x300u);        // Export Directory Size

    // Section #0: .text (RVA 0x1000, file 0x200, size 0x200)
    memcpy(pe + 0x188, ".text", 5);
    wr32(pe, 0x190, 0x200u);
    wr32(pe, 0x194, 0x1000u);
    wr32(pe, 0x198, 0x200u);
    wr32(pe, 0x19C, 0x200u);
    wr32(pe, 0x1AC, 0x60000020u);

    // Section #1: .rdata (RVA 0x2000, file 0x400, size 0x400)
    memcpy(pe + 0x1B0, ".rdata", 6);
    wr32(pe, 0x1B8, 0x400u);
    wr32(pe, 0x1BC, 0x2000u);
    wr32(pe, 0x1C0, 0x400u);
    wr32(pe, 0x1C4, 0x400u);
    wr32(pe, 0x1D4, 0x40000040u);

    // Fill .text with INT3 padding, then place x86-64 functions
    const size_t text = 0x200;
    memset(pe + text, 0xCC, 0x200);

    // 0x1000: DllMain -> mov eax, 1; ret
    static const BYTE fn_ret1[] = { 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3 };
    static const BYTE fn_ret0[] = { 0x31, 0xC0, 0xC3 };
    memcpy(pe + text + 0x00, fn_ret1, sizeof(fn_ret1));

    // 0x1010: ImeInquire(rcx=IMEINFO*, rdx=WCHAR*, r8d=flags) -> writes IMEINFO + L"Client115UI"
    static const BYTE fn_inquire[] = {
        0x45, 0x85, 0xC0, 0x75, 0x69, 0x48, 0x85, 0xC9, 0x74, 0x64, 0x48, 0x85, 0xD2, 0x74, 0x5F,
        0xC7, 0x01, 0x20, 0x00, 0x00, 0x00,
        0xC7, 0x41, 0x04, 0x00, 0x00, 0x09, 0x00,
        0xC7, 0x41, 0x08, 0x1D, 0x00, 0x00, 0x00,
        0xC7, 0x41, 0x0C, 0x02, 0x00, 0x00, 0x00,
        0xC7, 0x41, 0x10, 0x00, 0x00, 0x00, 0x00,
        0xC7, 0x41, 0x14, 0x01, 0x00, 0x00, 0x00,
        0xC7, 0x41, 0x18, 0x01, 0x00, 0x00, 0x00,
        0x48, 0xB8, 0x43, 0x00, 0x6C, 0x00, 0x69, 0x00, 0x65, 0x00, 0x48, 0x89, 0x02,
        0x48, 0xB8, 0x6E, 0x00, 0x74, 0x00, 0x31, 0x00, 0x31, 0x00, 0x48, 0x89, 0x42, 0x08,
        0x48, 0xB8, 0x35, 0x00, 0x55, 0x00, 0x49, 0x00, 0x00, 0x00, 0x48, 0x89, 0x42, 0x10,
        0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3, 0x31, 0xC0, 0xC3,
    };
    memcpy(pe + text + 0x10, fn_inquire, sizeof(fn_inquire));

    // 0x1090: ImeDestroy(ecx=reserved) -> reserved == 0
    static const BYTE fn_destroy[] = { 0x31, 0xC0, 0x85, 0xC9, 0x0F, 0x94, 0xC0, 0xC3 };
    memcpy(pe + text + 0x90, fn_destroy, sizeof(fn_destroy));

    // 0x10A0: ImeEscape(rcx, edx=code, r8) -> (code == 0x115) ? 0x11500042 : 0
    static const BYTE fn_escape[] = {
        0x31, 0xC0, 0x81, 0xFA, 0x15, 0x01, 0x00, 0x00,
        0x75, 0x05, 0xB8, 0x42, 0x00, 0x50, 0x11, 0xC3,
    };
    memcpy(pe + text + 0xA0, fn_escape, sizeof(fn_escape));

    // Strictly alphabetical export list (16 required IME exports)
    static const struct { const char *name; DWORD rva; int ret_one; } exports[16] = {
        { "ImeConfigure",            0x10B0u, 0 },
        { "ImeConversionList",       0x10C0u, 0 },
        { "ImeDestroy",              0x1090u, -1 },
        { "ImeEnumRegisterWord",     0x10D0u, 0 },
        { "ImeEscape",               0x10A0u, -1 },
        { "ImeGetImeMenuItems",      0x10E0u, 0 },
        { "ImeGetRegisterWordStyle", 0x10F0u, 0 },
        { "ImeInquire",              0x1010u, -1 },
        { "ImeProcessKey",           0x1100u, 0 },
        { "ImeRegisterWord",         0x1110u, 0 },
        { "ImeSelect",               0x1120u, 1 },
        { "ImeSetActiveContext",     0x1130u, 1 },
        { "ImeSetCompositionString", 0x1140u, 0 },
        { "ImeToAsciiEx",            0x1150u, 0 },
        { "ImeUnregisterWord",       0x1160u, 0 },
        { "NotifyIME",               0x1170u, 0 },
    };

    for (size_t i = 0; i < 16; i++) {
        if (exports[i].ret_one == 1) {
            memcpy(pe + text + (exports[i].rva - 0x1000u), fn_ret1, sizeof(fn_ret1));
        } else if (exports[i].ret_one == 0) {
            memcpy(pe + text + (exports[i].rva - 0x1000u), fn_ret0, sizeof(fn_ret0));
        }
    }

    // .rdata export directory at file offset 0x400 (RVA 0x2000)
    const size_t rdata = 0x400;
    const DWORD eat_off = 0x40u;
    const DWORD ent_off = 0x80u;
    const DWORD eot_off = 0xC0u;
    DWORD str_off = 0xE0u;

    const DWORD dll_name_off = str_off;
    static const char dll_name[] = "zero_client115.ime";
    memcpy(pe + rdata + str_off, dll_name, sizeof(dll_name));
    str_off += (DWORD)sizeof(dll_name);

    for (size_t i = 0; i < 16; i++) {
        size_t nlen = strlen(exports[i].name) + 1;
        wr32(pe, rdata + eat_off + i * 4u, exports[i].rva);
        wr32(pe, rdata + ent_off + i * 4u, 0x2000u + str_off);
        wr16(pe, rdata + eot_off + i * 2u, (WORD)i);
        memcpy(pe + rdata + str_off, exports[i].name, nlen);
        str_off += (DWORD)nlen;
    }

    wr32(pe, rdata + 0x0C, 0x2000u + dll_name_off); // Name
    wr32(pe, rdata + 0x10, 1u);                     // Base
    wr32(pe, rdata + 0x14, 16u);                    // NumberOfFunctions
    wr32(pe, rdata + 0x18, 16u);                    // NumberOfNames
    wr32(pe, rdata + 0x1C, 0x2000u + eat_off);      // AddressOfFunctions
    wr32(pe, rdata + 0x20, 0x2000u + ent_off);      // AddressOfNames
    wr32(pe, rdata + 0x24, 0x2000u + eot_off);      // AddressOfNameOrdinals

    HANDLE hf = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(hf, pe, (DWORD)sizeof(pe), &written, NULL) && written == (DWORD)sizeof(pe);
    CloseHandle(hf);
    return ok;
}

typedef struct {
    fn_ImmLockClientImc pImmLockClientImc;
    fn_ImmUnlockClientImc pImmUnlockClientImc;
    HIMC himc;
    CLIENTIMC_W64 *expected;
    int ok;
} CROSS_THREAD_IMC;

static DWORD WINAPI cross_thread_imc_worker(LPVOID param) {
    CROSS_THREAD_IMC *ctx = (CROSS_THREAD_IMC *)param;
    CLIENTIMC_W64 *p = ctx->pImmLockClientImc(ctx->himc);
    if (p != ctx->expected) return 1;
    if (p->cLockObj != 3) return 2;
    EnterCriticalSection(&p->cs);
    LeaveCriticalSection(&p->cs);
    ctx->pImmUnlockClientImc(p);
    if (p->cLockObj != 2) return 3;
    ctx->ok = 1;
    return 0;
}

typedef struct {
    fn_ImmDisableLegacyIME pImmDisableLegacyIME;
    fn_ImmLockImeDpi pImmLockImeDpi;
    HKL hkl;
    int ok;
} LEGACY_DISABLE_CTX;

static DWORD WINAPI legacy_disabled_dpi_worker(LPVOID param) {
    LEGACY_DISABLE_CTX *ctx = (LEGACY_DISABLE_CTX *)param;
    if (!ctx->pImmDisableLegacyIME()) return 1;
    if (ctx->pImmLockImeDpi(ctx->hkl) != NULL) return 2;
    ctx->ok = 1;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && imm != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(imm) && is_port_builtin(adv));

    GET(imm, fn_ImmLockClientImc, ImmLockClientImc);
    GET(imm, fn_ImmUnlockClientImc, ImmUnlockClientImc);
    GET(imm, fn_ImmLockImeDpi, ImmLockImeDpi);
    GET(imm, fn_ImmUnlockImeDpi, ImmUnlockImeDpi);
    GET(imm, fn_ImmCreateContext, ImmCreateContext);
    GET(imm, fn_ImmDestroyContext, ImmDestroyContext);
    GET(imm, fn_ImmLockIMC, ImmLockIMC);
    GET(imm, fn_ImmUnlockIMC, ImmUnlockIMC);
    GET(imm, fn_ImmSetOpenStatus, ImmSetOpenStatus);
    GET(imm, fn_ImmGetOpenStatus, ImmGetOpenStatus);
    GET(imm, fn_ImmSetConversionStatus, ImmSetConversionStatus);
    GET(imm, fn_ImmGetConversionStatus, ImmGetConversionStatus);
    GET(imm, fn_ImmLoadIME, ImmLoadIME);
    GET(imm, fn_ImmFreeLayout, ImmFreeLayout);
    GET(imm, fn_ImmDisableLegacyIME, ImmDisableLegacyIME);
    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteKeyW, RegDeleteKeyW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    // Unverified pre-Win64 legacy export stays distinct stub thunk (not invoked).
    FARPROC withheld = GetProcAddress(imm, "ImmSendMessageToActiveDefImeWndW");
    CHECK(withheld != NULL);
    CHECK((void *)withheld != (void *)pImmLockClientImc);
    CHECK((void *)withheld != (void *)pImmLockImeDpi);

    // ------------------------------------------------------------------
    // 1. ImmLockClientImc / ImmUnlockClientImc
    // ------------------------------------------------------------------
    SetLastError(0x1150u);
    CHECK(pImmLockClientImc(NULL) == NULL);
    CHECK(GetLastError() == 0x1150u);

    SetLastError(0u);
    CHECK(pImmLockClientImc((HIMC)(ULONG_PTR)0xDEADBEEFu) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    HIMC himc = pImmCreateContext();
    CHECK(himc != NULL);

    SetLastError(0x2260u);
    CLIENTIMC_W64 *pci = pImmLockClientImc(himc);
    CHECK(pci != NULL);
    CHECK(GetLastError() == 0x2260u);
    CHECK(pci->cLockObj == 2);
    CHECK(pci->dwFlags == (CLIENTIMC_LOCKED | CLIENTIMC_WIDE));
    CHECK(pci->hKL == (HKL)(ULONG_PTR)0x04090409u);
    CHECK(pci->uCodePage == 0u);
    CHECK(pci->hInputContext != NULL);
    CHECK(LocalSize((HLOCAL)pci->hInputContext) == INPUTCONTEXTDX_SIZE);

    // Genuine integration: LocalLock(pci->hInputContext) == ImmLockIMC(himc)
    BYTE *local_ic = (BYTE *)LocalLock((HLOCAL)pci->hInputContext);
    BYTE *imm_ic = (BYTE *)pImmLockIMC(himc);
    CHECK(local_ic != NULL && local_ic == imm_ic);

    CHECK(pImmSetOpenStatus(himc, TRUE));
    CHECK(pImmSetConversionStatus(himc, 0x09u, 0x04u));
    BOOL ic_open = FALSE;
    DWORD ic_conv = 0, ic_sent = 0;
    memcpy(&ic_open, local_ic + 8, sizeof(ic_open));
    memcpy(&ic_conv, local_ic + 28, sizeof(ic_conv));
    memcpy(&ic_sent, local_ic + 32, sizeof(ic_sent));
    CHECK(ic_open == TRUE && ic_conv == 0x09u && ic_sent == 0x04u);

    // Direct write through LocalLock is visible through ImmGetConversionStatus.
    DWORD updated_conv = 0x01u;
    memcpy(local_ic + 28, &updated_conv, sizeof(updated_conv));
    DWORD got_conv = 0, got_sent = 0;
    CHECK(pImmGetConversionStatus(himc, &got_conv, &got_sent));
    CHECK(got_conv == 0x01u && got_sent == 0x04u);
    CHECK(pImmUnlockIMC(himc));
    CHECK(!LocalUnlock((HLOCAL)pci->hInputContext) && GetLastError() == 0u);

    // Embedded RTL_CRITICAL_SECTION is live and reentrant.
    EnterCriticalSection(&pci->cs);
    EnterCriticalSection(&pci->cs);
    LeaveCriticalSection(&pci->cs);
    LeaveCriticalSection(&pci->cs);

    // Nested lock/unlock on same thread.
    CLIENTIMC_W64 *pci2 = pImmLockClientImc(himc);
    CHECK(pci2 == pci && pci->cLockObj == 3);
    pImmUnlockClientImc(pci2);
    CHECK(pci->cLockObj == 2);

    // Cross-thread same-process lock/unlock.
    CROSS_THREAD_IMC tctx;
    tctx.pImmLockClientImc = pImmLockClientImc;
    tctx.pImmUnlockClientImc = pImmUnlockClientImc;
    tctx.himc = himc;
    tctx.expected = pci;
    tctx.ok = 0;
    HANDLE th = CreateThread(NULL, 0, cross_thread_imc_worker, &tctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    DWORD code = 99u;
    CHECK(GetExitCodeThread(th, &code) && code == 0u && tctx.ok == 1);
    CHECK(CloseHandle(th));
    CHECK(pci->cLockObj == 2);

    // Destroy while locked: marks CLIENTIMC_DESTROY, retains hInputContext until unlock.
    HLOCAL saved_h_input = (HLOCAL)pci->hInputContext;
    CHECK(pImmDestroyContext(himc));
    CHECK((pci->dwFlags & CLIENTIMC_DESTROY) == CLIENTIMC_DESTROY);
    CHECK(pci->cLockObj == 1);
    CHECK(pImmLockClientImc(himc) == NULL && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(LocalSize(saved_h_input) == INPUTCONTEXTDX_SIZE);

    // Final unlock tears down hInputContext + cs + CLIENTIMC; double unlock is safe.
    pImmUnlockClientImc(pci);
    CHECK(LocalSize(saved_h_input) == 0u);
    pImmUnlockClientImc(pci);
    pImmUnlockClientImc(NULL);

    // Forged unaligned & read-only pointers are ignored safely.
    BYTE stack_guard[128];
    memset(stack_guard, 0xAA, sizeof(stack_guard));
    pImmUnlockClientImc((CLIENTIMC_W64 *)(void *)(stack_guard + 1));
    for (size_t i = 0; i < sizeof(stack_guard); i++) CHECK(stack_guard[i] == 0xAA);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    pImmUnlockClientImc((CLIENTIMC_W64 *)ro_page);
    pImmUnlockImeDpi((IMEDPI_W64 *)ro_page);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // ------------------------------------------------------------------
    // 2. ImmLockImeDpi / ImmUnlockImeDpi with a real staged Win64 .ime PE
    // ------------------------------------------------------------------
    const HKL hkl = (HKL)(ULONG_PTR)0xE1150411u;
    const HKL hkl_sext = (HKL)(ULONG_PTR)0xFFFFFFFFE1150411ULL;
    const WCHAR *layout_subkey = L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\e1150411";
    const WCHAR *ime_path = L"C:\\Windows\\System32\\zero_client115.ime";

    // No fake descriptors before loading a real IME PE.
    CHECK(pImmLockImeDpi(NULL) == NULL);
    CHECK(pImmLockImeDpi((HKL)(ULONG_PTR)0x04090409u) == NULL);
    CHECK(pImmLockImeDpi(hkl) == NULL);
    pImmUnlockImeDpi(NULL);

    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(L"C:\\Windows\\System32", NULL);
    CHECK(write_guest_ime_pe(ime_path));

    HKEY hk = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, layout_subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, &disp) == 0);
    static const WCHAR ime_file[] = L"zero_client115.ime";
    CHECK(pRegSetValueExW(hk, L"Ime File", 0, REG_SZ, (const BYTE *)ime_file, sizeof(ime_file)) == 0);
    CHECK(pRegCloseKey(hk) == 0);

    // Still NULL before ImmLoadIME (ImmLockImeDpi does not auto-load).
    CHECK(pImmLockImeDpi(hkl) == NULL);

    CHECK(pImmLoadIME(hkl));
    HMODULE ime_mod = GetModuleHandleW(L"zero_client115.ime");
    CHECK(ime_mod != NULL);

    IMEDPI_W64 *dpi = pImmLockImeDpi(hkl);
    CHECK(dpi != NULL);
    CHECK(dpi->hInst == ime_mod);
    CHECK(dpi->hKL == hkl);
    CHECK(dpi->ImeInfo[0] == 32u);
    CHECK(dpi->ImeInfo[1] == 0x00090000u);
    CHECK(dpi->ImeInfo[2] == 0x1Du);
    CHECK(dpi->ImeInfo[3] == 2u);
    CHECK(dpi->ImeInfo[4] == 0u);
    CHECK(dpi->ImeInfo[5] == 1u);
    CHECK(dpi->ImeInfo[6] == 1u);
    CHECK(dpi->uCodePage == 932u);
    CHECK(wcscmp(dpi->szUIClass, L"Client115UI") == 0);
    CHECK(dpi->cLockObj == 1u);
    CHECK(dpi->dwFlags == 0u);

    // Every one of the 16 Win64 IMEDPI slots matches the loaded PE export.
    CHECK(dpi->ImeInquire              == (void *)GetProcAddress(ime_mod, "ImeInquire"));
    CHECK(dpi->ImeConversionList       == (void *)GetProcAddress(ime_mod, "ImeConversionList"));
    CHECK(dpi->ImeRegisterWord         == (void *)GetProcAddress(ime_mod, "ImeRegisterWord"));
    CHECK(dpi->ImeUnregisterWord       == (void *)GetProcAddress(ime_mod, "ImeUnregisterWord"));
    CHECK(dpi->ImeGetRegisterWordStyle == (void *)GetProcAddress(ime_mod, "ImeGetRegisterWordStyle"));
    CHECK(dpi->ImeEnumRegisterWord     == (void *)GetProcAddress(ime_mod, "ImeEnumRegisterWord"));
    CHECK(dpi->ImeConfigure            == (void *)GetProcAddress(ime_mod, "ImeConfigure"));
    CHECK(dpi->ImeDestroy              == (void *)GetProcAddress(ime_mod, "ImeDestroy"));
    CHECK(dpi->ImeEscape               == (void *)GetProcAddress(ime_mod, "ImeEscape"));
    CHECK(dpi->ImeProcessKey           == (void *)GetProcAddress(ime_mod, "ImeProcessKey"));
    CHECK(dpi->ImeSelect               == (void *)GetProcAddress(ime_mod, "ImeSelect"));
    CHECK(dpi->ImeSetActiveContext     == (void *)GetProcAddress(ime_mod, "ImeSetActiveContext"));
    CHECK(dpi->ImeToAsciiEx            == (void *)GetProcAddress(ime_mod, "ImeToAsciiEx"));
    CHECK(dpi->NotifyIME               == (void *)GetProcAddress(ime_mod, "NotifyIME"));
    CHECK(dpi->ImeSetCompositionString == (void *)GetProcAddress(ime_mod, "ImeSetCompositionString"));
    CHECK(dpi->ImeGetImeMenuItems      == (void *)GetProcAddress(ime_mod, "ImeGetImeMenuItems"));

    // Live execution directly through the locked IMEDPI function pointer.
    fn_ImeEscape esc = (fn_ImeEscape)dpi->ImeEscape;
    CHECK(esc(NULL, 0x115u, NULL) == (LRESULT)0x11500042);
    CHECK(esc(NULL, 0x999u, NULL) == 0);

    // Sign-extended HKL hits the exact same IMEDPI and bumps cLockObj.
    IMEDPI_W64 *dpi2 = pImmLockImeDpi(hkl_sext);
    CHECK(dpi2 == dpi && dpi->cLockObj == 2u);

    // Per-thread ImmDisableLegacyIME gates ImmLockImeDpi to NULL on that thread.
    LEGACY_DISABLE_CTX lctx;
    lctx.pImmDisableLegacyIME = pImmDisableLegacyIME;
    lctx.pImmLockImeDpi = pImmLockImeDpi;
    lctx.hkl = hkl;
    lctx.ok = 0;
    HANDLE lth = CreateThread(NULL, 0, legacy_disabled_dpi_worker, &lctx, 0, NULL);
    CHECK(lth != NULL);
    CHECK(WaitForSingleObject(lth, 5000) == WAIT_OBJECT_0);
    code = 99u;
    CHECK(GetExitCodeThread(lth, &code) && code == 0u && lctx.ok == 1);
    CHECK(CloseHandle(lth));

    // Locked IMEDPI pins the provider so ImmFreeLayout fails with ERROR_BUSY (170).
    SetLastError(0u);
    CHECK(!pImmFreeLayout(hkl));
    CHECK(GetLastError() == ERROR_BUSY);

    // Passing IMEDPI to ImmUnlockClientImc (wrong table) is a safe no-op.
    pImmUnlockClientImc((CLIENTIMC_W64 *)(void *)dpi);
    CHECK(dpi->cLockObj == 2u);

    // Balanced unlocks drop pin, allowing ImmFreeLayout to unload and retire IMEDPI.
    pImmUnlockImeDpi(dpi2);
    CHECK(dpi->cLockObj == 1u);
    pImmUnlockImeDpi(dpi);
    CHECK(dpi->cLockObj == 0u);
    pImmUnlockImeDpi(dpi); // excess unlock is safe no-op

    CHECK(pImmFreeLayout(hkl));
    CHECK(pImmLockImeDpi(hkl) == NULL);
    pImmUnlockImeDpi(dpi); // stale pointer after unload is safe no-op

    // Clean up temporary registry key, staged PE, and module refs.
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, layout_subkey) == 0);
    CHECK(DeleteFileW(ime_path));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(imm));

    puts("PASS zero_client115");
    return 0;
}
