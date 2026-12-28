// Dynamic Win64 guest test for CNG key-protector routing (ncrypt.dll, interface 0x10004):
//   - NCryptOpenKeyProtector
//   - NCryptCloseKeyProtector
//   - NCryptDuplicateKeyProtectorHandle
//   - NCryptProtectKey
//   - NCryptUnprotectKey
// and CNG provider registration/resolution integration in bcrypt.dll / ncrypt.dll.
//
// This executable exports GetKeyProtectionInterface directly so NCryptOpenKeyProtector
// resolves the registered 0x10004 provider through BCryptResolveProviders, pins this
// exact already-loaded guest PE image, validates the 40-byte function table, and
// dispatches genuine guest x64 callbacks with default and custom NCryptAllocPara.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define PAGE_STRIDE 0x4000u

#define KP_IFACE_ID             0x00010004u
#define CRYPT_LOCAL_FLAG        0x00000001u
#define CRYPT_DOMAIN_FLAG       0x00000002u
#define CRYPT_UM_MODE           0x00000001u
#define CRYPT_ALL_PROVS_FLAG    0x00000002u

#define SEC_OK                  ((LONG)0x00000000L)
#define SEC_NTE_BAD_DATA        ((LONG)0x80090005L)
#define SEC_NTE_BAD_PROVIDER    ((LONG)0x80090013L)
#define SEC_NTE_INVALID_HANDLE  ((LONG)0x80090026L)
#define SEC_NTE_INVALID_PARAM   ((LONG)0x80090027L)
#define SEC_NTE_INTERNAL_ERROR  ((LONG)0x8009002DL)

#define NT_INVALID_HANDLE       ((LONG)0xC0000008L)
#define NT_ACCESS_DENIED        ((LONG)0xC0000022L)
#define NT_NOT_SUPPORTED        ((LONG)0xC00000BBL)
#define NT_DLL_NOT_FOUND        ((LONG)0xC0000135L)
#define NT_ENTRYPOINT_NOT_FOUND ((LONG)0xC0000139L)
#define NT_NOT_FOUND            ((LONG)0xC0000225L)

typedef struct {
    ULONG dwInterface;
    ULONG dwFlags;
    ULONG cFunctions;
    ULONG pad;
    LPWSTR *rgpszFunctions;
} TEST_CRYPT_INTERFACE_REG;

typedef struct {
    LPWSTR pszImage;
    ULONG cInterfaces;
    ULONG pad;
    TEST_CRYPT_INTERFACE_REG **rgpInterfaces;
} TEST_CRYPT_IMAGE_REG;

typedef struct {
    ULONG cAliases;
    ULONG pad;
    LPWSTR *rgpszAliases;
    TEST_CRYPT_IMAGE_REG *pUM;
    TEST_CRYPT_IMAGE_REG *pKM;
} TEST_CRYPT_PROVIDER_REG;

typedef struct {
    LPWSTR pszImage;
    ULONG dwFlags;
    ULONG pad;
} TEST_CRYPT_IMAGE_REF;

typedef struct {
    ULONG dwInterface;
    ULONG pad0;
    LPWSTR pszFunction;
    LPWSTR pszProvider;
    ULONG cProperties;
    ULONG pad1;
    void **rgpProperties;
    TEST_CRYPT_IMAGE_REF *pUM;
    TEST_CRYPT_IMAGE_REF *pKM;
} TEST_CRYPT_PROVIDER_REF;

typedef struct {
    ULONG cProviders;
    ULONG pad;
    TEST_CRYPT_PROVIDER_REF **rgpProviders;
} TEST_CRYPT_PROVIDER_REFS;

typedef void *(WINAPI *PFN_TEST_ALLOC)(SIZE_T cbSize);
typedef void (WINAPI *PFN_TEST_FREE)(void *pv);

typedef struct {
    DWORD cbSize;
    DWORD pad;
    PFN_TEST_ALLOC pfnAlloc;
    PFN_TEST_FREE pfnFree;
} TEST_NCRYPT_ALLOC_PARA;

_Static_assert(sizeof(TEST_NCRYPT_ALLOC_PARA) == 24, "NCryptAllocPara size");
_Static_assert(offsetof(TEST_NCRYPT_ALLOC_PARA, cbSize) == 0x00, "cbSize offset");
_Static_assert(offsetof(TEST_NCRYPT_ALLOC_PARA, pfnAlloc) == 0x08, "pfnAlloc offset");
_Static_assert(offsetof(TEST_NCRYPT_ALLOC_PARA, pfnFree) == 0x10, "pfnFree offset");

typedef LONG (WINAPI *PFN_KP_OPEN)(ULONG_PTR *phProtector, LPCWSTR pszRule, DWORD dwFlags);
typedef LONG (WINAPI *PFN_KP_CLOSE)(ULONG_PTR hProtector);
typedef LONG (WINAPI *PFN_KP_PROTECT)(
    ULONG_PTR hProtector,
    const void *pRule,
    const BYTE *pbKey,
    DWORD cbKey,
    const TEST_NCRYPT_ALLOC_PARA *pMemPara,
    HWND hWnd,
    void **ppProtectedKey,
    DWORD dwFlags
);
typedef LONG (WINAPI *PFN_KP_UNPROTECT)(
    ULONG_PTR hProtector,
    const void *pProtectedKey,
    const TEST_NCRYPT_ALLOC_PARA *pMemPara,
    HWND hWnd,
    BYTE **ppbKey,
    DWORD *pcbKey,
    DWORD dwFlags
);

typedef struct {
    uint16_t MajorVersion;
    uint16_t MinorVersion;
    uint32_t pad;
    PFN_KP_OPEN pfnOpen;
    PFN_KP_CLOSE pfnClose;
    PFN_KP_PROTECT pfnProtect;
    PFN_KP_UNPROTECT pfnUnprotect;
} TEST_KP_FUNCTION_TABLE;

_Static_assert(sizeof(TEST_KP_FUNCTION_TABLE) == 40, "KeyProtection function table size");
_Static_assert(offsetof(TEST_KP_FUNCTION_TABLE, MajorVersion) == 0x00, "version offset");
_Static_assert(offsetof(TEST_KP_FUNCTION_TABLE, pfnOpen) == 0x08, "open offset");
_Static_assert(offsetof(TEST_KP_FUNCTION_TABLE, pfnClose) == 0x10, "close offset");
_Static_assert(offsetof(TEST_KP_FUNCTION_TABLE, pfnProtect) == 0x18, "protect offset");
_Static_assert(offsetof(TEST_KP_FUNCTION_TABLE, pfnUnprotect) == 0x20, "unprotect offset");

typedef LONG (WINAPI *PFN_BCryptRegisterProvider)(LPCWSTR, ULONG, const TEST_CRYPT_PROVIDER_REG *);
typedef LONG (WINAPI *PFN_BCryptUnregisterProvider)(LPCWSTR);
typedef LONG (WINAPI *PFN_BCryptQueryProviderRegistration)(LPCWSTR, ULONG, ULONG, ULONG *, void **);
typedef LONG (WINAPI *PFN_BCryptResolveProviders)(LPCWSTR, ULONG, LPCWSTR, LPCWSTR, ULONG, ULONG, ULONG *, void **);
typedef void (WINAPI *PFN_BCryptFreeBuffer)(void *);
typedef LONG (WINAPI *PFN_BCryptOpenAlgorithmProvider)(void **, LPCWSTR, LPCWSTR, ULONG);

typedef LONG (WINAPI *PFN_NCryptOpenKeyProtector)(ULONG_PTR *, LPCWSTR, DWORD);
typedef LONG (WINAPI *PFN_NCryptCloseKeyProtector)(ULONG_PTR);
typedef LONG (WINAPI *PFN_NCryptDuplicateKeyProtectorHandle)(ULONG_PTR, ULONG_PTR *);
typedef LONG (WINAPI *PFN_NCryptProtectKey)(
    ULONG_PTR, const void *, const BYTE *, DWORD, const TEST_NCRYPT_ALLOC_PARA *, HWND, void **, DWORD
);
typedef LONG (WINAPI *PFN_NCryptUnprotectKey)(
    ULONG_PTR, const void *, const TEST_NCRYPT_ALLOC_PARA *, HWND, BYTE **, DWORD *, DWORD
);

static PFN_NCryptOpenKeyProtector pOpen;
static PFN_NCryptCloseKeyProtector pClose;
static PFN_NCryptDuplicateKeyProtectorHandle pDup;
static PFN_NCryptProtectKey pProtect;
static PFN_NCryptUnprotectKey pUnprotect;

// Test-only in-memory provider context & envelope (not a Windows DPAPI-NG wire format).
#define TEST_CTX_MAGIC 0x35313243u
#define TEST_ENV_MAGIC 0x35313245u

typedef struct {
    LPCWSTR pszType;
    LPCWSTR pszValue;
    uint32_t tag;
} TEST_RULE_INFO;

typedef struct {
    uint32_t magic;
    uint32_t open_flags;
    uint32_t instance_id;
    uint8_t mask;
} TEST_PROV_CTX;

typedef struct {
    uint32_t magic;
    uint32_t instance_id;
    uint32_t rule_tag;
    uint32_t protect_flags;
    uint32_t cb_key;
    uint32_t checksum;
} TEST_ENV_HEADER;

static volatile LONG g_open_calls = 0;
static volatile LONG g_close_calls = 0;
static volatile LONG g_protect_calls = 0;
static volatile LONG g_unprotect_calls = 0;
static volatile LONG g_custom_allocs = 0;
static volatile LONG g_custom_frees = 0;
static volatile LONG g_next_instance = 1;
static DWORD g_last_protect_flags = 0;
static DWORD g_last_unprotect_flags = 0;
static HWND g_last_hwnd = NULL;

static ULONG_PTR g_reentry_handle = 0;
static int g_reentry_close_in_protect = 0;
static LONG g_reentry_close_rc = -1;
static LONG g_reentry_dup_rc = -1;
static LONG g_reentry_close_calls_during_protect = -1;

static int g_reentry_infinite_open = 0;
static void *g_invalidate_out_page = NULL;
static int g_open_fail_with_partial = 0;
static int g_open_return_zero_handle = 0;
static int g_protect_force_error = 0;
static int g_unprotect_force_error = 0;

static uint8_t g_non_exec_data[32] = { 0xC3, 0x90, 0x90, 0x90 };

static uint32_t fnv1a_u32(const uint8_t *data, size_t len) {
    uint32_t h = 2166136261u;
    for (size_t i = 0; i < len; ++i) {
        h ^= data[i];
        h *= 16777619u;
    }
    return h;
}

static void *WINAPI custom_alloc(SIZE_T cb) {
    InterlockedIncrement(&g_custom_allocs);
    return LocalAlloc(LPTR, cb);
}

static void WINAPI custom_free(void *pv) {
    InterlockedIncrement(&g_custom_frees);
    if (pv) LocalFree(pv);
}

static LONG WINAPI prov_open(ULONG_PTR *phProtector, LPCWSTR pszRule, DWORD dwFlags) {
    if (!phProtector || !pszRule || pszRule[0] == 0) {
        return SEC_NTE_INVALID_PARAM;
    }
    InterlockedIncrement(&g_open_calls);

    if (g_reentry_infinite_open) {
        ULONG_PTR nested = 0;
        return pOpen(&nested, pszRule, dwFlags);
    }

    if (g_invalidate_out_page != NULL) {
        void *page = g_invalidate_out_page;
        g_invalidate_out_page = NULL;
        DWORD old_prot = 0;
        if (!VirtualProtect(page, PAGE_STRIDE, PAGE_READONLY, &old_prot)) {
            return SEC_NTE_INTERNAL_ERROR;
        }
    }

    if (g_open_return_zero_handle) {
        *phProtector = 0;
        return SEC_OK;
    }

    TEST_PROV_CTX *ctx = (TEST_PROV_CTX *)LocalAlloc(LPTR, sizeof(TEST_PROV_CTX));
    if (!ctx) return (LONG)0x8009000EL;
    ctx->magic = TEST_CTX_MAGIC;
    ctx->open_flags = dwFlags;
    ctx->instance_id = (uint32_t)InterlockedIncrement(&g_next_instance);
    ctx->mask = (uint8_t)((ctx->instance_id * 37u) ^ (dwFlags & 0xFFu) ^ (pszRule[0] & 0xFFu));

    if (g_open_fail_with_partial) {
        *phProtector = (ULONG_PTR)ctx;
        return SEC_NTE_BAD_DATA;
    }

    *phProtector = (ULONG_PTR)ctx;
    return SEC_OK;
}

static LONG WINAPI prov_close(ULONG_PTR hProtector) {
    TEST_PROV_CTX *ctx = (TEST_PROV_CTX *)hProtector;
    if (!ctx || ctx->magic != TEST_CTX_MAGIC) {
        return SEC_NTE_INVALID_HANDLE;
    }
    ctx->magic = 0;
    LocalFree(ctx);
    InterlockedIncrement(&g_close_calls);
    return SEC_OK;
}

static LONG WINAPI prov_protect(
    ULONG_PTR hProtector,
    const void *pRule,
    const BYTE *pbKey,
    DWORD cbKey,
    const TEST_NCRYPT_ALLOC_PARA *pMemPara,
    HWND hWnd,
    void **ppProtectedKey,
    DWORD dwFlags
) {
    TEST_PROV_CTX *ctx = (TEST_PROV_CTX *)hProtector;
    if (!ctx || ctx->magic != TEST_CTX_MAGIC) return SEC_NTE_INVALID_HANDLE;
    if (!pRule || !pMemPara || pMemPara->cbSize != sizeof(TEST_NCRYPT_ALLOC_PARA) ||
        !pMemPara->pfnAlloc || !pMemPara->pfnFree || !ppProtectedKey) {
        return SEC_NTE_INVALID_PARAM;
    }
    if (cbKey > 0 && !pbKey) return SEC_NTE_INVALID_PARAM;

    InterlockedIncrement(&g_protect_calls);
    g_last_protect_flags = dwFlags;
    g_last_hwnd = hWnd;

    if (g_reentry_close_in_protect) {
        g_reentry_close_in_protect = 0;
        LONG before = g_close_calls;
        g_reentry_close_rc = pClose(g_reentry_handle);
        ULONG_PTR dup = 0;
        g_reentry_dup_rc = pDup(g_reentry_handle, &dup);
        g_reentry_close_calls_during_protect = g_close_calls - before;
    }

    if (g_protect_force_error) {
        *ppProtectedKey = (void *)(uintptr_t)0xDEADBEEFu;
        return SEC_NTE_BAD_DATA;
    }

    // Exercise both pfnAlloc and pfnFree from pMemPara (including default allocator).
    void *scratch = pMemPara->pfnAlloc(16);
    if (!scratch) return (LONG)0x8009000EL;
    memset(scratch, 0x33, 16);
    pMemPara->pfnFree(scratch);

    const TEST_RULE_INFO *rule = (const TEST_RULE_INFO *)pRule;
    SIZE_T total = sizeof(TEST_ENV_HEADER) + (SIZE_T)cbKey;
    BYTE *buf = (BYTE *)pMemPara->pfnAlloc(total);
    if (!buf) return (LONG)0x8009000EL;

    TEST_ENV_HEADER hdr;
    hdr.magic = TEST_ENV_MAGIC;
    hdr.instance_id = ctx->instance_id;
    hdr.rule_tag = rule->tag;
    hdr.protect_flags = dwFlags;
    hdr.cb_key = cbKey;
    hdr.checksum = 0;

    BYTE *payload = buf + sizeof(TEST_ENV_HEADER);
    for (DWORD i = 0; i < cbKey; ++i) {
        payload[i] = (BYTE)(pbKey[i] ^ ctx->mask ^ (BYTE)(i * 13u));
    }
    hdr.checksum = fnv1a_u32(payload, cbKey) ^ hdr.rule_tag ^ hdr.instance_id;
    memcpy(buf, &hdr, sizeof(hdr));
    *ppProtectedKey = buf;
    return SEC_OK;
}

static LONG WINAPI prov_unprotect(
    ULONG_PTR hProtector,
    const void *pProtectedKey,
    const TEST_NCRYPT_ALLOC_PARA *pMemPara,
    HWND hWnd,
    BYTE **ppbKey,
    DWORD *pcbKey,
    DWORD dwFlags
) {
    TEST_PROV_CTX *ctx = (TEST_PROV_CTX *)hProtector;
    if (!ctx || ctx->magic != TEST_CTX_MAGIC) return SEC_NTE_INVALID_HANDLE;
    if (!pProtectedKey || !pMemPara || pMemPara->cbSize != sizeof(TEST_NCRYPT_ALLOC_PARA) ||
        !pMemPara->pfnAlloc || !pMemPara->pfnFree || !ppbKey || !pcbKey) {
        return SEC_NTE_INVALID_PARAM;
    }

    InterlockedIncrement(&g_unprotect_calls);
    g_last_unprotect_flags = dwFlags;
    g_last_hwnd = hWnd;

    if (g_unprotect_force_error) {
        *ppbKey = (BYTE *)(uintptr_t)0xCAFEBABEu;
        *pcbKey = 999u;
        return SEC_NTE_BAD_DATA;
    }

    TEST_ENV_HEADER hdr;
    memcpy(&hdr, pProtectedKey, sizeof(hdr));
    if (hdr.magic != TEST_ENV_MAGIC || hdr.instance_id != ctx->instance_id) {
        return SEC_NTE_BAD_DATA;
    }
    const BYTE *payload = (const BYTE *)pProtectedKey + sizeof(TEST_ENV_HEADER);
    uint32_t expect = fnv1a_u32(payload, hdr.cb_key) ^ hdr.rule_tag ^ hdr.instance_id;
    if (expect != hdr.checksum) {
        return SEC_NTE_BAD_DATA;
    }

    SIZE_T alloc_len = hdr.cb_key ? (SIZE_T)hdr.cb_key : 1u;
    BYTE *plain = (BYTE *)pMemPara->pfnAlloc(alloc_len);
    if (!plain) return (LONG)0x8009000EL;
    for (DWORD i = 0; i < hdr.cb_key; ++i) {
        plain[i] = (BYTE)(payload[i] ^ ctx->mask ^ (BYTE)(i * 13u));
    }
    *ppbKey = plain;
    *pcbKey = hdr.cb_key;
    return SEC_OK;
}

static TEST_KP_FUNCTION_TABLE g_good_table = {
    1u, 0u, 0u, prov_open, prov_close, prov_protect, prov_unprotect
};
static TEST_KP_FUNCTION_TABLE g_bad_ver_table = {
    0u, 0u, 0u, prov_open, prov_close, prov_protect, prov_unprotect
};
static TEST_KP_FUNCTION_TABLE g_non_exec_table = {
    1u, 0u, 0u, prov_open, prov_close, (PFN_KP_PROTECT)(void *)g_non_exec_data, prov_unprotect
};
static TEST_KP_FUNCTION_TABLE g_cross_mod_table = {
    1u, 0u, 0u, prov_open, prov_close, NULL, prov_unprotect
};

__declspec(dllexport) LONG WINAPI GetKeyProtectionInterface(
    LPCWSTR pszProviderName,
    void **ppFunctionTable,
    DWORD dwFlags
) {
    if (!pszProviderName || !ppFunctionTable || dwFlags != 0) {
        return (LONG)0xC000000DL;
    }
    if (wcscmp(pszProviderName, L"ZeroProtect215_Good") == 0 ||
        wcscmp(pszProviderName, L"ZeroProtect215_Base") == 0) {
        *ppFunctionTable = &g_good_table;
        return SEC_OK;
    }
    if (wcscmp(pszProviderName, L"ZeroProtect215_FailIface") == 0) {
        *ppFunctionTable = NULL;
        return NT_ACCESS_DENIED;
    }
    if (wcscmp(pszProviderName, L"ZeroProtect215_NullTable") == 0) {
        *ppFunctionTable = NULL;
        return SEC_OK;
    }
    if (wcscmp(pszProviderName, L"ZeroProtect215_BadVer") == 0) {
        *ppFunctionTable = &g_bad_ver_table;
        return SEC_OK;
    }
    if (wcscmp(pszProviderName, L"ZeroProtect215_NonExec") == 0) {
        *ppFunctionTable = &g_non_exec_table;
        return SEC_OK;
    }
    if (wcscmp(pszProviderName, L"ZeroProtect215_CrossMod") == 0) {
        *ppFunctionTable = &g_cross_mod_table;
        return SEC_OK;
    }
    return NT_NOT_FOUND;
}

static LONG register_kp(
    PFN_BCryptRegisterProvider pReg,
    LPCWSTR provider,
    LPCWSTR alias,
    LPCWSTR image,
    LPCWSTR rule,
    ULONG iface_flags,
    ULONG reg_flags
) {
    LPWSTR funcs[1] = { (LPWSTR)rule };
    TEST_CRYPT_INTERFACE_REG iface;
    iface.dwInterface = KP_IFACE_ID;
    iface.dwFlags = iface_flags;
    iface.cFunctions = 1;
    iface.pad = 0;
    iface.rgpszFunctions = funcs;

    TEST_CRYPT_INTERFACE_REG *ifaces[1] = { &iface };
    TEST_CRYPT_IMAGE_REG img;
    img.pszImage = (LPWSTR)image;
    img.cInterfaces = 1;
    img.pad = 0;
    img.rgpInterfaces = ifaces;

    LPWSTR aliases[1] = { (LPWSTR)alias };
    TEST_CRYPT_PROVIDER_REG reg;
    reg.cAliases = alias ? 1u : 0u;
    reg.pad = 0;
    reg.rgpszAliases = alias ? aliases : NULL;
    reg.pUM = &img;
    reg.pKM = NULL;

    return pReg(provider, reg_flags, &reg);
}

int main(void) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    CHECK(is_port_builtin(k32));
    HMODULE b = LoadLibraryW(L"bcrypt.dll");
    HMODULE n = LoadLibraryW(L"ncrypt.dll");
    CHECK(b != NULL && n != NULL);

    PFN_BCryptRegisterProvider pReg =
        (PFN_BCryptRegisterProvider)(void *)GetProcAddress(n, "BCryptRegisterProvider");
    PFN_BCryptUnregisterProvider pUnreg =
        (PFN_BCryptUnregisterProvider)(void *)GetProcAddress(b, "BCryptUnregisterProvider");
    PFN_BCryptQueryProviderRegistration pQueryReg =
        (PFN_BCryptQueryProviderRegistration)(void *)GetProcAddress(n, "BCryptQueryProviderRegistration");
    PFN_BCryptResolveProviders pResolve =
        (PFN_BCryptResolveProviders)(void *)GetProcAddress(n, "BCryptResolveProviders");
    PFN_BCryptFreeBuffer pFreeBuf =
        (PFN_BCryptFreeBuffer)(void *)GetProcAddress(n, "BCryptFreeBuffer");
    PFN_BCryptOpenAlgorithmProvider pOpenAlg =
        (PFN_BCryptOpenAlgorithmProvider)(void *)GetProcAddress(b, "BCryptOpenAlgorithmProvider");

    pOpen = (PFN_NCryptOpenKeyProtector)(void *)GetProcAddress(n, "NCryptOpenKeyProtector");
    pClose = (PFN_NCryptCloseKeyProtector)(void *)GetProcAddress(n, "NCryptCloseKeyProtector");
    pDup = (PFN_NCryptDuplicateKeyProtectorHandle)(void *)GetProcAddress(n, "NCryptDuplicateKeyProtectorHandle");
    pProtect = (PFN_NCryptProtectKey)(void *)GetProcAddress(n, "NCryptProtectKey");
    pUnprotect = (PFN_NCryptUnprotectKey)(void *)GetProcAddress(n, "NCryptUnprotectKey");

    CHECK(pReg && pUnreg && pQueryReg && pResolve && pFreeBuf && pOpenAlg);
    CHECK(pOpen && pClose && pDup && pProtect && pUnprotect);
    CHECK(pClose(0) == SEC_NTE_INVALID_HANDLE);

    // Populate cross-module callback pointer (valid code in kernel32, NOT in our PE).
    g_cross_mod_table.pfnProtect = (PFN_KP_PROTECT)(void *)GetProcAddress(k32, "GetTickCount");
    CHECK(g_cross_mod_table.pfnProtect != NULL);

    WCHAR self_path[MAX_PATH];
    DWORD path_len = GetModuleFileNameW(NULL, self_path, MAX_PATH);
    CHECK(path_len > 0 && path_len < MAX_PATH);
    LPCWSTR self_base = wcsrchr(self_path, L'\\');
    self_base = self_base ? (self_base + 1) : self_path;

    // 1. Register genuine guest 0x10004 provider (full path + alias) and verify CNG catalog.
    CHECK(register_kp(pReg, L"ZeroProtect215_Good", L"ZP215_Alias", self_path, L"ZP215_MAIN", CRYPT_LOCAL_FLAG, 0) == SEC_OK);
    CHECK(register_kp(pReg, L"ZeroProtect215_Base", NULL, self_base, L"ZP215_BASE", 0, 0) == SEC_OK);
    // Reject CRYPT_DOMAIN flags and UNC image paths at registration time.
    CHECK(register_kp(pReg, L"ZeroProtect215_BadDom", NULL, self_path, L"ZP215_DOM", CRYPT_DOMAIN_FLAG, 0) == NT_NOT_SUPPORTED);
    CHECK(register_kp(pReg, L"ZeroProtect215_BadUnc", NULL, L"\\\\server\\share\\x.dll", L"ZP215_UNC", 0, 0) == NT_NOT_SUPPORTED);

    // Verify BCryptResolveProviders(NULL, 0, L"zp215_main", NULL, CRYPT_UM, 0, ...) resolves 0x10004.
    ULONG cb = 0;
    TEST_CRYPT_PROVIDER_REFS *refs = NULL;
    CHECK(pResolve(NULL, 0, L"zp215_main", NULL, CRYPT_UM_MODE, 0, &cb, (void **)&refs) == SEC_OK);
    CHECK(refs != NULL && refs->cProviders == 1);
    CHECK(refs->rgpProviders[0]->dwInterface == KP_IFACE_ID);
    CHECK(wcscmp(refs->rgpProviders[0]->pszFunction, L"ZP215_MAIN") == 0);
    CHECK(wcscmp(refs->rgpProviders[0]->pszProvider, L"ZeroProtect215_Good") == 0);
    CHECK(refs->rgpProviders[0]->pUM != NULL);
    CHECK(_wcsicmp(refs->rgpProviders[0]->pUM->pszImage, self_path) == 0);
    pFreeBuf(refs);

    // Verify BCryptResolveProviders with CRYPT_ALL_PROVIDERS for 0x10004.
    refs = NULL;
    CHECK(pResolve(NULL, KP_IFACE_ID, L"ZP215_MAIN", NULL, CRYPT_UM_MODE, CRYPT_ALL_PROVS_FLAG, &cb, (void **)&refs) == SEC_OK);
    CHECK(refs != NULL && refs->cProviders == 1);
    pFreeBuf(refs);

    // Verify BCryptQueryProviderRegistration via alias for 0x10004.
    void *reg_out = NULL;
    CHECK(pQueryReg(L"zp215_alias", CRYPT_UM_MODE, KP_IFACE_ID, &cb, &reg_out) == SEC_OK);
    CHECK(reg_out != NULL);
    pFreeBuf(reg_out);

    // Key-protector provider must NOT satisfy BCryptOpenAlgorithmProvider.
    void *alg = NULL;
    CHECK(pOpenAlg(&alg, L"SHA256", L"ZeroProtect215_Good", 0) == NT_NOT_FOUND);
    CHECK(alg == NULL);

    // 2. Full positive lifecycle: Open (unaligned) -> Duplicate (same handle) -> Protect/Unprotect
    //    with default allocator (NULL pMemPara) & custom allocator -> refcounted Close.
    uint8_t handle_buf[16];
    memset(handle_buf, 0xA5, sizeof(handle_buf));
    ULONG_PTR *ph_unaligned = (ULONG_PTR *)(void *)(handle_buf + 1);
    CHECK(pOpen(ph_unaligned, L"zp215_main", 0x0040u) == SEC_OK);
    CHECK(handle_buf[0] == 0xA5 && handle_buf[9] == 0xA5);
    ULONG_PTR h = 0;
    memcpy(&h, ph_unaligned, sizeof(h));
    CHECK(h != 0);
    CHECK(g_open_calls == 1);

    uint8_t dup_buf[16];
    memset(dup_buf, 0x5A, sizeof(dup_buf));
    ULONG_PTR *pdup_unaligned = (ULONG_PTR *)(void *)(dup_buf + 3);
    CHECK(pDup(h, pdup_unaligned) == SEC_OK);
    CHECK(dup_buf[2] == 0x5A && dup_buf[11] == 0x5A);
    ULONG_PTR h_dup = 0;
    memcpy(&h_dup, pdup_unaligned, sizeof(h_dup));
    CHECK(h_dup == h);

    TEST_RULE_INFO rule = { L"ZP215_MAIN", L"local-test", 0x12345678u };
    static const BYTE secret[] = "0123456789ABCDEFfedcba9876543210";
    const DWORD secret_len = 32u;
    void *protected_blob = NULL;
    CHECK(pProtect(h, &rule, secret, secret_len, NULL, (HWND)(uintptr_t)0x3141u, &protected_blob, 0x80000001u) == SEC_OK);
    CHECK(protected_blob != NULL);
    CHECK(g_last_protect_flags == 0x80000001u);
    CHECK(g_last_hwnd == (HWND)(uintptr_t)0x3141u);

    BYTE *plain = NULL;
    DWORD plain_len = 0;
    CHECK(pUnprotect(h_dup, protected_blob, NULL, (HWND)(uintptr_t)0x2718u, &plain, &plain_len, 0x0040u) == SEC_OK);
    CHECK(plain != NULL && plain_len == secret_len);
    CHECK(memcmp(plain, secret, secret_len) == 0);
    CHECK(g_last_unprotect_flags == 0x0040u);
    CHECK(g_last_hwnd == (HWND)(uintptr_t)0x2718u);

    // Tampered protected blob -> provider returns NTE_BAD_DATA and router clears outputs.
    ((BYTE *)protected_blob)[sizeof(TEST_ENV_HEADER)] ^= 0xFFu;
    BYTE *bad_plain = (BYTE *)(uintptr_t)0x1234u;
    DWORD bad_len = 77u;
    CHECK(pUnprotect(h, protected_blob, NULL, NULL, &bad_plain, &bad_len, 0) == SEC_NTE_BAD_DATA);
    CHECK(bad_plain == NULL && bad_len == 0);

    CHECK(LocalFree(plain) == NULL);
    CHECK(LocalFree(protected_blob) == NULL);

    // Custom NCryptAllocPara round-trip (verifies custom pfnAlloc & pfnFree).
    TEST_NCRYPT_ALLOC_PARA custom_para;
    custom_para.cbSize = sizeof(custom_para);
    custom_para.pad = 0;
    custom_para.pfnAlloc = custom_alloc;
    custom_para.pfnFree = custom_free;
    LONG allocs_before = g_custom_allocs;
    LONG frees_before = g_custom_frees;

    protected_blob = NULL;
    CHECK(pProtect(h, &rule, secret, secret_len, &custom_para, NULL, &protected_blob, 0) == SEC_OK);
    CHECK(protected_blob != NULL);
    CHECK(g_custom_allocs == allocs_before + 2); // scratch + envelope
    CHECK(g_custom_frees == frees_before + 1);   // scratch freed inside provider

    plain = NULL;
    plain_len = 0;
    CHECK(pUnprotect(h, protected_blob, &custom_para, NULL, &plain, &plain_len, 0) == SEC_OK);
    CHECK(plain != NULL && plain_len == secret_len);
    CHECK(memcmp(plain, secret, secret_len) == 0);
    CHECK(g_custom_allocs == allocs_before + 3);
    custom_free(plain);
    custom_free(protected_blob);

    // Unregistering provider mid-life must NOT break already-opened handle.
    CHECK(pUnreg(L"ZeroProtect215_Good") == SEC_OK);
    protected_blob = NULL;
    CHECK(pProtect(h, &rule, secret, 16, NULL, NULL, &protected_blob, 0) == SEC_OK);
    CHECK(LocalFree(protected_blob) == NULL);

    // First Close decrements refcount only; provider close does NOT run yet.
    LONG closes_before = g_close_calls;
    CHECK(pClose(h_dup) == SEC_OK);
    CHECK(g_close_calls == closes_before);
    // Handle remains usable until final Close.
    protected_blob = NULL;
    CHECK(pProtect(h, &rule, secret, 8, NULL, NULL, &protected_blob, 0) == SEC_OK);
    CHECK(LocalFree(protected_blob) == NULL);
    // Final Close calls provider CloseKeyProtector once.
    CHECK(pClose(h) == SEC_OK);
    CHECK(g_close_calls == closes_before + 1);
    CHECK(pClose(h) == SEC_NTE_INVALID_HANDLE);
    CHECK(pDup(h, &h_dup) == SEC_NTE_INVALID_HANDLE);

    // Re-register ZeroProtect215_Good for remaining tests, and also test bare basename image.
    CHECK(register_kp(pReg, L"ZeroProtect215_Good", NULL, self_path, L"ZP215_MAIN", CRYPT_LOCAL_FLAG, 0) == SEC_OK);
    ULONG_PTR h_base = 0;
    CHECK(pOpen(&h_base, L"ZP215_BASE", 0) == SEC_OK && h_base != 0);
    CHECK(pClose(h_base) == SEC_OK);
    CHECK(pUnreg(L"ZeroProtect215_Base") == SEC_OK);

    // 3. Reentrant Close during in-flight Protect defers provider close until Protect finishes.
    h = 0;
    CHECK(pOpen(&h, L"ZP215_MAIN", 0) == SEC_OK && h != 0);
    closes_before = g_close_calls;
    g_reentry_handle = h;
    g_reentry_close_in_protect = 1;
    protected_blob = NULL;
    CHECK(pProtect(h, &rule, secret, 12, NULL, NULL, &protected_blob, 0) == SEC_OK);
    CHECK(g_reentry_close_rc == SEC_OK);
    CHECK(g_reentry_dup_rc == SEC_NTE_INVALID_HANDLE);
    CHECK(g_reentry_close_calls_during_protect == 0);
    CHECK(g_close_calls == closes_before + 1);
    CHECK(pClose(h) == SEC_NTE_INVALID_HANDLE);
    CHECK(LocalFree(protected_blob) == NULL);

    // 4. Unbounded recursive Open terminates cleanly at depth limit.
    g_reentry_infinite_open = 1;
    h = (ULONG_PTR)0x7777u;
    CHECK(pOpen(&h, L"ZP215_MAIN", 0) == SEC_NTE_INTERNAL_ERROR);
    CHECK(h == 0);
    g_reentry_infinite_open = 0;

    // 5. Output page invalidation mid-call rolls back provider handle cleanly.
    uint8_t *pages = (uint8_t *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    uint8_t *second = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(second, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    closes_before = g_close_calls;
    g_invalidate_out_page = pages;
    CHECK(pOpen((ULONG_PTR *)(void *)pages, L"ZP215_MAIN", 0) == SEC_NTE_INVALID_PARAM);
    CHECK(g_close_calls == closes_before + 1);

    // Guard-page (NOACCESS & READONLY) pointer checks.
    CHECK(pOpen((ULONG_PTR *)(void *)second, L"ZP215_MAIN", 0) == SEC_NTE_INVALID_PARAM);
    CHECK(pOpen((ULONG_PTR *)(void *)pages, L"ZP215_MAIN", 0) == SEC_NTE_INVALID_PARAM); // still READONLY
    CHECK(pOpen(&h, (LPCWSTR)(const void *)second, 0) == SEC_NTE_INVALID_PARAM);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // 6. Negative Open & provider-table validation checks.
    h = (ULONG_PTR)0xBEEFu;
    CHECK(pOpen(NULL, L"ZP215_MAIN", 0) == SEC_NTE_INVALID_PARAM);
    CHECK(pOpen(&h, NULL, 0) == SEC_NTE_INVALID_PARAM);
    CHECK(h == (ULONG_PTR)0xBEEFu);
    CHECK(pOpen(&h, L"", 0) == SEC_NTE_INVALID_PARAM);

    WCHAR overlap_buf[16];
    wcscpy(overlap_buf, L"ZP215_MAIN");
    CHECK(pOpen((ULONG_PTR *)(void *)overlap_buf, overlap_buf, 0) == SEC_NTE_INVALID_PARAM);

    h = (ULONG_PTR)0xBEEFu;
    CHECK(pOpen(&h, L"ZP215_NONEXISTENT", 0) == NT_NOT_FOUND);
    CHECK(h == 0);

    // Built-in SHA256 resolves non-0x10004 -> STATUS_INVALID_HANDLE.
    h = (ULONG_PTR)0xBEEFu;
    CHECK(pOpen(&h, L"SHA256", 0) == NT_INVALID_HANDLE);
    CHECK(h == 0);

    // Unloaded DLL, builtin DLL, interface error, NULL table, version 0, non-exec & cross-module slots.
    CHECK(register_kp(pReg, L"ZeroProtect215_MissingDll", NULL, L"C:\\no_such_kp_215.dll", L"ZP215_MISS", 0, 0) == SEC_OK);
    CHECK(register_kp(pReg, L"ZeroProtect215_Builtin", NULL, L"kernel32.dll", L"ZP215_BUILTIN", 0, 0) == SEC_OK);
    CHECK(register_kp(pReg, L"ZeroProtect215_FailIface", NULL, self_path, L"ZP215_FAILIF", 0, 0) == SEC_OK);
    CHECK(register_kp(pReg, L"ZeroProtect215_NullTable", NULL, self_path, L"ZP215_NULLT", 0, 0) == SEC_OK);
    CHECK(register_kp(pReg, L"ZeroProtect215_BadVer", NULL, self_path, L"ZP215_BADVER", 0, 0) == SEC_OK);
    CHECK(register_kp(pReg, L"ZeroProtect215_NonExec", NULL, self_path, L"ZP215_NOEXEC", 0, 0) == SEC_OK);
    CHECK(register_kp(pReg, L"ZeroProtect215_CrossMod", NULL, self_path, L"ZP215_XMOD", 0, 0) == SEC_OK);

    CHECK(pOpen(&h, L"ZP215_MISS", 0) == NT_DLL_NOT_FOUND && h == 0);
    CHECK(pOpen(&h, L"ZP215_BUILTIN", 0) == NT_ENTRYPOINT_NOT_FOUND && h == 0);
    CHECK(pOpen(&h, L"ZP215_FAILIF", 0) == NT_ACCESS_DENIED && h == 0);
    CHECK(pOpen(&h, L"ZP215_NULLT", 0) == SEC_NTE_BAD_PROVIDER && h == 0);
    CHECK(pOpen(&h, L"ZP215_BADVER", 0) == NT_NOT_SUPPORTED && h == 0);
    CHECK(pOpen(&h, L"ZP215_NOEXEC", 0) == SEC_NTE_BAD_PROVIDER && h == 0);
    CHECK(pOpen(&h, L"ZP215_XMOD", 0) == SEC_NTE_BAD_PROVIDER && h == 0);

    // Partial provider handle written before Open returns error must be closed cleanly.
    closes_before = g_close_calls;
    g_open_fail_with_partial = 1;
    CHECK(pOpen(&h, L"ZP215_MAIN", 0) == SEC_NTE_BAD_DATA && h == 0);
    g_open_fail_with_partial = 0;
    CHECK(g_close_calls == closes_before + 1);

    // Open returning 0 with NULL provider handle: Protect/Unprotect reject, Close succeeds without pfnClose.
    closes_before = g_close_calls;
    g_open_return_zero_handle = 1;
    CHECK(pOpen(&h, L"ZP215_MAIN", 0) == SEC_OK && h != 0);
    g_open_return_zero_handle = 0;
    CHECK(pProtect(h, &rule, secret, 8, NULL, NULL, &protected_blob, 0) == SEC_NTE_INVALID_HANDLE);
    CHECK(pUnprotect(h, &rule, NULL, NULL, &plain, &plain_len, 0) == SEC_NTE_INVALID_HANDLE);
    CHECK(pClose(h) == SEC_OK);
    CHECK(g_close_calls == closes_before);

    // 7. Forged handles (including Win11-shaped 0x48 struct) rejected everywhere.
    ULONG_PTR forged[10];
    memset(forged, 0, sizeof(forged));
    forged[0] = 0x48u;
    forged[7] = 0x9999u;
    ULONG_PTR bad_handles[3] = { 0u, 0x1234u, (ULONG_PTR)(void *)forged };
    for (int i = 0; i < 3; ++i) {
        CHECK(pClose(bad_handles[i]) == SEC_NTE_INVALID_HANDLE);
        CHECK(pDup(bad_handles[i], &h_dup) == SEC_NTE_INVALID_HANDLE);
        CHECK(pProtect(bad_handles[i], &rule, secret, 8, NULL, NULL, &protected_blob, 0) == SEC_NTE_INVALID_HANDLE);
        CHECK(pUnprotect(bad_handles[i], &rule, NULL, NULL, &plain, &plain_len, 0) == SEC_NTE_INVALID_HANDLE);
    }

    // 8. Invalid Protect/Unprotect parameters & output clearing on provider errors.
    CHECK(pOpen(&h, L"ZP215_MAIN", 0) == SEC_OK && h != 0);
    CHECK(pDup(h, NULL) == SEC_NTE_INVALID_PARAM);
    CHECK(pProtect(h, &rule, secret, 8, NULL, NULL, NULL, 0) == SEC_NTE_INVALID_PARAM);
    CHECK(pProtect(h, NULL, secret, 8, NULL, NULL, &protected_blob, 0) == SEC_NTE_INVALID_PARAM);
    CHECK(pProtect(h, &rule, NULL, 8, NULL, NULL, &protected_blob, 0) == SEC_NTE_INVALID_PARAM);

    TEST_NCRYPT_ALLOC_PARA bad_para = { 8u, 0u, custom_alloc, custom_free };
    CHECK(pProtect(h, &rule, secret, 8, &bad_para, NULL, &protected_blob, 0) == SEC_NTE_INVALID_PARAM);
    bad_para.cbSize = sizeof(bad_para);
    bad_para.pfnAlloc = (PFN_TEST_ALLOC)(void *)g_non_exec_data;
    CHECK(pProtect(h, &rule, secret, 8, &bad_para, NULL, &protected_blob, 0) == SEC_NTE_INVALID_PARAM);

    CHECK(pUnprotect(h, &rule, NULL, NULL, NULL, &plain_len, 0) == SEC_NTE_INVALID_PARAM);
    CHECK(pUnprotect(h, &rule, NULL, NULL, &plain, NULL, 0) == SEC_NTE_INVALID_PARAM);
    CHECK(pUnprotect(h, NULL, NULL, NULL, &plain, &plain_len, 0) == SEC_NTE_INVALID_PARAM);
    // Overlapping ppbKey and pcbKey rejected.
    uint8_t ov[16];
    CHECK(pUnprotect(h, &rule, NULL, NULL, (BYTE **)(void *)ov, (DWORD *)(void *)(ov + 4), 0) == SEC_NTE_INVALID_PARAM);

    g_protect_force_error = 1;
    protected_blob = (void *)(uintptr_t)0x5555u;
    CHECK(pProtect(h, &rule, secret, 8, NULL, NULL, &protected_blob, 0) == SEC_NTE_BAD_DATA);
    CHECK(protected_blob == NULL);
    g_protect_force_error = 0;

    g_unprotect_force_error = 1;
    plain = (BYTE *)(uintptr_t)0x6666u;
    plain_len = 55u;
    CHECK(pUnprotect(h, &rule, NULL, NULL, &plain, &plain_len, 0) == SEC_NTE_BAD_DATA);
    CHECK(plain == NULL && plain_len == 0);
    g_unprotect_force_error = 0;

    CHECK(pClose(h) == SEC_OK);
    CHECK(g_protect_calls >= 6);
    CHECK(g_unprotect_calls >= 4);

    // Clean up all test registrations.
    CHECK(pUnreg(L"ZeroProtect215_Good") == SEC_OK);
    CHECK(pUnreg(L"ZeroProtect215_MissingDll") == SEC_OK);
    CHECK(pUnreg(L"ZeroProtect215_Builtin") == SEC_OK);
    CHECK(pUnreg(L"ZeroProtect215_FailIface") == SEC_OK);
    CHECK(pUnreg(L"ZeroProtect215_NullTable") == SEC_OK);
    CHECK(pUnreg(L"ZeroProtect215_BadVer") == SEC_OK);
    CHECK(pUnreg(L"ZeroProtect215_NonExec") == SEC_OK);
    CHECK(pUnreg(L"ZeroProtect215_CrossMod") == SEC_OK);

    puts("PASS zero_protect215");
    return 0;
}
