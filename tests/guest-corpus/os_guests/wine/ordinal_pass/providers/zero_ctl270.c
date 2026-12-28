// Dynamic Win64 guest test for cryptui.dll!CryptUIWizBuildCTL (ctl270):
//   - Wine ordinal #30 / named export CryptUIWizBuildCTL
//
// Strictly guest-local: creates an isolated sandbox under GetTempPathW, writes
// standalone relocatable Win64 PE32+ DLL fixtures (IMAGE_FILE_DLL) exporting
// GetFunctionTable, exercises HKLM\SOFTWARE\Microsoft\Cryptography\UserInterface
// value WizardExtension (REG_SZ & REG_EXPAND_SZ env expansion, missing/wrong-type
// /UNC/self-recursive/builtin/corrupt/.exe rejection), negative GetFunctionTable
// and FunctionTableEntry error mapping (E_FAIL -> 1, HRESULT_FROM_WIN32 -> low 16,
// cEntries == 0 -> OLE_E_BLANK -> 1, missing slot 1 -> ERROR_NOT_FOUND 1168,
// first-match NULL pfn -> 1168, unmapped table -> ERROR_NOACCESS 998, non-exec
// export/slot and cross-image .exe slot -> ERROR_PROC_NOT_FOUND 127), unwritable
// and 0x4000 guard-page ppCTLContext checks, and positive 6-argument Win64
// dispatch with odd-aligned (+1) ppCTLContext, unaligned (+1) FunctionTableEntry,
// pre-call *ppCTLContext zeroing, and FreeLibrary unload verification.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(lib, type, name) \
    type p_##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p_##name != NULL)

#define PAGE_STRIDE 0x4000u

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS 0u
#endif
#ifndef ERROR_INVALID_FUNCTION
#define ERROR_INVALID_FUNCTION 1u
#endif
#ifndef ERROR_FILE_NOT_FOUND
#define ERROR_FILE_NOT_FOUND 2u
#endif
#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_DATA
#define ERROR_INVALID_DATA 13u
#endif
#ifndef ERROR_MOD_NOT_FOUND
#define ERROR_MOD_NOT_FOUND 126u
#endif
#ifndef ERROR_PROC_NOT_FOUND
#define ERROR_PROC_NOT_FOUND 127u
#endif
#ifndef ERROR_BAD_EXE_FORMAT
#define ERROR_BAD_EXE_FORMAT 193u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif

#ifndef HKEY_LOCAL_MACHINE
#define HKEY_LOCAL_MACHINE ((HKEY)(ULONG_PTR)0x80000002u)
#endif
#ifndef KEY_ALL_ACCESS
#define KEY_ALL_ACCESS 0x000F003Fu
#endif
#ifndef REG_SZ
#define REG_SZ 1u
#endif
#ifndef REG_EXPAND_SZ
#define REG_EXPAND_SZ 2u
#endif
#ifndef REG_BINARY
#define REG_BINARY 3u
#endif
#ifndef REG_DWORD
#define REG_DWORD 4u
#endif

#define G_E_FAIL           0x80004005u
#define G_HR_ACCESS_DENIED 0x80070005u

typedef BOOL (WINAPI *fn_CryptUIWizBuildCTL)(
    DWORD dwFlags,
    HWND hwndParent,
    LPCWSTR pwszWizardTitle,
    const void *pSrcInfo,
    const void *pDestInfo,
    const void **ppCTLContext
);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, DWORD, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *fn_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static const WCHAR WIZARD_EXT_KEY[] =
    L"SOFTWARE\\Microsoft\\Cryptography\\UserInterface";

typedef struct {
    DWORD    dwFlags;          // +0x00
    DWORD    calls;            // +0x04
    uint64_t hwndParent;       // +0x08
    uint64_t pwszWizardTitle;  // +0x10
    uint64_t pDestInfo;        // +0x18
    uint64_t ppCTLContext;     // +0x20
    uint64_t preZeroedValue;   // +0x28
    uint64_t outValueToWrite;  // +0x30
    DWORD    returnBool;       // +0x38
    DWORD    _pad;             // +0x3C
} G_CTL_TRACE;

_Static_assert(sizeof(G_CTL_TRACE) == 0x40, "G_CTL_TRACE size");
_Static_assert(offsetof(G_CTL_TRACE, calls) == 0x04, "calls offset");
_Static_assert(offsetof(G_CTL_TRACE, hwndParent) == 0x08, "hwndParent offset");
_Static_assert(offsetof(G_CTL_TRACE, pwszWizardTitle) == 0x10, "pwszWizardTitle offset");
_Static_assert(offsetof(G_CTL_TRACE, pDestInfo) == 0x18, "pDestInfo offset");
_Static_assert(offsetof(G_CTL_TRACE, ppCTLContext) == 0x20, "ppCTLContext offset");
_Static_assert(offsetof(G_CTL_TRACE, preZeroedValue) == 0x28, "preZeroedValue offset");
_Static_assert(offsetof(G_CTL_TRACE, outValueToWrite) == 0x30, "outValueToWrite offset");
_Static_assert(offsetof(G_CTL_TRACE, returnBool) == 0x38, "returnBool offset");

static volatile DWORD g_foreign_calls = 0;

static BOOL WINAPI foreign_exe_callback(
    DWORD dwFlags,
    HWND hwndParent,
    LPCWSTR pwszWizardTitle,
    const void *pSrcInfo,
    const void *pDestInfo,
    const void **ppCTLContext
) {
    (void)dwFlags;
    (void)hwndParent;
    (void)pwszWizardTitle;
    (void)pSrcInfo;
    (void)pDestInfo;
    (void)ppCTLContext;
    g_foreign_calls++;
    return TRUE;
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

static void format_hex8_w(WCHAR *dst, DWORD v) {
    static const WCHAR hex[16] = {
        L'0', L'1', L'2', L'3', L'4', L'5', L'6', L'7',
        L'8', L'9', L'A', L'B', L'C', L'D', L'E', L'F'
    };
    for (int i = 7; i >= 0; i--) {
        dst[7 - i] = hex[(v >> (i * 4)) & 0xFu];
    }
    dst[8] = L'\0';
}

static int join_w(WCHAR *dst, size_t cap, const WCHAR *dir, const WCHAR *leaf) {
    size_t dlen = wcslen(dir);
    size_t llen = wcslen(leaf);
    while (dlen > 0 && (dir[dlen - 1] == L'\\' || dir[dlen - 1] == L'/')) {
        dlen--;
    }
    if (dlen + 1 + llen + 1 > cap) {
        dst[0] = L'\0';
        return 0;
    }
    memcpy(dst, dir, dlen * sizeof(WCHAR));
    dst[dlen++] = L'\\';
    memcpy(dst + dlen, leaf, (llen + 1) * sizeof(WCHAR));
    return 1;
}

static int write_file_bytes(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(fh, data, len, &written, NULL) && written == len;
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

static int set_ext_reg_raw(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    DWORD ty,
    const BYTE *data,
    DWORD cb
) {
    HKEY hkey = NULL;
    if (pCreate(HKEY_LOCAL_MACHINE, WIZARD_EXT_KEY, 0, NULL, 0,
                KEY_ALL_ACCESS, NULL, &hkey, NULL) != (LONG)ERROR_SUCCESS) {
        return 0;
    }
    LONG rc = pSet(hkey, L"WizardExtension", 0, ty, data, cb);
    pClose(hkey);
    return rc == (LONG)ERROR_SUCCESS ? 1 : 0;
}

static int set_ext_reg_str(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    DWORD ty,
    LPCWSTR val
) {
    DWORD cb = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    return set_ext_reg_raw(pCreate, pSet, pClose, ty, (const BYTE *)val, cb);
}

// Standalone relocatable Win64 PE32+ DLL (0x800 bytes on disk, 0x4000 mapped:
//   .text  @ RVA 0x1000 (raw 0x200): DllMain @0x1000, dummy @0x1010,
//          GetFunctionTable @0x1020, wiz_build_ctl @0x1180
//   .rdata @ RVA 0x2000 (raw 0x400): optional export directory ("GetFunctionTable")
//   .data  @ RVA 0x3000 (raw 0x600): FUNCTION_TABLE_ENTRY[3] @0x3000 + config @0x3080)
// All code is strictly RIP-relative and runs at any load base.
static int write_wizard_ext_dll(
    LPCWSTR path,
    BOOL export_get_table,
    BOOL bad_export_rva,
    uint32_t cfg_hr,
    uint32_t cfg_count,
    uint32_t cfg_mode,
    uint64_t cfg_foreign_pfn
) {
    static const BYTE kDllMain[6] = {
        0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3,
    };
    static const BYTE kDummySlot[3] = {
        0x31, 0xC0, 0xC3,
    };
    static const BYTE kGetFunctionTable[338] = {
        0x4C, 0x8D, 0x05, 0xD9, 0x1F, 0x00, 0x00, 0x4C, 0x8D, 0x0D, 0xE2, 0xFF, 0xFF, 0xFF, 0x4C, 0x8D,
        0x15, 0x4B, 0x01, 0x00, 0x00, 0x41, 0xFF, 0x80, 0x8C, 0x00, 0x00, 0x00, 0x41, 0x8B, 0x80, 0x84,
        0x00, 0x00, 0x00, 0x89, 0x02, 0x45, 0x8B, 0x98, 0x88, 0x00, 0x00, 0x00, 0x41, 0x83, 0xFB, 0x01,
        0x74, 0x71, 0x41, 0x83, 0xFB, 0x02, 0x74, 0x77, 0x41, 0x83, 0xFB, 0x03, 0x0F, 0x84, 0x88, 0x00,
        0x00, 0x00, 0x41, 0x83, 0xFB, 0x04, 0x0F, 0x84, 0xAE, 0x00, 0x00, 0x00, 0x41, 0x83, 0xFB, 0x05,
        0x0F, 0x84, 0xBC, 0x00, 0x00, 0x00, 0x41, 0x83, 0xFB, 0x06, 0x0F, 0x84, 0xD1, 0x00, 0x00, 0x00,
        0x49, 0xC7, 0x00, 0x00, 0x00, 0x00, 0x00, 0x4D, 0x89, 0x48, 0x08, 0x41, 0xC7, 0x40, 0x10, 0x02,
        0x00, 0x00, 0x00, 0x49, 0xC7, 0x40, 0x18, 0xFE, 0xCA, 0x00, 0x00, 0x4D, 0x89, 0x50, 0x20, 0x41,
        0xC7, 0x40, 0x28, 0x01, 0x00, 0x00, 0x00, 0x49, 0xC7, 0x40, 0x30, 0x00, 0x00, 0x00, 0x00, 0x4D,
        0x89, 0x48, 0x38, 0x41, 0xC7, 0x40, 0x40, 0x03, 0x00, 0x00, 0x00, 0x4C, 0x89, 0x01, 0xE9, 0xA7,
        0x00, 0x00, 0x00, 0x48, 0xC7, 0x01, 0x00, 0x10, 0x00, 0x00, 0xE9, 0x9B, 0x00, 0x00, 0x00, 0x49,
        0xC7, 0x00, 0x00, 0x00, 0x00, 0x00, 0x4D, 0x89, 0x48, 0x08, 0x41, 0xC7, 0x40, 0x10, 0x02, 0x00,
        0x00, 0x00, 0x4C, 0x89, 0x01, 0xE9, 0x80, 0x00, 0x00, 0x00, 0x49, 0xC7, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x49, 0xC7, 0x40, 0x08, 0x00, 0x00, 0x00, 0x00, 0x41, 0xC7, 0x40, 0x10, 0x01, 0x00, 0x00,
        0x00, 0x49, 0xC7, 0x40, 0x18, 0x00, 0x00, 0x00, 0x00, 0x4D, 0x89, 0x50, 0x20, 0x41, 0xC7, 0x40,
        0x28, 0x01, 0x00, 0x00, 0x00, 0x4C, 0x89, 0x01, 0xEB, 0x50, 0x49, 0xC7, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x4D, 0x89, 0x40, 0x08, 0x41, 0xC7, 0x40, 0x10, 0x01, 0x00, 0x00, 0x00, 0x4C, 0x89, 0x01,
        0xEB, 0x38, 0x49, 0x8B, 0x80, 0x90, 0x00, 0x00, 0x00, 0x49, 0xC7, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x49, 0x89, 0x40, 0x08, 0x41, 0xC7, 0x40, 0x10, 0x01, 0x00, 0x00, 0x00, 0x4C, 0x89, 0x01, 0xEB,
        0x19, 0x49, 0x8D, 0x40, 0x01, 0x48, 0xC7, 0x00, 0x00, 0x00, 0x00, 0x00, 0x4C, 0x89, 0x50, 0x08,
        0xC7, 0x40, 0x10, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0x01, 0x41, 0x8B, 0x80, 0x80, 0x00, 0x00,
        0x00, 0xC3,
    };
    static const BYTE kWizBuildCtl[81] = {
        0x4C, 0x8B, 0x54, 0x24, 0x30, 0x4D, 0x85, 0xC9, 0x74, 0x34, 0x41, 0x89, 0x09, 0x41, 0xFF, 0x41,
        0x04, 0x49, 0x89, 0x51, 0x08, 0x4D, 0x89, 0x41, 0x10, 0x48, 0x8B, 0x44, 0x24, 0x28, 0x49, 0x89,
        0x41, 0x18, 0x4D, 0x89, 0x51, 0x20, 0x4D, 0x85, 0xD2, 0x74, 0x0E, 0x49, 0x8B, 0x02, 0x49, 0x89,
        0x41, 0x28, 0x49, 0x8B, 0x41, 0x30, 0x49, 0x89, 0x02, 0x41, 0x8B, 0x41, 0x38, 0xC3, 0x4D, 0x85,
        0xD2, 0x74, 0x08, 0x48, 0x8B, 0x44, 0x24, 0x28, 0x49, 0x89, 0x02, 0xB8, 0x01, 0x00, 0x00, 0x00,
        0xC3,
    };

    BYTE img[0x800];
    memset(img, 0, sizeof(img));

    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // AMD64
    put_u16(img + 0x86, 3u);      // .text, .rdata, .data
    put_u32(img + 0x88, 0x67002700u + cfg_mode);
    put_u16(img + 0x94, 240u);    // SizeOfOptionalHeader
    put_u16(img + 0x96, 0x2022u); // DLL | LARGE_ADDRESS_AWARE | EXECUTABLE_IMAGE

    const size_t opt = 0x98u;
    put_u16(img + opt + 0, 0x020Bu);          // PE32+
    put_u32(img + opt + 16, 0x1000u);         // AddressOfEntryPoint
    put_u32(img + opt + 20, 0x1000u);         // BaseOfCode
    put_u64(img + opt + 24, 0x182700000ull);  // ImageBase
    put_u32(img + opt + 32, 0x1000u);         // SectionAlignment
    put_u32(img + opt + 36, 0x200u);          // FileAlignment
    put_u16(img + opt + 40, 6u);
    put_u16(img + opt + 48, 6u);
    put_u32(img + opt + 56, 0x4000u);         // SizeOfImage
    put_u32(img + opt + 60, 0x200u);          // SizeOfHeaders
    put_u16(img + opt + 68, 3u);              // CUI
    put_u16(img + opt + 70, 0x0160u);         // DYNAMIC_BASE | NX_COMPAT | HIGH_ENTROPY_VA
    put_u64(img + opt + 72, 0x100000ull);
    put_u64(img + opt + 80, 0x10000ull);
    put_u64(img + opt + 88, 0x100000ull);
    put_u64(img + opt + 96, 0x10000ull);
    put_u32(img + opt + 108, 16u);            // NumberOfRvaAndSizes
    if (export_get_table) {
        put_u32(img + opt + 112, 0x2000u);    // Export Directory RVA
        put_u32(img + opt + 116, 0x100u);     // Export Directory Size
    }

    size_t sh = opt + 240u;
    // [0] .text
    memcpy(img + sh, ".text", 5);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x1000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x200u);
    put_u32(img + sh + 36, 0x60000020u); // CODE | EXECUTE | READ
    // [1] .rdata
    sh += 40u;
    memcpy(img + sh, ".rdata", 6);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x2000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x400u);
    put_u32(img + sh + 36, 0x40000040u); // INITIALIZED_DATA | READ
    // [2] .data
    sh += 40u;
    memcpy(img + sh, ".data", 5);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x3000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x600u);
    put_u32(img + sh + 36, 0xC0000040u); // INITIALIZED_DATA | READ | WRITE

    // .text @ raw 0x200
    memset(img + 0x200u, 0xCC, 0x200u);
    memcpy(img + 0x200u, kDllMain, sizeof(kDllMain));
    memcpy(img + 0x210u, kDummySlot, sizeof(kDummySlot));
    memcpy(img + 0x220u, kGetFunctionTable, sizeof(kGetFunctionTable));
    memcpy(img + 0x380u, kWizBuildCtl, sizeof(kWizBuildCtl));

    // .rdata @ raw 0x400: Export Directory
    if (export_get_table) {
        const size_t exp = 0x400u;
        put_u32(img + exp + 12, 0x2060u); // Name RVA ("ctl270ext.dll")
        put_u32(img + exp + 16, 1u);      // Base
        put_u32(img + exp + 20, 1u);      // NumberOfFunctions
        put_u32(img + exp + 24, 1u);      // NumberOfNames
        put_u32(img + exp + 28, 0x2030u); // AddressOfFunctions
        put_u32(img + exp + 32, 0x2040u); // AddressOfNames
        put_u32(img + exp + 36, 0x2050u); // AddressOfNameOrdinals

        put_u32(img + 0x430u, bad_export_rva ? 0x3000u : 0x1020u);
        put_u32(img + 0x440u, 0x2070u);
        put_u16(img + 0x450u, 0u);
        memcpy(img + 0x460u, "ctl270ext.dll", 14u);
        memcpy(img + 0x470u, "GetFunctionTable", 17u);
    }

    // .data @ raw 0x600: config block at RVA 0x3080 (raw 0x680)
    put_u32(img + 0x680u, cfg_hr);
    put_u32(img + 0x684u, cfg_count);
    put_u32(img + 0x688u, cfg_mode);
    put_u32(img + 0x68Cu, 0u);
    put_u64(img + 0x690u, cfg_foreign_pfn);

    return write_file_bytes(path, img, (DWORD)sizeof(img));
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE cryptui = LoadLibraryW(L"cryptui.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && cryptui != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(cryptui) && is_port_builtin(adv));

    BIND(cryptui, fn_CryptUIWizBuildCTL, CryptUIWizBuildCTL);
    CHECK((void *)p_CryptUIWizBuildCTL == (void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(30)));

    BIND(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    BIND(adv, fn_RegSetValueExW, RegSetValueExW);
    BIND(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    BIND(adv, fn_RegCloseKey, RegCloseKey);

    WCHAR self_path[MAX_PATH];
    DWORD self_len = GetModuleFileNameW(NULL, self_path, MAX_PATH);
    CHECK(self_len > 0 && self_len < MAX_PATH);

    WCHAR base_tmp[MAX_PATH];
    DWORD bt_len = GetTempPathW(MAX_PATH, base_tmp);
    CHECK(bt_len > 0 && bt_len < MAX_PATH - 48);

    WCHAR tag_hex[12];
    format_hex8_w(tag_hex, GetCurrentProcessId() ^ (GetTickCount() << 16));
    WCHAR leaf_dir[32];
    wcscpy(leaf_dir, L"ctl270_");
    wcscat(leaf_dir, tag_hex);

    WCHAR sandbox[MAX_PATH];
    CHECK(join_w(sandbox, MAX_PATH, base_tmp, leaf_dir));
    CHECK(CreateDirectoryW(sandbox, NULL));

    WCHAR dll_missing[MAX_PATH];
    WCHAR dll_corrupt[MAX_PATH];
    WCHAR dll_noexp[MAX_PATH];
    WCHAR dll_badexp[MAX_PATH];
    WCHAR dll_efail[MAX_PATH];
    WCHAR dll_hr5[MAX_PATH];
    WCHAR dll_zero[MAX_PATH];
    WCHAR dll_badtbl[MAX_PATH];
    WCHAR dll_noslot1[MAX_PATH];
    WCHAR dll_nullpfn[MAX_PATH];
    WCHAR dll_nonexec[MAX_PATH];
    WCHAR dll_cross[MAX_PATH];
    WCHAR dll_pos[MAX_PATH];
    WCHAR dll_unaligned[MAX_PATH];

    CHECK(join_w(dll_missing, MAX_PATH, sandbox, L"missing.dll"));
    CHECK(join_w(dll_corrupt, MAX_PATH, sandbox, L"corrupt.dll"));
    CHECK(join_w(dll_noexp, MAX_PATH, sandbox, L"ctl_noexp.dll"));
    CHECK(join_w(dll_badexp, MAX_PATH, sandbox, L"ctl_badexp.dll"));
    CHECK(join_w(dll_efail, MAX_PATH, sandbox, L"ctl_efail.dll"));
    CHECK(join_w(dll_hr5, MAX_PATH, sandbox, L"ctl_hr5.dll"));
    CHECK(join_w(dll_zero, MAX_PATH, sandbox, L"ctl_zero.dll"));
    CHECK(join_w(dll_badtbl, MAX_PATH, sandbox, L"ctl_badtbl.dll"));
    CHECK(join_w(dll_noslot1, MAX_PATH, sandbox, L"ctl_noslot1.dll"));
    CHECK(join_w(dll_nullpfn, MAX_PATH, sandbox, L"ctl_nullpfn.dll"));
    CHECK(join_w(dll_nonexec, MAX_PATH, sandbox, L"ctl_nonexec.dll"));
    CHECK(join_w(dll_cross, MAX_PATH, sandbox, L"ctl_cross.dll"));
    CHECK(join_w(dll_pos, MAX_PATH, sandbox, L"ctl_pos.dll"));
    CHECK(join_w(dll_unaligned, MAX_PATH, sandbox, L"ctl_unaligned.dll"));

    static const BYTE kCorrupt[] = "NOT_A_VALID_PE64_DLL";
    CHECK(write_file_bytes(dll_corrupt, kCorrupt, (DWORD)(sizeof(kCorrupt) - 1u)));
    CHECK(write_wizard_ext_dll(dll_noexp, FALSE, FALSE, 0u, 3u, 0u, 0ull));
    CHECK(write_wizard_ext_dll(dll_badexp, TRUE, TRUE, 0u, 3u, 0u, 0ull));
    CHECK(write_wizard_ext_dll(dll_efail, TRUE, FALSE, G_E_FAIL, 3u, 0u, 0ull));
    CHECK(write_wizard_ext_dll(dll_hr5, TRUE, FALSE, G_HR_ACCESS_DENIED, 3u, 0u, 0ull));
    CHECK(write_wizard_ext_dll(dll_zero, TRUE, FALSE, 0u, 0u, 0u, 0ull));
    CHECK(write_wizard_ext_dll(dll_badtbl, TRUE, FALSE, 0u, 1u, 1u, 0ull));
    CHECK(write_wizard_ext_dll(dll_noslot1, TRUE, FALSE, 0u, 1u, 2u, 0ull));
    CHECK(write_wizard_ext_dll(dll_nullpfn, TRUE, FALSE, 0u, 2u, 3u, 0ull));
    CHECK(write_wizard_ext_dll(dll_nonexec, TRUE, FALSE, 0u, 1u, 4u, 0ull));
    CHECK(write_wizard_ext_dll(
        dll_cross, TRUE, FALSE, 0u, 1u, 5u, (uint64_t)(uintptr_t)(void *)foreign_exe_callback));
    CHECK(write_wizard_ext_dll(dll_pos, TRUE, FALSE, 0u, 3u, 0u, 0ull));
    CHECK(write_wizard_ext_dll(dll_unaligned, TRUE, FALSE, 0u, 1u, 6u, 0ull));

    /* Clean any stale registry key first. */
    (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, WIZARD_EXT_KEY);

    /* 1. Missing registry key / value -> ERROR_FILE_NOT_FOUND, out ptr untouched. */
    {
        const void *ctl_out = (const void *)(uintptr_t)0x11223344u;
        SetLastError(0u);
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, &ctl_out));
        CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
        CHECK(ctl_out == (const void *)(uintptr_t)0x11223344u);

        HKEY hkey = NULL;
        CHECK(p_RegCreateKeyExW(HKEY_LOCAL_MACHINE, WIZARD_EXT_KEY, 0, NULL, 0,
                                KEY_ALL_ACCESS, NULL, &hkey, NULL) == (LONG)ERROR_SUCCESS);
        CHECK(p_RegCloseKey(hkey) == (LONG)ERROR_SUCCESS);
        SetLastError(0u);
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, &ctl_out));
        CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
        CHECK(ctl_out == (const void *)(uintptr_t)0x11223344u);
    }

    /* 2. Wrong registry types, UNC, self-recursion, builtin, missing, corrupt, and .exe. */
    {
        DWORD dw = 1u;
        CHECK(set_ext_reg_raw(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_DWORD, (const BYTE *)&dw, sizeof(dw)));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_INVALID_DATA);

        CHECK(set_ext_reg_raw(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_BINARY, (const BYTE *)"abc", 3u));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_INVALID_DATA);

        static const WCHAR *const bad_mod_paths[] = {
            L"",
            L"\\\\server\\share\\ext.dll",
            L"cryptui.dll",
            L"kernel32.dll",
        };
        for (size_t i = 0; i < sizeof(bad_mod_paths) / sizeof(bad_mod_paths[0]); i++) {
            CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_SZ, bad_mod_paths[i]));
            CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
            CHECK(GetLastError() == ERROR_MOD_NOT_FOUND);
        }

        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_missing));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_MOD_NOT_FOUND);

        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_corrupt));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_BAD_EXE_FORMAT);

        /* Main .exe lacks IMAGE_FILE_DLL and must be rejected. */
        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, self_path));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_BAD_EXE_FORMAT);
    }

    /* 3. Negative PE64 DLL fixtures: export, GetFunctionTable, table lookup, same-image checks. */
    {
        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_noexp));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_PROC_NOT_FOUND);
        CHECK(GetModuleHandleW(L"ctl_noexp.dll") == NULL);

        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_badexp));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_PROC_NOT_FOUND);
        CHECK(GetModuleHandleW(L"ctl_badexp.dll") == NULL);

        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_efail));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_INVALID_FUNCTION);
        CHECK(GetModuleHandleW(L"ctl_efail.dll") == NULL);

        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_hr5));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(GetModuleHandleW(L"ctl_hr5.dll") == NULL);

        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_zero));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_INVALID_FUNCTION);
        CHECK(GetModuleHandleW(L"ctl_zero.dll") == NULL);

        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_badtbl));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(GetModuleHandleW(L"ctl_badtbl.dll") == NULL);

        const void *ctl_out = (const void *)(uintptr_t)0x99887766u;
        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_noslot1));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, &ctl_out));
        CHECK(GetLastError() == ERROR_NOT_FOUND);
        CHECK(ctl_out == NULL);
        CHECK(GetModuleHandleW(L"ctl_noslot1.dll") == NULL);

        ctl_out = (const void *)(uintptr_t)0x55443322u;
        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_nullpfn));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, &ctl_out));
        CHECK(GetLastError() == ERROR_NOT_FOUND);
        CHECK(ctl_out == NULL);
        CHECK(GetModuleHandleW(L"ctl_nullpfn.dll") == NULL);

        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_nonexec));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_PROC_NOT_FOUND);
        CHECK(GetModuleHandleW(L"ctl_nonexec.dll") == NULL);

        g_foreign_calls = 0;
        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_cross));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, NULL, NULL));
        CHECK(GetLastError() == ERROR_PROC_NOT_FOUND);
        CHECK(g_foreign_calls == 0);
        CHECK(GetModuleHandleW(L"ctl_cross.dll") == NULL);
    }

    /* 4. Positive REG_EXPAND_SZ dispatch, odd (+1) ppCTLContext, guard-page rejection,
     *    FALSE callback return, and unaligned (+1) FunctionTableEntry. */
    {
        CHECK(SetEnvironmentVariableW(L"CTL270_TEST_DIR", sandbox));
        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_EXPAND_SZ, L"%CTL270_TEST_DIR%\\ctl_pos.dll"));

        G_CTL_TRACE trace;
        memset(&trace, 0, sizeof(trace));
        trace.preZeroedValue = 0xFFFFFFFFFFFFFFFFull;
        trace.outValueToWrite = 0x1122334455667788ull;
        trace.returnBool = TRUE;

        BYTE raw_out[16];
        memset(raw_out, 0x5A, sizeof(raw_out));
        uint64_t stale = 0xAABBCCDDEEFF0011ull;
        memcpy(raw_out + 1, &stale, sizeof(stale));

        const WCHAR *title = L"CTL270 Test Wizard";
        HWND fake_hwnd = (HWND)(uintptr_t)0x24680u;
        const void *fake_dest = (const void *)(uintptr_t)0x13579BDFu;

        CHECK(p_CryptUIWizBuildCTL(
            0x80000001u,
            fake_hwnd,
            title,
            &trace,
            fake_dest,
            (const void **)(raw_out + 1)
        ));
        CHECK(trace.calls == 1u);
        CHECK(trace.dwFlags == 0x80000001u);
        CHECK(trace.hwndParent == (uint64_t)(uintptr_t)fake_hwnd);
        CHECK(trace.pwszWizardTitle == (uint64_t)(uintptr_t)title);
        CHECK(trace.pDestInfo == (uint64_t)(uintptr_t)fake_dest);
        CHECK(trace.ppCTLContext == (uint64_t)(uintptr_t)(raw_out + 1));
        CHECK(trace.preZeroedValue == 0ull);

        uint64_t written_out = 0;
        memcpy(&written_out, raw_out + 1, sizeof(written_out));
        CHECK(written_out == 0x1122334455667788ull);
        CHECK(raw_out[0] == 0x5A && raw_out[9] == 0x5A);
        CHECK(GetModuleHandleW(L"ctl_pos.dll") == NULL);

        /* Callback returning FALSE with NULL ppCTLContext. */
        trace.returnBool = FALSE;
        CHECK(!p_CryptUIWizBuildCTL(0x00000002u, NULL, NULL, &trace, NULL, NULL));
        CHECK(trace.calls == 2u);
        CHECK(trace.dwFlags == 0x00000002u);
        CHECK(trace.ppCTLContext == 0ull);
        CHECK(GetModuleHandleW(L"ctl_pos.dll") == NULL);

        /* Unwritable & 0x4000 guard-page ppCTLContext rejected before callback dispatch. */
        trace.returnBool = TRUE;
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, &trace, NULL, (const void **)(uintptr_t)0x1000u));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(trace.calls == 2u);

        BYTE *pages = (BYTE *)VirtualAlloc(
            NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(pages != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
        CHECK(!p_CryptUIWizBuildCTL(
            0u, NULL, NULL, &trace, NULL, (const void **)(pages + PAGE_STRIDE - 4u)));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(trace.calls == 2u);

        CHECK(VirtualProtect(pages, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(!p_CryptUIWizBuildCTL(0u, NULL, NULL, &trace, NULL, (const void **)pages));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(trace.calls == 2u);
        CHECK(VirtualFree(pages, 0, MEM_RELEASE));

        /* Positive dispatch via unaligned (+1) FunctionTableEntry table (mode 6). */
        CHECK(set_ext_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              REG_SZ, dll_unaligned));
        trace.preZeroedValue = 0xDEADBEEFull;
        trace.outValueToWrite = 0xCAFEBABE12345678ull;
        trace.returnBool = TRUE;
        const void *unaligned_out = (const void *)(uintptr_t)0x7777u;
        CHECK(p_CryptUIWizBuildCTL(0x00000005u, fake_hwnd, title, &trace, fake_dest, &unaligned_out));
        CHECK(trace.calls == 3u);
        CHECK(trace.preZeroedValue == 0ull);
        CHECK(unaligned_out == (const void *)(uintptr_t)0xCAFEBABE12345678ull);
        CHECK(GetModuleHandleW(L"ctl_unaligned.dll") == NULL);

        /* Positive dispatch with NULL pSrcInfo. */
        const void *null_src_out = NULL;
        CHECK(p_CryptUIWizBuildCTL(0u, NULL, NULL, NULL, fake_dest, &null_src_out));
        CHECK(null_src_out == fake_dest);
        CHECK(GetModuleHandleW(L"ctl_unaligned.dll") == NULL);
    }

    /* Clean up registry, environment, temp DLLs, and sandbox directory. */
    (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, WIZARD_EXT_KEY);
    SetEnvironmentVariableW(L"CTL270_TEST_DIR", NULL);
    (void)DeleteFileW(dll_corrupt);
    (void)DeleteFileW(dll_noexp);
    (void)DeleteFileW(dll_badexp);
    (void)DeleteFileW(dll_efail);
    (void)DeleteFileW(dll_hr5);
    (void)DeleteFileW(dll_zero);
    (void)DeleteFileW(dll_badtbl);
    (void)DeleteFileW(dll_noslot1);
    (void)DeleteFileW(dll_nullpfn);
    (void)DeleteFileW(dll_nonexec);
    (void)DeleteFileW(dll_cross);
    (void)DeleteFileW(dll_pos);
    (void)DeleteFileW(dll_unaligned);
    (void)RemoveDirectoryW(sandbox);

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(cryptui));
    puts("PASS zero_ctl270");
    return 0;
}
