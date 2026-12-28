// Dynamic Win64 guest regression for mapi32.dll / mapistub.dll Extended MAPI
// OMI provider flag and profile provider init stub forwarding:
//   - ord 24:  PRProviderInit
//   - ord 246: HrGetOmiProvidersFlags
//   - ord 247: HrGetOmiProvidersFlags@8
//   - ord 248: HrSetOmiProvidersFlagsInvalid
//   - ord 249: HrSetOmiProvidersFlagsInvalid@4
// Exercises standalone guest x64 PE32+ provider DLLs, registry resolution
// (direct HKLM DLLPathEx, HKCU->HKLM REG_EXPAND_SZ, MSMapiApps override,
// mapi32x.dll + mapisvc.inf fallback), PE/stub/UNC rejection, unaligned and
// 0x4000 guard-page out-pointers, 9-argument MAPI allocator round-trip, and
// re-entrant Arc pinning during mid-call registry changes.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define PAGE_STRIDE 0x4000u

#define HR_OK         ((HRESULT)0x00000000L)
#define HR_FAIL       ((HRESULT)0x80004005L)
#define HR_INVALIDARG ((HRESULT)0x80070057L)

typedef HRESULT (WINAPI *fn_HrGetOmiProvidersFlags)(ULONG_PTR, DWORD *);
typedef HRESULT (WINAPI *fn_ordinal8)(ULONG_PTR, ULONG_PTR, DWORD, ULONG_PTR *);
typedef HRESULT (WINAPI *fn_wizard)(HWND, DWORD, const char **, DWORD, char *);
typedef void (WINAPI *fn_filter)(DWORD);
typedef HRESULT (WINAPI *fn_HrSetOmiProvidersFlagsInvalid)(ULONG_PTR);
typedef HRESULT (WINAPI *fn_PRProviderInit)(
    HINSTANCE, void *, void *, void *, void *, ULONG, ULONG, ULONG *, void **);

typedef LONG (WINAPI *fn_MAPIAllocateBuffer)(ULONG, void **);
typedef LONG (WINAPI *fn_MAPIAllocateMore)(ULONG, void *, void **);
typedef ULONG (WINAPI *fn_MAPIFreeBuffer)(void *);

typedef LONG (WINAPI *fn_RegCreateKeyExA)(
    HKEY, LPCSTR, DWORD, LPSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *fn_RegSetValueExA)(HKEY, LPCSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteTreeA)(HKEY, LPCSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static fn_RegCreateKeyExA pRegCreateKeyExA;
static fn_RegSetValueExA  pRegSetValueExA;
static fn_RegDeleteTreeA  pRegDeleteTreeA;
static fn_RegCloseKey     pRegCloseKey;

static fn_HrSetOmiProvidersFlagsInvalid g_nested_set_invalid;
static int g_reenter_arm = 0;
static DWORD g_reenter_invalid_arg = 0;
static char g_reenter_swap_path[MAX_PATH];
static DWORD g_exe_provider_flags = 0x00778800u;
static DWORD filter_flags;

// These exports belong to the guest provider. Verify which profile it
// selected, not just whether control reached a provider function.
__declspec(dllexport) void WINAPI InstallFilterHook(DWORD flags) {
    filter_flags = flags;
}

__declspec(dllexport) HRESULT WINAPI LaunchWizard(
    HWND owner, DWORD flags, const char **services, DWORD capacity, char *out
) {
    if ((uintptr_t)owner != 0x123456789abcull || flags != filter_flags ||
        !services || !services[0] || !out || capacity <= strlen(services[0]))
        return HR_INVALIDARG;
    memcpy(out, services[0], strlen(services[0]) + 1);
    return HR_OK;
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

static int reg_set_str(HKEY root, const char *subkey, const char *name, DWORD ty, const char *val) {
    HKEY hk = NULL;
    if (pRegCreateKeyExA(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk, NULL) != ERROR_SUCCESS) {
        return 0;
    }
    DWORD len = (DWORD)(strlen(val) + 1);
    LONG rc = pRegSetValueExA(hk, name, 0, ty, (const BYTE *)val, len);
    pRegCloseKey(hk);
    return rc == ERROR_SUCCESS ? 1 : 0;
}

static void clean_mail_registry(void) {
    if (pRegDeleteTreeA) {
        pRegDeleteTreeA(HKEY_CURRENT_USER, "Software\\Clients\\Mail");
        pRegDeleteTreeA(HKEY_LOCAL_MACHINE, "Software\\Clients\\Mail");
        pRegDeleteTreeA(
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\Windows Messaging Subsystem\\MSMapiApps"
        );
    }
    SetEnvironmentVariableA("OMI196_TEST_DIR", NULL);
}

static int write_all(const char *path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileA(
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

// Build a real standalone relocatable Win64 PE32+ DLL (0x800 bytes on disk,
// 0x4000 bytes mapped: .text @0x1000, .rdata @0x2000, .data @0x3000) exporting:
//   - HrGetOmiProvidersFlags        @0x1020
//   - HrSetOmiProvidersFlagsInvalid @0x1050
//   - PRProviderInit                @0x1080
// All code uses RIP-relative addressing into .data so it runs at any load base.
static void build_provider_dll(BYTE img[0x800], uint32_t initial_flags) {
    memset(img, 0, 0x800);
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    // PE header at 0x80
    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // AMD64
    put_u16(img + 0x86, 3u);      // .text, .rdata, .data
    put_u16(img + 0x94, 240u);    // SizeOfOptionalHeader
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
    put_u32(img + opt + 108, 16u);            // NumberOfRvaAndSizes
    // DataDirectory[0]: Export Directory @ RVA 0x2000, size 0x180
    put_u32(img + opt + 112, 0x2000u);
    put_u32(img + opt + 116, 0x180u);

    // Section headers at opt + 240 = 0x188
    size_t sh = opt + 240;
    // [0] .text
    memcpy(img + sh, ".text", 5);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x1000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x200u);
    put_u32(img + sh + 36, 0x60000020u);
    // [1] .rdata
    sh += 40;
    memcpy(img + sh, ".rdata", 6);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x2000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x400u);
    put_u32(img + sh + 36, 0x40000040u);
    // [2] .data
    sh += 40;
    memcpy(img + sh, ".data", 5);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x3000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x600u);
    put_u32(img + sh + 36, 0xC0000040u);

    // .text at raw 0x200 (RVA 0x1000): pad with int3 (0xCC)
    memset(img + 0x200, 0xCC, 0x200);
    // RVA 0x1000: DllMain -> mov eax, 1; ret
    static const BYTE code_dllmain[] = { 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3 };
    memcpy(img + 0x200, code_dllmain, sizeof(code_dllmain));

    // RVA 0x1020: HrGetOmiProvidersFlags(rcx=dwFlags, rdx=lpdwFlags)
    //   if (!rdx) return E_INVALIDARG (0x80070057);
    //   *rdx = g_flags | (uint32_t)rcx; g_calls++; return S_OK;
    static const BYTE code_get_flags[] = {
        0x48, 0x85, 0xD2,
        0x75, 0x06,
        0xB8, 0x57, 0x00, 0x07, 0x80,
        0xC3,
        0x8B, 0x05, 0xCF, 0x1F, 0x00, 0x00,
        0x09, 0xC8,
        0x89, 0x02,
        0xFF, 0x05, 0xCD, 0x1F, 0x00, 0x00,
        0x31, 0xC0,
        0xC3,
    };
    memcpy(img + 0x220, code_get_flags, sizeof(code_get_flags));

    // RVA 0x1050: HrSetOmiProvidersFlagsInvalid(rcx=dwFlags)
    //   g_invalid_arg = (uint32_t)rcx; g_flags |= 0x80000000u; g_calls++; return S_OK;
    static const BYTE code_set_invalid[] = {
        0x89, 0x0D, 0xAE, 0x1F, 0x00, 0x00,
        0x81, 0x0D, 0xA0, 0x1F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80,
        0xFF, 0x05, 0xA2, 0x1F, 0x00, 0x00,
        0x31, 0xC0,
        0xC3,
    };
    memcpy(img + 0x250, code_set_invalid, sizeof(code_set_invalid));

    // RVA 0x1080: PRProviderInit(9 Win64 args)
    //   if (!lpulProviderVer || !lppProvider) return E_INVALIDARG;
    //   *lpulProviderVer = ulMAPIVer ^ g_flags;
    //   *lppProvider = hInstance ^ lpMalloc ^ lpAlloc ^ lpMore ^ lpFree ^ ulFlags;
    //   g_calls++; return S_OK;
    static const BYTE code_pr_init[] = {
        0x48, 0x8B, 0x44, 0x24, 0x40,
        0x48, 0x85, 0xC0,
        0x74, 0x3A,
        0x4C, 0x8B, 0x54, 0x24, 0x48,
        0x4D, 0x85, 0xD2,
        0x74, 0x30,
        0x44, 0x8B, 0x5C, 0x24, 0x38,
        0x44, 0x33, 0x1D, 0x60, 0x1F, 0x00, 0x00,
        0x44, 0x89, 0x18,
        0x48, 0x31, 0xD1,
        0x4C, 0x31, 0xC1,
        0x4C, 0x31, 0xC9,
        0x48, 0x33, 0x4C, 0x24, 0x28,
        0x8B, 0x44, 0x24, 0x30,
        0x48, 0x31, 0xC1,
        0x49, 0x89, 0x0A,
        0xFF, 0x05, 0x47, 0x1F, 0x00, 0x00,
        0x31, 0xC0,
        0xC3,
        0xB8, 0x57, 0x00, 0x07, 0x80,
        0xC3,
    };
    memcpy(img + 0x280, code_pr_init, sizeof(code_pr_init));

    // Unnamed export #8 computes *r9 = rcx ^ rdx ^ r8, then returns S_OK.
    static const BYTE code_ordinal8[] = {
        0x48, 0x31, 0xd1, 0x4c, 0x31, 0xc1, 0x49, 0x89, 0x09, 0x31, 0xc0, 0xc3
    };
    memcpy(img + 0x300, code_ordinal8, sizeof(code_ordinal8));

    // .rdata at raw 0x400 (RVA 0x2000): Export Directory (sorted ASCII names)
    size_t exp = 0x400;
    put_u32(img + exp + 16, 5u);       // Base
    put_u32(img + exp + 20, 4u);       // NumberOfFunctions
    put_u32(img + exp + 24, 3u);       // NumberOfNames
    put_u32(img + exp + 28, 0x2030u);  // AddressOfFunctions
    put_u32(img + exp + 32, 0x2040u);  // AddressOfNames
    put_u32(img + exp + 36, 0x2050u);  // AddressOfNameOrdinals

    put_u32(img + 0x430, 0x1020u);
    put_u32(img + 0x434, 0x1050u);
    put_u32(img + 0x438, 0x1080u);
    put_u32(img + 0x43c, 0x1100u);

    put_u16(img + 0x450, 0u);
    put_u16(img + 0x452, 1u);
    put_u16(img + 0x454, 2u);

    static const char *const names[3] = {
        "HrGetOmiProvidersFlags",
        "HrSetOmiProvidersFlagsInvalid",
        "PRProviderInit",
    };
    size_t str_off = 0x460;
    for (size_t i = 0; i < 3; i++) {
        put_u32(img + 0x440 + i * 4, (uint32_t)(0x2000u + (str_off - exp)));
        size_t n = strlen(names[i]) + 1;
        memcpy(img + str_off, names[i], n);
        str_off += n;
    }

    // .data at raw 0x600 (RVA 0x3000): g_flags, g_invalid_arg, g_calls
    put_u32(img + 0x600, initial_flags);
}

// Build a synthetic negative PE (either PE32 x86 or recursive MAPI stub copy).
static void build_invalid_pe(BYTE img[0x600], int pe32_plus, int as_stub) {
    memset(img, 0, 0x600);
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);
    img[0x80] = 'P';
    img[0x81] = 'E';
    uint16_t machine = pe32_plus ? 0x8664u : 0x014Cu;
    uint16_t opt_size = pe32_plus ? 0xF0u : 0xE0u;
    put_u16(img + 0x84, machine);
    put_u16(img + 0x86, 1u);
    put_u16(img + 0x94, opt_size);
    put_u16(img + 0x96, 0x2022u);

    size_t opt = 0x98;
    put_u16(img + opt, pe32_plus ? 0x020Bu : 0x010Bu);
    put_u32(img + opt + 32, 0x1000u);
    put_u32(img + opt + 36, 0x200u);
    put_u32(img + opt + 56, 0x2000u);
    put_u32(img + opt + 60, 0x200u);
    size_t num_dirs_rel = pe32_plus ? 108 : 92;
    size_t data_dir_rel = pe32_plus ? 112 : 96;
    put_u32(img + opt + num_dirs_rel, 16u);
    put_u32(img + opt + data_dir_rel, 0x1000u);
    put_u32(img + opt + data_dir_rel + 4, 0x180u);

    size_t sh = opt + opt_size;
    memcpy(img + sh, ".text", 5);
    put_u32(img + sh + 8, 0x300u);
    put_u32(img + sh + 12, 0x1000u);
    put_u32(img + sh + 16, 0x400u);
    put_u32(img + sh + 20, 0x200u);
    put_u32(img + sh + 36, 0x60000020u);

    size_t exp = 0x200;
    const char *const stub_names[2] = { "FixMAPI", "GetOutlookVersion" };
    const char *const x86_names[1]  = { "HrGetOmiProvidersFlags" };
    const char *const *list = as_stub ? stub_names : x86_names;
    size_t count = as_stub ? 2 : 1;
    put_u32(img + exp + 20, (uint32_t)count);
    put_u32(img + exp + 24, (uint32_t)count);
    put_u32(img + exp + 28, 0x1100u);
    put_u32(img + exp + 32, 0x1028u);
    put_u32(img + exp + 36, 0x1140u);
    size_t str_off = exp + 40 + count * 4;
    for (size_t i = 0; i < count; i++) {
        put_u32(img + 0x300 + i * 4, 0x1200u);
        put_u16(img + 0x340 + i * 2, (uint16_t)i);
        put_u32(img + exp + 40 + i * 4, (uint32_t)(0x1000u + (str_off - exp)));
        size_t n = strlen(list[i]) + 1;
        memcpy(img + str_off, list[i], n);
        str_off += n;
    }
    img[0x400] = 0xC3;
}

// Guest .exe-exported provider functions for MAPI allocator round-trip and
// re-entrant mid-call registry swap testing.
__declspec(dllexport) HRESULT WINAPI HrGetOmiProvidersFlags(ULONG_PTR dwFlags, DWORD *lpdwFlags) {
    if (!lpdwFlags) {
        return HR_INVALIDARG;
    }
    if (g_reenter_arm) {
        g_reenter_arm = 0;
        // Mutate registry mid-call; nested call must stay pinned on this provider.
        reg_set_str(HKEY_LOCAL_MACHINE, "Software\\Clients\\Mail", "DLLPathEx", REG_SZ, g_reenter_swap_path);
        if (g_nested_set_invalid) {
            HRESULT hr = g_nested_set_invalid(0xBEEFu);
            if (hr != HR_OK) {
                return hr;
            }
        }
    }
    DWORD val = g_exe_provider_flags | (DWORD)(dwFlags & 0xFFFFu);
    memcpy(lpdwFlags, &val, sizeof(val));
    return HR_OK;
}

__declspec(dllexport) HRESULT WINAPI HrSetOmiProvidersFlagsInvalid(ULONG_PTR dwFlags) {
    g_reenter_invalid_arg = (DWORD)dwFlags;
    g_exe_provider_flags |= 0x80000000u;
    return HR_OK;
}

__declspec(dllexport) HRESULT WINAPI PRProviderInit(
    HINSTANCE hInstance,
    void *lpMalloc,
    void *lpAllocateBuffer,
    void *lpAllocateMore,
    void *lpFreeBuffer,
    ULONG ulFlags,
    ULONG ulMAPIVer,
    ULONG *lpulProviderVer,
    void **lppProvider
) {
    if (!lpulProviderVer || !lppProvider || !lpAllocateBuffer || !lpAllocateMore || !lpFreeBuffer) {
        return HR_INVALIDARG;
    }
    fn_MAPIAllocateBuffer pAlloc = (fn_MAPIAllocateBuffer)lpAllocateBuffer;
    fn_MAPIAllocateMore pMore = (fn_MAPIAllocateMore)lpAllocateMore;
    fn_MAPIFreeBuffer pFree = (fn_MAPIFreeBuffer)lpFreeBuffer;

    void *block = NULL;
    if (pAlloc(32, &block) != 0 || !block) {
        return HR_FAIL;
    }
    void *child = NULL;
    if (pMore(16, block, &child) != 0 || !child) {
        pFree(block);
        return HR_FAIL;
    }
    uint64_t sig = ((uint64_t)(uintptr_t)hInstance)
        ^ ((uint64_t)(uintptr_t)lpMalloc)
        ^ (uint64_t)ulFlags;
    memcpy(block, &sig, sizeof(sig));
    uint32_t tag = 0x50524F56u; // "PROV"
    memcpy(child, &tag, sizeof(tag));

    ULONG ver = ulMAPIVer ^ 0x00020001u;
    memcpy(lpulProviderVer, &ver, sizeof(ver));
    memcpy(lppProvider, &block, sizeof(block));
    return HR_OK;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE adv = LoadLibraryA("advapi32.dll");
    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(adv && mapi && stub);
    CHECK(is_port_builtin(mapi) && is_port_builtin(stub));

    pRegCreateKeyExA = (fn_RegCreateKeyExA)(void *)GetProcAddress(adv, "RegCreateKeyExA");
    pRegSetValueExA  = (fn_RegSetValueExA)(void *)GetProcAddress(adv, "RegSetValueExA");
    pRegDeleteTreeA  = (fn_RegDeleteTreeA)(void *)GetProcAddress(adv, "RegDeleteTreeA");
    pRegCloseKey     = (fn_RegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(pRegCreateKeyExA && pRegSetValueExA && pRegDeleteTreeA && pRegCloseKey);

    // 1. Verify exact name, decorated name, and ordinal wiring on both mapi32 and mapistub.
    struct { WORD ord; const char *name; } slots[] = {
        { 24,  "PRProviderInit" },
        { 25,  "LAUNCHWIZARD" },
        { 26,  "LaunchWizard@20" },
        { 51,  "InstallFilterHook@4" },
        { 246, "HrGetOmiProvidersFlags" },
        { 247, "HrGetOmiProvidersFlags@8" },
        { 248, "HrSetOmiProvidersFlagsInvalid" },
        { 249, "HrSetOmiProvidersFlagsInvalid@4" },
    };
    for (size_t i = 0; i < sizeof(slots) / sizeof(slots[0]); i++) {
        void *m_name = (void *)GetProcAddress(mapi, slots[i].name);
        void *m_ord  = (void *)GetProcAddress(mapi, MAKEINTRESOURCEA(slots[i].ord));
        void *s_name = (void *)GetProcAddress(stub, slots[i].name);
        void *s_ord  = (void *)GetProcAddress(stub, MAKEINTRESOURCEA(slots[i].ord));
        CHECK(m_name && m_name == m_ord && s_name && s_name == s_ord);
    }

    fn_HrGetOmiProvidersFlags pGetMapi =
        (fn_HrGetOmiProvidersFlags)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(246));
    fn_HrGetOmiProvidersFlags pGetStub8 =
        (fn_HrGetOmiProvidersFlags)(void *)GetProcAddress(stub, "HrGetOmiProvidersFlags@8");
    fn_HrSetOmiProvidersFlagsInvalid pSetMapi =
        (fn_HrSetOmiProvidersFlagsInvalid)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(248));
    fn_HrSetOmiProvidersFlagsInvalid pSetStub4 =
        (fn_HrSetOmiProvidersFlagsInvalid)(void *)GetProcAddress(stub, "HrSetOmiProvidersFlagsInvalid@4");
    fn_PRProviderInit pPrInitMapi =
        (fn_PRProviderInit)(void *)GetProcAddress(mapi, MAKEINTRESOURCEA(24));
    fn_PRProviderInit pPrInitStub =
        (fn_PRProviderInit)(void *)GetProcAddress(stub, "PRProviderInit");
    fn_MAPIAllocateBuffer pMapiAlloc =
        (fn_MAPIAllocateBuffer)(void *)GetProcAddress(mapi, "MAPIAllocateBuffer");
    fn_MAPIAllocateMore pMapiMore =
        (fn_MAPIAllocateMore)(void *)GetProcAddress(mapi, "MAPIAllocateMore");
    fn_MAPIFreeBuffer pMapiFree =
        (fn_MAPIFreeBuffer)(void *)GetProcAddress(mapi, "MAPIFreeBuffer");
    CHECK(pGetMapi && pGetStub8 && pSetMapi && pSetStub4 && pPrInitMapi && pPrInitStub);
    CHECK(pMapiAlloc && pMapiMore && pMapiFree);
    g_nested_set_invalid = pSetStub4;

    clean_mail_registry();

    fn_ordinal8 by_ord[2];
    fn_wizard wizard[2];
    fn_filter filter[2];
    ULONG_PTR value = 0;
    for (int i = 0; i < 2; ++i) {
        HMODULE mod = i ? stub : mapi;
        by_ord[i] = (fn_ordinal8)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(8));
        wizard[i] = (fn_wizard)(void *)GetProcAddress(mod, i ? "LaunchWizard@20" : "LAUNCHWIZARD");
        filter[i] = (fn_filter)(void *)GetProcAddress(mod, "InstallFilterHook@4");
        CHECK(by_ord[i] && wizard[i] && filter[i]);
        CHECK(by_ord[i](0, 0, 0, &value) == HR_FAIL);
        CHECK(wizard[i](NULL, 0, NULL, 0, NULL) == HR_FAIL);
        filter[i](9);
        CHECK(filter_flags == 0);
    }

    // Allocate 2 * 0x4000 region with second page PAGE_NOACCESS for guard-page checks.
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(region != NULL);
    BYTE *guard = region + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // 2. Unconfigured registry -> E_FAIL on all entry points (even with guard-page pointers).
    DWORD flags_out = 0;
    ULONG ver_out = 0;
    void *prov_out = NULL;
    CHECK(pGetMapi(0x12u, &flags_out) == HR_FAIL);
    CHECK(pGetStub8(0x12u, (DWORD *)(void *)guard) == HR_FAIL);
    CHECK(pSetMapi(1u) == HR_FAIL);
    CHECK(pSetStub4(2u) == HR_FAIL);
    CHECK(pPrInitMapi(NULL, NULL, NULL, NULL, NULL, 0, 0, &ver_out, &prov_out) == HR_FAIL);
    CHECK(pPrInitStub(NULL, NULL, NULL, NULL, NULL, 0, 0, (ULONG *)(void *)guard, (void **)(void *)guard) == HR_FAIL);

    // Prepare isolated guest temp directory and standalone x64 provider DLLs.
    char tmp_root[MAX_PATH] = {0};
    DWORD tlen = GetTempPathA(MAX_PATH, tmp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);
    char test_dir[MAX_PATH];
    snprintf(test_dir, sizeof(test_dir), "%somi196_test", tmp_root);
    CreateDirectoryA(test_dir, NULL);

    char path_a[MAX_PATH], path_b[MAX_PATH], path_x86[MAX_PATH], path_stub[MAX_PATH];
    snprintf(path_a, sizeof(path_a), "%s\\prov_a.dll", test_dir);
    snprintf(path_b, sizeof(path_b), "%s\\prov_b.dll", test_dir);
    snprintf(path_x86, sizeof(path_x86), "%s\\bad_x86.dll", test_dir);
    snprintf(path_stub, sizeof(path_stub), "%s\\fake_stub.dll", test_dir);

    BYTE dll_a[0x800], dll_b[0x800], dll_c[0x800], bad_x86[0x600], fake_stub[0x600];
    build_provider_dll(dll_a, 0x00112200u);
    build_provider_dll(dll_b, 0x00334400u);
    build_provider_dll(dll_c, 0x00556600u);
    build_invalid_pe(bad_x86, 0, 0);
    build_invalid_pe(fake_stub, 1, 1);
    CHECK(write_all(path_a, dll_a, sizeof(dll_a)));
    CHECK(write_all(path_b, dll_b, sizeof(dll_b)));
    CHECK(write_all(path_x86, bad_x86, sizeof(bad_x86)));
    CHECK(write_all(path_stub, fake_stub, sizeof(fake_stub)));

    // 3. Direct HKLM\Software\Clients\Mail DLLPathEx -> standalone prov_a.dll.
    CHECK(reg_set_str(HKEY_LOCAL_MACHINE, "Software\\Clients\\Mail", "DLLPathEx", REG_SZ, path_a));

    for (int i = 0; i < 2; ++i) {
        ULONG_PTR lhs = 0xabcdef123456ull + i, rhs = 0xab1234567890ull;
        CHECK(by_ord[i](lhs, rhs, 0xf1234567u, &value) == HR_OK);
        CHECK(value == (lhs ^ rhs ^ 0xf1234567u));
        CHECK(wizard[i](NULL, 0, NULL, 0, NULL) == HR_FAIL);
    }

    // Unaligned output pointer for HrGetOmiProvidersFlags.
    BYTE raw_flags[8];
    memset(raw_flags, 0xAA, sizeof(raw_flags));
    DWORD *unaligned_flags = (DWORD *)(void *)(raw_flags + 1);
    CHECK(pGetMapi(0x34u, unaligned_flags) == HR_OK);
    memcpy(&flags_out, unaligned_flags, sizeof(flags_out));
    CHECK(flags_out == 0x00112234u);
    // Provider NULL check returns E_INVALIDARG.
    CHECK(pGetStub8(0x34u, NULL) == HR_INVALIDARG);

    // HrSetOmiProvidersFlagsInvalid mutates prov_a.dll state; next read observes 0x80000000.
    CHECK(pSetStub4(0x77u) == HR_OK);
    CHECK(pGetStub8(0x05u, &flags_out) == HR_OK);
    CHECK(flags_out == 0x80112205u);

    // PRProviderInit 9-argument dispatch to prov_a.dll with unaligned out-pointers.
    BYTE raw_ver[8], raw_prov[16];
    memset(raw_ver, 0, sizeof(raw_ver));
    memset(raw_prov, 0, sizeof(raw_prov));
    ULONG *unaligned_ver = (ULONG *)(void *)(raw_ver + 3);
    void **unaligned_prov = (void **)(void *)(raw_prov + 5);
    CHECK(pPrInitMapi(
        (HINSTANCE)(uintptr_t)0x1100000000001001ull,
        (void *)(uintptr_t)0x2200000000002002ull,
        (void *)(uintptr_t)0x3300000000003003ull,
        (void *)(uintptr_t)0x4400000000004004ull,
        (void *)(uintptr_t)0x5500000000005005ull,
        0x6006u,
        0x00010010u,
        unaligned_ver,
        unaligned_prov
    ) == HR_OK);
    memcpy(&ver_out, unaligned_ver, sizeof(ver_out));
    memcpy(&prov_out, unaligned_prov, sizeof(prov_out));
    CHECK(ver_out == (0x00010010u ^ 0x80112200u));
    CHECK((uint64_t)(uintptr_t)prov_out == (
        0x1100000000001001ull
        ^ 0x2200000000002002ull
        ^ 0x3300000000003003ull
        ^ 0x4400000000004004ull
        ^ 0x5500000000005005ull
        ^ 0x6006ull
    ));
    CHECK(pPrInitStub(NULL, NULL, NULL, NULL, NULL, 0, 0, NULL, unaligned_prov) == HR_INVALIDARG);

    // 4. Guard-page 0x4000 rejection on out-pointers (exact and straddling).
    CHECK(pGetMapi(1u, (DWORD *)(void *)guard) == HR_INVALIDARG);
    CHECK(pGetMapi(1u, (DWORD *)(void *)(guard - 2)) == HR_INVALIDARG);
    CHECK(pPrInitMapi(NULL, NULL, NULL, NULL, NULL, 0, 0, (ULONG *)(void *)(guard - 2), unaligned_prov) == HR_INVALIDARG);
    CHECK(pPrInitMapi(NULL, NULL, NULL, NULL, NULL, 0, 0, unaligned_ver, (void **)(void *)(guard - 4)) == HR_INVALIDARG);

    // 5. Switch via HKCU default -> HKLM client subkey with REG_EXPAND_SZ -> prov_b.dll.
    clean_mail_registry();
    CHECK(SetEnvironmentVariableA("OMI196_TEST_DIR", test_dir));
    CHECK(reg_set_str(HKEY_CURRENT_USER, "Software\\Clients\\Mail", NULL, REG_SZ, "GuestMail"));
    CHECK(reg_set_str(
        HKEY_LOCAL_MACHINE,
        "Software\\Clients\\Mail\\GuestMail",
        "DLLPathEx",
        REG_EXPAND_SZ,
        "%OMI196_TEST_DIR%\\prov_b.dll"
    ));
    CHECK(pGetMapi(0x09u, &flags_out) == HR_OK);
    CHECK(flags_out == 0x00334409u);

    // 6. MSMapiApps override matching this guest .exe name switches to ForcedClient (prov_a.dll).
    char exe_path[MAX_PATH] = {0};
    DWORD elen = GetModuleFileNameA(NULL, exe_path, MAX_PATH);
    CHECK(elen > 0 && elen < MAX_PATH);
    const char *exe_base = strrchr(exe_path, '\\');
    exe_base = exe_base ? exe_base + 1 : exe_path;
    CHECK(reg_set_str(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows Messaging Subsystem\\MSMapiApps",
        exe_base,
        REG_SZ,
        "ForcedClient"
    ));
    CHECK(reg_set_str(
        HKEY_LOCAL_MACHINE,
        "Software\\Clients\\Mail\\ForcedClient",
        "DLLPathEx",
        REG_SZ,
        path_a
    ));
    CHECK(pGetStub8(0x0Au, &flags_out) == HR_OK);
    CHECK((flags_out & 0x00FFFFFFu) == 0x0011220Au);

    // 7. Legacy mapi32x.dll fallback requires mapisvc.inf when MSMapiApps is absent.
    clean_mail_registry();
    char sysdir[MAX_PATH] = {0};
    UINT slen = GetSystemDirectoryA(sysdir, MAX_PATH);
    CHECK(slen > 0 && slen < MAX_PATH - 32);
    CreateDirectoryA("C:\\Windows", NULL);
    CreateDirectoryA(sysdir, NULL);
    char p_mapi32x[MAX_PATH], p_mapisvc[MAX_PATH];
    snprintf(p_mapi32x, sizeof(p_mapi32x), "%s\\mapi32x.dll", sysdir);
    snprintf(p_mapisvc, sizeof(p_mapisvc), "%s\\mapisvc.inf", sysdir);
    DeleteFileA(p_mapisvc);
    CHECK(write_all(p_mapi32x, dll_c, sizeof(dll_c)));
    CHECK(pGetMapi(0x01u, &flags_out) == HR_FAIL);
    static const BYTE inf_bytes[] = "[Services]\r\n";
    CHECK(write_all(p_mapisvc, inf_bytes, (DWORD)(sizeof(inf_bytes) - 1)));
    CHECK(pGetMapi(0x07u, &flags_out) == HR_OK);
    CHECK(flags_out == 0x00556607u);
    DeleteFileA(p_mapisvc);
    // Cleanly invalidate cache before removing mapi32x.dll.
    CHECK(pGetMapi(0x01u, &flags_out) == HR_FAIL);
    DeleteFileA(p_mapi32x);

    // 8. Negative security checks: UNC path, self-recursion, stub PE, non-x64 PE32.
    const char *bad_paths[] = {
        "\\\\server\\share\\prov_a.dll",
        "C:\\Windows\\System32\\mapi32.dll",
        "C:\\Windows\\System32\\mapistub.dll",
        path_stub,
        path_x86,
    };
    for (size_t i = 0; i < sizeof(bad_paths) / sizeof(bad_paths[0]); i++) {
        CHECK(reg_set_str(HKEY_LOCAL_MACHINE, "Software\\Clients\\Mail", "DLLPathEx", REG_SZ, bad_paths[i]));
        CHECK(pGetMapi(0x01u, &flags_out) == HR_FAIL);
    }

    // 9. Guest .exe-exported provider: live MAPI allocator round-trip + re-entrant Arc pin.
    CHECK(GetProcAddress(GetModuleHandleA(NULL), "PRProviderInit") != NULL);
    CHECK(reg_set_str(HKEY_LOCAL_MACHINE, "Software\\Clients\\Mail", "DLLPathEx", REG_SZ, exe_path));

    for (int i = 0; i < 2; ++i) {
        const char *services[] = {i ? "local-B" : "local-A", NULL};
        char choice[32] = {0};
        HWND owner = (HWND)(uintptr_t)0x123456789abcull;
        DWORD flags = 0x11001122u + i;
        filter[i](flags);
        CHECK(filter_flags == flags);
        CHECK(wizard[i](owner, flags, services, 1, choice) == HR_INVALIDARG && !choice[0]);
        CHECK(wizard[i](owner, flags, services, sizeof(choice), choice) == HR_OK);
        CHECK(!strcmp(choice, services[0]));
    }

    void *alloc_prov = NULL;
    ULONG alloc_ver = 0;
    CHECK(pPrInitStub(
        (HINSTANCE)(uintptr_t)0xABCD1234ull,
        (void *)(uintptr_t)0x01020304ull,
        (void *)pMapiAlloc,
        (void *)pMapiMore,
        (void *)pMapiFree,
        0x55AAu,
        0x00010010u,
        &alloc_ver,
        &alloc_prov
    ) == HR_OK);
    CHECK(alloc_ver == (0x00010010u ^ 0x00020001u));
    CHECK(alloc_prov != NULL);
    uint64_t got_sig = 0;
    memcpy(&got_sig, alloc_prov, sizeof(got_sig));
    CHECK(got_sig == (0xABCD1234ull ^ 0x01020304ull ^ 0x55AAull));
    CHECK(pMapiFree(alloc_prov) == 0);

    // Re-entrancy: swap DLLPathEx to prov_b.dll mid-call; nested call stays pinned on exe.
    snprintf(g_reenter_swap_path, sizeof(g_reenter_swap_path), "%s", path_b);
    g_reenter_invalid_arg = 0;
    g_reenter_arm = 1;
    CHECK(pGetMapi(0x42u, &flags_out) == HR_OK);
    CHECK(g_reenter_invalid_arg == 0xBEEFu);
    CHECK(flags_out == 0x80778842u);

    // After outer call returns, next call unpins exe and switches cleanly to prov_b.dll.
    CHECK(pGetMapi(0x21u, &flags_out) == HR_OK);
    CHECK((flags_out & 0x00FFFFFFu) == 0x00334421u);

    // Final cleanup: unconfigure so cached prov_b.dll is released before deleting files.
    clean_mail_registry();
    CHECK(pGetMapi(0u, &flags_out) == HR_FAIL);
    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    DeleteFileA(path_a);
    DeleteFileA(path_b);
    DeleteFileA(path_x86);
    DeleteFileA(path_stub);
    RemoveDirectoryA(test_dir);

    puts("PASS zero_omi196");
    return 0;
}
