// Dynamic Win64 guest test for verified guest-local combase.dll COM Application
// Verifier thread-state exports replacing Wine 12 stubs in db/wine12_exports.tsv:
//   - CoVrfGetThreadState     (Win7 ole32 #2 0x10f190; Win10 #267 0x178360; Win11 22621 #355 0x1fe5d0; 26100 #356 0x1c4940)
//   - CoVrfCheckThreadState   (Win7 ole32 #1 0x0ce770; Win10 #266 0x177eb0; Win11 22621 #354 0x1fdf10; 26100 #355 0x1c4340)
//   - CoVrfReleaseThreadState (Win7 ole32 #3 0x07d0d0; Win10 #268 0x178490; Win11 22621 #356 0x1fe6f0; 26100 #357 0x1c4a50)
//
// Exercises the full retail activation gate (PEB->NtGlobalFlag & 0x100, a real
// guest-loaded Win64 PE32+ verifier.dll exporting VerifierQueryRuntimeFlags and
// VerifierStopMessage, and IFEO ComVerifyThreadState), live CoInitializeEx /
// OleInitialize / CLSID_ObjectContext + IGetContextId + CoPushServiceDomain /
// CoPopServiceDomain / CleanupTlsOleState state transitions, exact
// 0x10000400/403/404/405 verifier stops, parameter/unaligned/read-only
// validation, worker-thread isolation, private ProcessView ownership, staged
// callback outputs, OutputSpan revalidation across callbacks, invalid state
// rejection when enabled, recursion guards, and live module identity across
// mid-callback FreeLibrary.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define G_S_OK                          ((HRESULT)0x00000000L)
#define G_S_FALSE                       ((HRESULT)0x00000001L)
#define G_E_POINTER                     ((HRESULT)0x80004003L)
#define G_E_UNEXPECTED                  ((HRESULT)0x8000FFFFL)
#define G_E_INVALIDARG                  ((HRESULT)0x80070057L)

#define G_COINIT_MTA                    0x0u
#define G_COINIT_STA                    0x2u
#define G_CLSCTX_INPROC_SERVER          0x1u

#define G_FLG_APPLICATION_VERIFIER      0x00000100u
#define G_RTL_VRF_FLG_COM_CHECKS        0x00000100u
#define G_PEB_OFF_NT_GLOBAL_FLAG        0xBCu
#define G_TEB_OFF_PEB                   0x60u
#define G_TEB_OFF_RESERVED_FOR_OLE      0x1758u

#define G_STOP_OLE32_UNLOADED           0x10000400ULL
#define G_STOP_COINIT_MISMATCH          0x10000403ULL
#define G_STOP_OLEINIT_MISMATCH         0x10000404ULL
#define G_STOP_SERVICE_DOMAIN_MISMATCH  0x10000405ULL

#define G_HKEY_LOCAL_MACHINE            ((HKEY)(ULONG_PTR)0x80000002ULL)
#define G_KEY_WRITE                     0x00020006u
#define G_REG_SZ                        1u
#define G_REG_DWORD                     4u

typedef HRESULT (WINAPI *fn_CoVrfGetThreadState)(void **);
typedef HRESULT (WINAPI *fn_CoVrfCheckThreadState)(void *);
typedef void    (WINAPI *fn_CoVrfReleaseThreadState)(void *);
typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_OleInitialize)(void *);
typedef void    (WINAPI *fn_OleUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoCreateInstance)(const GUID *, void *, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *fn_CoPushServiceDomain)(void *);
typedef HRESULT (WINAPI *fn_CoPopServiceDomain)(void **);
typedef void    (WINAPI *fn_CleanupTlsOleState)(void *);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, DWORD, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *fn_AddRef)(void *);
typedef ULONG   (WINAPI *fn_Release)(void *);
typedef HRESULT (WINAPI *fn_Freeze)(void *);
typedef HRESULT (WINAPI *fn_GetContextId)(void *, GUID *);

typedef struct ObjContextVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    void      *SetProperty;
    void      *RemoveProperty;
    void      *GetProperty;
    void      *EnumContextProps;
    fn_Freeze  Freeze;
} ObjContextVtbl;

typedef struct GetContextIdVtbl {
    fn_QI           QueryInterface;
    fn_AddRef       AddRef;
    fn_Release      Release;
    fn_GetContextId GetContextId;
} GetContextIdVtbl;

typedef struct ThreadStateBlock {
    uint32_t c_com_inits;
    uint32_t c_ole_inits;
    GUID     context_id;
    uint64_t context_stack;
} ThreadStateBlock;
_Static_assert(sizeof(ThreadStateBlock) == 0x20, "ThreadStateBlock size");
_Static_assert(offsetof(ThreadStateBlock, c_com_inits) == 0x00, "c_com_inits offset");
_Static_assert(offsetof(ThreadStateBlock, c_ole_inits) == 0x04, "c_ole_inits offset");
_Static_assert(offsetof(ThreadStateBlock, context_id) == 0x08, "context_id offset");
_Static_assert(offsetof(ThreadStateBlock, context_stack) == 0x18, "context_stack offset");

typedef struct VerifierStopRecord {
    uint64_t code;
    uint64_t message;
    uint64_t p1;
    uint64_t d1;
    uint64_t p2;
    uint64_t d2;
    uint64_t p3;
    uint64_t d3;
    uint64_t p4;
    uint64_t d4;
} VerifierStopRecord;

typedef struct VerifierControl {
    uint32_t           query_status;
    uint32_t           verifying;
    uint32_t           runtime_flags;
    uint32_t           query_calls;
    uint32_t           stop_calls;
    uint32_t           _pad;
    VerifierStopRecord last;
    uint64_t           query_hook;
    uint64_t           stop_hook;
} VerifierControl;

_Static_assert(offsetof(VerifierControl, query_status) == 0x00, "query_status");
_Static_assert(offsetof(VerifierControl, verifying) == 0x04, "verifying");
_Static_assert(offsetof(VerifierControl, runtime_flags) == 0x08, "runtime_flags");
_Static_assert(offsetof(VerifierControl, query_calls) == 0x0C, "query_calls");
_Static_assert(offsetof(VerifierControl, stop_calls) == 0x10, "stop_calls");
_Static_assert(offsetof(VerifierControl, last) == 0x18, "last");
_Static_assert(offsetof(VerifierControl, last.code) == 0x18, "last.code");
_Static_assert(offsetof(VerifierControl, last.message) == 0x20, "last.message");
_Static_assert(offsetof(VerifierControl, last.p1) == 0x28, "last.p1");
_Static_assert(offsetof(VerifierControl, last.d1) == 0x30, "last.d1");
_Static_assert(offsetof(VerifierControl, last.p2) == 0x38, "last.p2");
_Static_assert(offsetof(VerifierControl, last.d2) == 0x40, "last.d2");
_Static_assert(offsetof(VerifierControl, last.p3) == 0x48, "last.p3");
_Static_assert(offsetof(VerifierControl, last.d3) == 0x50, "last.d3");
_Static_assert(offsetof(VerifierControl, last.p4) == 0x58, "last.p4");
_Static_assert(offsetof(VerifierControl, last.d4) == 0x60, "last.d4");
_Static_assert(offsetof(VerifierControl, query_hook) == 0x68, "query_hook");
_Static_assert(offsetof(VerifierControl, stop_hook) == 0x70, "stop_hook");

static const GUID G_CLSID_OBJECT_CONTEXT = {
    0x00000335u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IOBJ_CONTEXT = {
    0x000001C6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IGET_CONTEXT_ID = {
    0x000001DDu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IUNKNOWN = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_GUID_NULL = {
    0x00000000u, 0x0000u, 0x0000u, {0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00}
};

static VerifierControl g_ctrl;

typedef struct HookContext {
    fn_CoVrfGetThreadState     pGet;
    fn_CoVrfCheckThreadState   pCheck;
    fn_CoVrfReleaseThreadState pRelease;
    HMODULE                    h_verifier;
    void                      *target_ptr;
    void                      *aba_reused;
    void                      *live_state;
    SIZE_T                     observed_query_size;
    int                        observed_query_free_rejected;
    int                        observed_query_layout_ok;
    int                        action_ok;
    HRESULT                    nested_get_hr;
    HRESULT                    nested_check_hr;
    int                        nested_out_is_null;
    uint64_t                   observed_stop_code;
} HookContext;

static HookContext g_hook;

static void WINAPI hook_inspect_staged_query(uint32_t *p_verifying, uint32_t *p_flags) {
    g_ctrl.query_hook = 0;
    HANDLE heap = GetProcessHeap();
    g_hook.observed_query_layout_ok =
        (p_verifying != NULL && p_flags != NULL &&
         (uintptr_t)p_flags == (uintptr_t)p_verifying + sizeof(uint32_t));
    g_hook.observed_query_size = HeapSize(heap, 0, p_verifying);
    g_hook.observed_query_free_rejected = (HeapFree(heap, 0, p_verifying) == FALSE);
}

static void WINAPI hook_heap_free_aba_ppv(uint32_t *p_verifying, uint32_t *p_flags) {
    (void)p_verifying;
    (void)p_flags;
    g_ctrl.query_hook = 0;
    HANDLE heap = GetProcessHeap();
    g_hook.action_ok = (HeapFree(heap, 0, g_hook.target_ptr) != FALSE);
    void *reused = HeapAlloc(heap, HEAP_ZERO_MEMORY, sizeof(void *));
    if (reused != NULL) {
        uint64_t sentinel = 0x55AA55AA55AA55AAULL;
        memcpy(reused, &sentinel, sizeof(sentinel));
    }
    g_hook.aba_reused = reused;
}

static void WINAPI hook_protect_ro_ppv(uint32_t *p_verifying, uint32_t *p_flags) {
    (void)p_verifying;
    (void)p_flags;
    g_ctrl.query_hook = 0;
    DWORD old_prot = 0;
    g_hook.action_ok = (VirtualProtect(g_hook.target_ptr, 4096, PAGE_READONLY, &old_prot) != FALSE);
}

static void WINAPI hook_vfree_ppv(uint32_t *p_verifying, uint32_t *p_flags) {
    (void)p_verifying;
    (void)p_flags;
    g_ctrl.query_hook = 0;
    g_hook.action_ok = (VirtualFree(g_hook.target_ptr, 0, MEM_RELEASE) != FALSE);
}

static void WINAPI hook_query_recurse(uint32_t *p_verifying, uint32_t *p_flags) {
    (void)p_verifying;
    (void)p_flags;
    g_ctrl.query_hook = 0;
    void *inner = (void *)(uintptr_t)0xDEADULL;
    g_hook.nested_get_hr = g_hook.pGet(&inner);
    g_hook.nested_check_hr = g_hook.pCheck(g_hook.live_state);
    g_hook.nested_out_is_null = (inner == NULL);
}

static void WINAPI hook_stop_recurse(uint64_t code) {
    g_ctrl.stop_hook = 0;
    g_hook.observed_stop_code = code;
    void *inner = (void *)(uintptr_t)0xBEEFULL;
    g_hook.nested_get_hr = g_hook.pGet(&inner);
    g_hook.nested_check_hr = g_hook.pCheck(g_hook.live_state);
    g_hook.nested_out_is_null = (inner == NULL);
}

static void WINAPI hook_query_release_state(uint32_t *p_verifying, uint32_t *p_flags) {
    (void)p_verifying;
    (void)p_flags;
    g_ctrl.query_hook = 0;
    g_hook.pRelease(g_hook.live_state);
}

static void WINAPI hook_query_unload_verifier(uint32_t *p_verifying, uint32_t *p_flags) {
    (void)p_verifying;
    (void)p_flags;
    g_ctrl.query_hook = 0;
    g_hook.action_ok = (FreeLibrary(g_hook.h_verifier) != FALSE);
}

static void WINAPI hook_stop_unload_verifier(uint64_t code) {
    g_ctrl.stop_hook = 0;
    g_hook.observed_stop_code = code;
    g_hook.action_ok = (FreeLibrary(g_hook.h_verifier) != FALSE);
}

static void put_u16(BYTE *p, uint16_t v) { memcpy(p, &v, 2); }
static void put_u32(BYTE *p, uint32_t v) { memcpy(p, &v, 4); }
static void put_u64(BYTE *p, uint64_t v) { memcpy(p, &v, 8); }

static BYTE *guest_peb(void) {
    BYTE *peb = NULL;
    memcpy(&peb, (const BYTE *)NtCurrentTeb() + G_TEB_OFF_PEB, sizeof(peb));
    return peb;
}

static uint32_t read_nt_global_flag(void) {
    uint32_t v = 0;
    memcpy(&v, guest_peb() + G_PEB_OFF_NT_GLOBAL_FLAG, sizeof(v));
    return v;
}

static void write_nt_global_flag(uint32_t v) {
    memcpy(guest_peb() + G_PEB_OFF_NT_GLOBAL_FLAG, &v, sizeof(v));
}

static uint64_t read_reserved_for_ole(void) {
    uint64_t v = 0;
    memcpy(&v, (const BYTE *)NtCurrentTeb() + G_TEB_OFF_RESERVED_FOR_OLE, sizeof(v));
    return v;
}

static size_t append_wstr(WCHAR *dst, size_t cap, size_t pos, const WCHAR *src) {
    while (*src && pos + 1 < cap) {
        dst[pos++] = *src++;
    }
    if (cap > 0) {
        dst[pos] = 0;
    }
    return pos;
}

static size_t append_hex32(WCHAR *dst, size_t cap, size_t pos, uint32_t v) {
    static const WCHAR hex[16] = {
        L'0', L'1', L'2', L'3', L'4', L'5', L'6', L'7',
        L'8', L'9', L'a', L'b', L'c', L'd', L'e', L'f'
    };
    for (int shift = 28; shift >= 0 && pos + 1 < cap; shift -= 4) {
        dst[pos++] = hex[(v >> shift) & 0xFu];
    }
    if (cap > 0) {
        dst[pos] = 0;
    }
    return pos;
}

// Build a minimal, relocatable Win64 PE32+ verifier.dll (0x600 bytes on disk,
// 0x3000 mapped: .text @0x1000, .rdata @0x2000) exporting:
//   - VerifierQueryRuntimeFlags @ RVA 0x1020
//   - VerifierStopMessage       @ RVA 0x1060
// RIP-relative AMD64 code reading &g_ctrl from .rdata @ RVA 0x20C0, with
// optional C callback hooks at ctrl->query_hook (+0x68) and ctrl->stop_hook (+0x70).
static void build_guest_verifier_dll(BYTE img[0x600], VerifierControl *ctrl) {
    memset(img, 0, 0x600);
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // IMAGE_FILE_MACHINE_AMD64
    put_u16(img + 0x86, 2u);      // .text + .rdata
    put_u16(img + 0x94, 240u);    // SizeOfOptionalHeader
    put_u16(img + 0x96, 0x2022u); // DLL | LARGE_ADDRESS_AWARE | EXECUTABLE_IMAGE

    const size_t opt = 0x98;
    put_u16(img + opt + 0x00, 0x020Bu); // PE32+
    img[opt + 0x02] = 14;
    put_u32(img + opt + 0x04, 0x200u);  // SizeOfCode
    put_u32(img + opt + 0x08, 0x200u);  // SizeOfInitializedData
    put_u32(img + opt + 0x10, 0x1000u); // AddressOfEntryPoint (DllMain)
    put_u32(img + opt + 0x14, 0x1000u); // BaseOfCode
    put_u64(img + opt + 0x18, 0x180000000ULL);
    put_u32(img + opt + 0x20, 0x1000u); // SectionAlignment
    put_u32(img + opt + 0x24, 0x200u);  // FileAlignment
    put_u16(img + opt + 0x28, 6u);
    put_u16(img + opt + 0x30, 6u);
    put_u32(img + opt + 0x38, 0x3000u); // SizeOfImage
    put_u32(img + opt + 0x3C, 0x200u);  // SizeOfHeaders
    put_u16(img + opt + 0x44, 3u);      // Subsystem = CUI
    put_u16(img + opt + 0x46, 0x0040u); // DYNAMIC_BASE
    put_u64(img + opt + 0x48, 0x100000ULL);
    put_u64(img + opt + 0x50, 0x1000ULL);
    put_u64(img + opt + 0x58, 0x100000ULL);
    put_u64(img + opt + 0x60, 0x1000ULL);
    put_u32(img + opt + 0x6C, 16u);
    put_u32(img + opt + 0x70, 0x2000u); // Export Directory RVA
    put_u32(img + opt + 0x74, 0xB0u);   // Export Directory Size

    // [0] .text @ RVA 0x1000, raw 0x200
    size_t sh = opt + 240u;
    memcpy(img + sh, ".text", 5);
    put_u32(img + sh + 8,  0x200u);
    put_u32(img + sh + 12, 0x1000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x200u);
    put_u32(img + sh + 36, 0x60000020u);

    // [1] .rdata @ RVA 0x2000, raw 0x400
    sh += 40u;
    memcpy(img + sh, ".rdata", 6);
    put_u32(img + sh + 8,  0x200u);
    put_u32(img + sh + 12, 0x2000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x400u);
    put_u32(img + sh + 36, 0x40000040u);

    memset(img + 0x200, 0xCC, 0x200);

    // RVA 0x1000: DllMain -> mov eax, 1; ret
    static const BYTE code_dllmain[] = { 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3 };
    memcpy(img + 0x200, code_dllmain, sizeof(code_dllmain));

    // RVA 0x1020..0x105F (63 bytes): VerifierQueryRuntimeFlags(rcx=pVerifying, rdx=pFlags)
    static const BYTE code_query[] = {
        0x48, 0x83, 0xEC, 0x28,                   // sub rsp, 0x28
        0x4C, 0x8B, 0x15, 0x95, 0x10, 0x00, 0x00, // mov r10, [rip + 0x1095] -> RVA 0x20C0
        0x41, 0xFF, 0x42, 0x0C,                   // inc dword ptr [r10 + 0x0C]
        0x48, 0x85, 0xC9,                         // test rcx, rcx
        0x74, 0x06,                               // je +6
        0x41, 0x8B, 0x42, 0x04,                   // mov eax, [r10 + 0x04]
        0x89, 0x01,                               // mov [rcx], eax
        0x48, 0x85, 0xD2,                         // test rdx, rdx
        0x74, 0x06,                               // je +6
        0x41, 0x8B, 0x42, 0x08,                   // mov eax, [r10 + 0x08]
        0x89, 0x02,                               // mov [rdx], eax
        0x49, 0x8B, 0x42, 0x68,                   // mov rax, [r10 + 0x68] (query_hook)
        0x48, 0x85, 0xC0,                         // test rax, rax
        0x74, 0x09,                               // je +9
        0xFF, 0xD0,                               // call rax (rcx=pVerifying, rdx=pFlags)
        0x4C, 0x8B, 0x15, 0x69, 0x10, 0x00, 0x00, // mov r10, [rip + 0x1069] -> RVA 0x20C0
        0x41, 0x8B, 0x02,                         // mov eax, [r10]
        0x48, 0x83, 0xC4, 0x28,                   // add rsp, 0x28
        0xC3,                                     // ret
    };
    _Static_assert(sizeof(code_query) <= 0x40, "code_query overlaps code_stop");
    memcpy(img + 0x220, code_query, sizeof(code_query));

    // RVA 0x1060..0x10C5 (101 bytes): VerifierStopMessage(10 Win64 args -> record into ctrl->last, optional stop_hook(code))
    static const BYTE code_stop[] = {
        0x4C, 0x8B, 0x15, 0x59, 0x10, 0x00, 0x00, // mov r10, [rip + 0x1059] -> RVA 0x20C0
        0x41, 0xFF, 0x42, 0x10,                   // inc dword ptr [r10 + 0x10]
        0x49, 0x89, 0x4A, 0x18,                   // mov [r10 + 0x18], rcx
        0x49, 0x89, 0x52, 0x20,                   // mov [r10 + 0x20], rdx
        0x4D, 0x89, 0x42, 0x28,                   // mov [r10 + 0x28], r8
        0x4D, 0x89, 0x4A, 0x30,                   // mov [r10 + 0x30], r9
        0x48, 0x8B, 0x44, 0x24, 0x28,             // mov rax, [rsp + 0x28]
        0x49, 0x89, 0x42, 0x38,                   // mov [r10 + 0x38], rax
        0x48, 0x8B, 0x44, 0x24, 0x30,             // mov rax, [rsp + 0x30]
        0x49, 0x89, 0x42, 0x40,                   // mov [r10 + 0x40], rax
        0x48, 0x8B, 0x44, 0x24, 0x38,             // mov rax, [rsp + 0x38]
        0x49, 0x89, 0x42, 0x48,                   // mov [r10 + 0x48], rax
        0x48, 0x8B, 0x44, 0x24, 0x40,             // mov rax, [rsp + 0x40]
        0x49, 0x89, 0x42, 0x50,                   // mov [r10 + 0x50], rax
        0x48, 0x8B, 0x44, 0x24, 0x48,             // mov rax, [rsp + 0x48]
        0x49, 0x89, 0x42, 0x58,                   // mov [r10 + 0x58], rax
        0x48, 0x8B, 0x44, 0x24, 0x50,             // mov rax, [rsp + 0x50]
        0x49, 0x89, 0x42, 0x60,                   // mov [r10 + 0x60], rax
        0x49, 0x8B, 0x42, 0x70,                   // mov rax, [r10 + 0x70] (stop_hook)
        0x48, 0x85, 0xC0,                         // test rax, rax
        0x74, 0x0A,                               // je +10 -> ret
        0x48, 0x83, 0xEC, 0x28,                   // sub rsp, 0x28
        0xFF, 0xD0,                               // call rax (rcx=code)
        0x48, 0x83, 0xC4, 0x28,                   // add rsp, 0x28
        0xC3,                                     // ret
    };
    _Static_assert(sizeof(code_stop) <= 0x1A0, "code_stop exceeds .text");
    memcpy(img + 0x260, code_stop, sizeof(code_stop));

    // Export Directory at file 0x400 (RVA 0x2000), strictly alphabetical names.
    put_u32(img + 0x400 + 12, 0x2060u); // Name -> "verifier.dll"
    put_u32(img + 0x400 + 16, 1u);      // Base
    put_u32(img + 0x400 + 20, 2u);      // NumberOfFunctions
    put_u32(img + 0x400 + 24, 2u);      // NumberOfNames
    put_u32(img + 0x400 + 28, 0x2030u); // AddressOfFunctions
    put_u32(img + 0x400 + 32, 0x2040u); // AddressOfNames
    put_u32(img + 0x400 + 36, 0x2050u); // AddressOfNameOrdinals

    put_u32(img + 0x430, 0x1020u); // VerifierQueryRuntimeFlags
    put_u32(img + 0x434, 0x1060u); // VerifierStopMessage
    put_u32(img + 0x440, 0x2070u);
    put_u32(img + 0x444, 0x2090u);
    put_u16(img + 0x450, 0u);
    put_u16(img + 0x452, 1u);

    memcpy(img + 0x460, "verifier.dll", 13);
    memcpy(img + 0x470, "VerifierQueryRuntimeFlags", 26);
    memcpy(img + 0x490, "VerifierStopMessage", 20);
    put_u64(img + 0x4C0, (uint64_t)(uintptr_t)ctrl);
}

static int set_ifeo_value(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW  pSet,
    fn_RegCloseKey     pClose,
    const WCHAR       *ifeo_path,
    DWORD              type,
    const void        *data,
    DWORD              cb
) {
    HKEY h = NULL;
    if (pCreate(G_HKEY_LOCAL_MACHINE, ifeo_path, 0, NULL, 0, G_KEY_WRITE, NULL, &h, NULL) != 0 || h == NULL) {
        return 0;
    }
    LONG rc = pSet(h, L"ComVerifyThreadState", 0, type, (const BYTE *)data, cb);
    pClose(h);
    return rc == 0;
}

static void *create_frozen_context(fn_CoCreateInstance pCreate) {
    void *ctx = NULL;
    if (pCreate(&G_CLSID_OBJECT_CONTEXT, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IOBJ_CONTEXT, &ctx) != G_S_OK || ctx == NULL) {
        return NULL;
    }
    const ObjContextVtbl *vt = *(const ObjContextVtbl *const *)ctx;
    if (vt->Freeze(ctx) != G_S_OK) {
        vt->Release(ctx);
        return NULL;
    }
    return ctx;
}

static int query_context_guid(void *ctx, GUID *out_id) {
    void *get_id = NULL;
    const ObjContextVtbl *vt = *(const ObjContextVtbl *const *)ctx;
    if (vt->QueryInterface(ctx, &G_IID_IGET_CONTEXT_ID, &get_id) != G_S_OK || get_id == NULL) {
        return 0;
    }
    const GetContextIdVtbl *id_vt = *(const GetContextIdVtbl *const *)get_id;
    HRESULT hr = id_vt->GetContextId(get_id, out_id);
    id_vt->Release(get_id);
    return hr == G_S_OK;
}

typedef struct WorkerArgs {
    fn_CoInitializeEx          pCoInitializeEx;
    fn_CoUninitialize          pCoUninitialize;
    fn_CoCreateInstance        pCoCreateInstance;
    fn_CoVrfGetThreadState     pGet;
    fn_CoVrfCheckThreadState   pCheck;
    fn_CoVrfReleaseThreadState pRelease;
    fn_CleanupTlsOleState      pCleanupTls;
    int                        ok;
} WorkerArgs;

static DWORD WINAPI worker_proc(LPVOID param) {
    WorkerArgs *a = (WorkerArgs *)param;
    a->ok = 0;
    if (a->pCoInitializeEx(NULL, G_COINIT_MTA) != G_S_OK) {
        return 1;
    }
    void *st = NULL;
    if (a->pGet(&st) != G_S_OK || st == NULL) {
        a->pCoUninitialize();
        return 2;
    }
    void *unk = NULL;
    if (a->pCoCreateInstance(&G_CLSID_OBJECT_CONTEXT, NULL, G_CLSCTX_INPROC_SERVER, &G_IID_IUNKNOWN, &unk) != G_S_OK || unk == NULL) {
        a->pRelease(st);
        a->pCoUninitialize();
        return 3;
    }
    const ObjContextVtbl *vt = *(const ObjContextVtbl *const *)unk;
    vt->Release(unk);

    if (a->pCheck(st) != G_S_OK) {
        a->pRelease(st);
        a->pCoUninitialize();
        return 4;
    }
    a->pRelease(st);
    a->pCoUninitialize();
    a->pCleanupTls(NULL);
    a->ok = 1;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && combase != NULL && ole32 != NULL && advapi != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(combase) && is_port_builtin(ole32));

    GET(combase, fn_CoVrfGetThreadState, CoVrfGetThreadState);
    GET(combase, fn_CoVrfCheckThreadState, CoVrfCheckThreadState);
    GET(combase, fn_CoVrfReleaseThreadState, CoVrfReleaseThreadState);
    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoCreateInstance, CoCreateInstance);
    GET(combase, fn_CoPushServiceDomain, CoPushServiceDomain);
    GET(combase, fn_CoPopServiceDomain, CoPopServiceDomain);
    GET(combase, fn_CleanupTlsOleState, CleanupTlsOleState);
    GET(ole32, fn_OleInitialize, OleInitialize);
    GET(ole32, fn_OleUninitialize, OleUninitialize);
    GET(advapi, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(advapi, fn_RegSetValueExW, RegSetValueExW);
    GET(advapi, fn_RegDeleteKeyW, RegDeleteKeyW);
    GET(advapi, fn_RegCloseKey, RegCloseKey);

    const uint32_t saved_global_flags = read_nt_global_flag();
    write_nt_global_flag(saved_global_flags & ~G_FLG_APPLICATION_VERIFIER);

    // 1. Parameter validation & disabled-mode behavior.
    CHECK(pCoVrfGetThreadState(NULL) == G_E_INVALIDARG);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(ro_page != NULL);
    CHECK(pCoVrfGetThreadState((void **)ro_page) == G_E_INVALIDARG);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    SetLastError(0x4571u);
    BYTE unaligned_buf[10];
    memset(unaligned_buf, 0x55, sizeof(unaligned_buf));
    void *sentinel = (void *)(uintptr_t)0xDEADBEEF12345678ULL;
    memcpy(unaligned_buf + 1, &sentinel, sizeof(sentinel));
    CHECK(pCoVrfGetThreadState((void **)(void *)(unaligned_buf + 1)) == G_S_OK);
    void *out_val = (void *)(uintptr_t)1;
    memcpy(&out_val, unaligned_buf + 1, sizeof(out_val));
    CHECK(out_val == NULL);
    CHECK(unaligned_buf[0] == 0x55 && unaligned_buf[9] == 0x55);
    CHECK(GetLastError() == 0x4571u);

    CHECK(pCoVrfCheckThreadState(NULL) == G_S_OK);
    CHECK(pCoVrfCheckThreadState((void *)(uintptr_t)0x1234ULL) == G_S_OK);
    pCoVrfReleaseThreadState(NULL);
    pCoVrfReleaseThreadState((void *)(uintptr_t)0x1234ULL);

    // 2. Build and load a real guest Win64 PE32+ verifier.dll in a unique temp directory.
    WCHAR temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);

    WCHAR dir_path[MAX_PATH];
    size_t pos = append_wstr(dir_path, MAX_PATH, 0, temp_root);
    pos = append_wstr(dir_path, MAX_PATH, pos, L"vrf457_");
    pos = append_hex32(dir_path, MAX_PATH, pos, GetCurrentProcessId());
    pos = append_wstr(dir_path, MAX_PATH, pos, L"_");
    pos = append_hex32(dir_path, MAX_PATH, pos, GetTickCount());
    CHECK(CreateDirectoryW(dir_path, NULL));

    WCHAR dll_path[MAX_PATH];
    pos = append_wstr(dll_path, MAX_PATH, 0, dir_path);
    pos = append_wstr(dll_path, MAX_PATH, pos, L"\\verifier.dll");

    memset(&g_ctrl, 0, sizeof(g_ctrl));
    g_ctrl.query_status = 0u;
    g_ctrl.verifying = 1u;
    g_ctrl.runtime_flags = G_RTL_VRF_FLG_COM_CHECKS;

    BYTE dll_bytes[0x600];
    build_guest_verifier_dll(dll_bytes, &g_ctrl);

    HANDLE hf = CreateFileW(dll_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(hf, dll_bytes, sizeof(dll_bytes), &written, NULL) && written == sizeof(dll_bytes));
    CHECK(CloseHandle(hf));

    HMODULE h_verifier = LoadLibraryW(dll_path);
    CHECK(h_verifier != NULL);
    CHECK(GetModuleHandleW(L"verifier.dll") == h_verifier);
    CHECK(GetProcAddress(h_verifier, "VerifierQueryRuntimeFlags") != NULL);
    CHECK(GetProcAddress(h_verifier, "VerifierStopMessage") != NULL);

    // Compute IFEO key path for the current guest executable leaf name.
    WCHAR exe_path[512];
    DWORD elen = GetModuleFileNameW(NULL, exe_path, 512);
    CHECK(elen > 0 && elen < 512);
    const WCHAR *leaf = wcsrchr(exe_path, L'\\');
    leaf = (leaf != NULL) ? (leaf + 1) : exe_path;
    WCHAR ifeo_path[512];
    pos = append_wstr(
        ifeo_path,
        512,
        0,
        L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\"
    );
    append_wstr(ifeo_path, 512, pos, leaf);
    pRegDeleteKeyW(G_HKEY_LOCAL_MACHINE, ifeo_path);

    // 3. Test every negative activation gate branch dynamically.
    void *st = (void *)(uintptr_t)0x1;
    // (a) PEB->NtGlobalFlag lacks 0x100 -> disabled without calling VerifierQueryRuntimeFlags.
    CHECK(pCoVrfGetThreadState(&st) == G_S_OK && st == NULL);
    CHECK(g_ctrl.query_calls == 0);

    // (b) PEB flag set, non-zero query_status -> disabled.
    write_nt_global_flag(saved_global_flags | G_FLG_APPLICATION_VERIFIER);
    g_ctrl.query_status = 0xC0000001u;
    CHECK(pCoVrfGetThreadState(&st) == G_S_OK && st == NULL);
    CHECK(g_ctrl.query_calls == 1);

    // (c) verifying == 0 -> disabled.
    g_ctrl.query_status = 0u;
    g_ctrl.verifying = 0u;
    CHECK(pCoVrfGetThreadState(&st) == G_S_OK && st == NULL);
    CHECK(g_ctrl.query_calls == 2);

    // (d) runtime_flags missing RTL_VRF_FLG_COM_CHECKS (0x100) -> disabled.
    g_ctrl.verifying = 1u;
    g_ctrl.runtime_flags = 0x00FFu;
    CHECK(pCoVrfGetThreadState(&st) == G_S_OK && st == NULL);
    CHECK(g_ctrl.query_calls == 3);

    // (e) Valid runtime flags, IFEO ComVerifyThreadState disables on "0" / "n".
    g_ctrl.runtime_flags = G_RTL_VRF_FLG_COM_CHECKS;
    CHECK(set_ifeo_value(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, ifeo_path, G_REG_SZ, L"0", 4));
    CHECK(pCoVrfGetThreadState(&st) == G_S_OK && st == NULL);
    CHECK(set_ifeo_value(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, ifeo_path, G_REG_SZ, L"n", 4));
    CHECK(pCoVrfGetThreadState(&st) == G_S_OK && st == NULL);

    // (f) Non-REG_SZ falls back to default TRUE; "1"/"y"/"Y" and deleted key enable.
    DWORD zero_dw = 0;
    CHECK(set_ifeo_value(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, ifeo_path, G_REG_DWORD, &zero_dw, sizeof(zero_dw)));
    CHECK(pCoVrfGetThreadState(&st) == G_S_OK && st != NULL);
    pCoVrfReleaseThreadState(st);

    CHECK(set_ifeo_value(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, ifeo_path, G_REG_SZ, L"Y", 4));
    st = NULL;
    CHECK(pCoVrfGetThreadState(&st) == G_S_OK && st != NULL);
    pCoVrfReleaseThreadState(st);

    pRegDeleteKeyW(G_HKEY_LOCAL_MACHINE, ifeo_path);
    CHECK(pCoVrfGetThreadState(NULL) == G_E_INVALIDARG);

    // 4. Positive uninitialized thread capture populates TEB->ReservedForOle.
    SetLastError(0x4572u);
    memset(unaligned_buf, 0xA5, sizeof(unaligned_buf));
    CHECK(pCoVrfGetThreadState((void **)(void *)(unaligned_buf + 1)) == G_S_OK);
    CHECK(unaligned_buf[0] == 0xA5 && unaligned_buf[9] == 0xA5);
    CHECK(GetLastError() == 0x4572u);
    void *st0 = NULL;
    memcpy(&st0, unaligned_buf + 1, sizeof(st0));
    CHECK(st0 != NULL);
    CHECK(read_reserved_for_ole() != 0);
    ThreadStateBlock blk;
    memcpy(&blk, st0, sizeof(blk));
    CHECK(blk.c_com_inits == 0 && blk.c_ole_inits == 0 && blk.context_stack == 0);
    CHECK(memcmp(&blk.context_id, &G_GUID_NULL, sizeof(GUID)) == 0);
    CHECK(pCoVrfCheckThreadState(st0) == G_S_OK);
    CHECK(g_ctrl.stop_calls == 0);
    pCoVrfReleaseThreadState(st0);

    // 5. STA CoInitializeEx: balanced -> S_OK; extra CoInitializeEx -> 0x10000403.
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    void *st_sta = NULL;
    CHECK(pCoVrfGetThreadState(&st_sta) == G_S_OK && st_sta != NULL);
    memcpy(&blk, st_sta, sizeof(blk));
    CHECK(blk.c_com_inits == 1 && blk.c_ole_inits == 0 && blk.context_stack == 0);
    CHECK(memcmp(&blk.context_id, &G_GUID_NULL, sizeof(GUID)) != 0);
    GUID sta_guid = blk.context_id;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_S_OK && g_ctrl.stop_calls == 0);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_FALSE);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_S_FALSE);
    CHECK(g_ctrl.stop_calls == 1);
    CHECK(g_ctrl.last.code == G_STOP_COINIT_MISMATCH);
    CHECK(strcmp((const char *)(uintptr_t)g_ctrl.last.message, "The number of CoInits on this thread has changed") == 0);
    CHECK(g_ctrl.last.p1 == 2 && g_ctrl.last.p2 == 1);
    CHECK(strcmp((const char *)(uintptr_t)g_ctrl.last.d1, "Current number of CoInits") == 0);
    CHECK(strcmp((const char *)(uintptr_t)g_ctrl.last.d2, "Old number of CoInits") == 0);

    pCoUninitialize();
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_S_OK && g_ctrl.stop_calls == 0);

    // 6. OleInitialize imbalance -> 0x10000404 only (single stop).
    CHECK(pOleInitialize(NULL) == G_S_OK);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_S_FALSE);
    CHECK(g_ctrl.stop_calls == 1);
    CHECK(g_ctrl.last.code == G_STOP_OLEINIT_MISMATCH);
    CHECK(strcmp((const char *)(uintptr_t)g_ctrl.last.message, "The number of OleInits on this thread has changed") == 0);
    CHECK(g_ctrl.last.p1 == 1 && g_ctrl.last.p2 == 0);
    pOleUninitialize();
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_S_OK && g_ctrl.stop_calls == 0);

    // 7. Service domain push/nested-push/pop checks (0x10000405) using actual ctx171 IDs.
    void *ctx1 = create_frozen_context(pCoCreateInstance);
    void *ctx2 = create_frozen_context(pCoCreateInstance);
    CHECK(ctx1 != NULL && ctx2 != NULL);
    GUID ctx1_id = G_GUID_NULL;
    GUID ctx2_id = G_GUID_NULL;
    CHECK(query_context_guid(ctx1, &ctx1_id) && query_context_guid(ctx2, &ctx2_id));
    CHECK(memcmp(&ctx1_id, &G_GUID_NULL, sizeof(GUID)) != 0);
    CHECK(memcmp(&ctx1_id, &ctx2_id, sizeof(GUID)) != 0);

    CHECK(pCoPushServiceDomain(ctx1) == G_S_OK);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_S_FALSE);
    CHECK(g_ctrl.stop_calls == 1);
    CHECK(g_ctrl.last.code == G_STOP_SERVICE_DOMAIN_MISMATCH);
    CHECK(strcmp((const char *)(uintptr_t)g_ctrl.last.message, "Unbalanced call to CoEnterServiceDomain detected") == 0);
    CHECK(g_ctrl.last.p1 != 0);

    void *st_sd = NULL;
    CHECK(pCoVrfGetThreadState(&st_sd) == G_S_OK && st_sd != NULL);
    memcpy(&blk, st_sd, sizeof(blk));
    CHECK(blk.context_stack == (uint64_t)(uintptr_t)ctx1);
    CHECK(memcmp(&blk.context_id, &ctx1_id, sizeof(GUID)) == 0);
    CHECK(memcmp(&blk.context_id, &sta_guid, sizeof(GUID)) != 0);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sd) == G_S_OK && g_ctrl.stop_calls == 0);

    CHECK(pCoPushServiceDomain(ctx2) == G_S_OK);
    void *st_sd2 = NULL;
    CHECK(pCoVrfGetThreadState(&st_sd2) == G_S_OK && st_sd2 != NULL);
    memcpy(&blk, st_sd2, sizeof(blk));
    CHECK(blk.context_stack == (uint64_t)(uintptr_t)ctx2);
    CHECK(memcmp(&blk.context_id, &ctx2_id, sizeof(GUID)) == 0);
    pCoVrfReleaseThreadState(st_sd2);

    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sd) == G_S_FALSE);
    CHECK(g_ctrl.stop_calls == 1);
    CHECK(g_ctrl.last.code == G_STOP_SERVICE_DOMAIN_MISMATCH);
    CHECK(strcmp((const char *)(uintptr_t)g_ctrl.last.message, "Unbalanced call to CoEnterServiceDomain detected") == 0);

    void *popped = NULL;
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped != NULL);
    (*(const ObjContextVtbl *const *)popped)->Release(popped);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sd) == G_S_OK && g_ctrl.stop_calls == 0);

    popped = NULL;
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped != NULL);
    (*(const ObjContextVtbl *const *)popped)->Release(popped);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sd) == G_S_FALSE);
    CHECK(g_ctrl.stop_calls == 1);
    CHECK(g_ctrl.last.code == G_STOP_SERVICE_DOMAIN_MISMATCH);
    CHECK(strcmp((const char *)(uintptr_t)g_ctrl.last.message, "Unbalanced call to CoLeaveServiceDomain detected") == 0);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_S_OK && g_ctrl.stop_calls == 0);

    pCoVrfReleaseThreadState(st_sd);
    (*(const ObjContextVtbl *const *)ctx2)->Release(ctx2);
    (*(const ObjContextVtbl *const *)ctx1)->Release(ctx1);

    // 8. Uninitialize + re-initialize STA (same count 1, new context ID) -> 0x10000403.
    pCoUninitialize();
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_S_FALSE);
    CHECK(g_ctrl.stop_calls == 1);
    CHECK(g_ctrl.last.code == G_STOP_COINIT_MISMATCH);
    CHECK(strcmp((const char *)(uintptr_t)g_ctrl.last.message, "This thread has been uninitialized and re-initialized") == 0);
    CHECK(g_ctrl.last.p1 == 1);

    // 9. Worker-thread isolation.
    void *st_cur = NULL;
    CHECK(pCoVrfGetThreadState(&st_cur) == G_S_OK && st_cur != NULL);
    WorkerArgs wa;
    wa.pCoInitializeEx = pCoInitializeEx;
    wa.pCoUninitialize = pCoUninitialize;
    wa.pCoCreateInstance = pCoCreateInstance;
    wa.pGet = pCoVrfGetThreadState;
    wa.pCheck = pCoVrfCheckThreadState;
    wa.pRelease = pCoVrfReleaseThreadState;
    wa.pCleanupTls = pCleanupTlsOleState;
    wa.ok = 0;
    HANDLE th = CreateThread(NULL, 0, worker_proc, &wa, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 10000) == WAIT_OBJECT_0);
    DWORD exit_code = 1;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0 && wa.ok == 1);
    CHECK(CloseHandle(th));
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_cur) == G_S_OK && g_ctrl.stop_calls == 0);
    pCoVrfReleaseThreadState(st_cur);

    // 10. Clearing TEB->ReservedForOle -> 0x10000400 ("ole32 has been unloaded and re-loaded").
    pCleanupTlsOleState(NULL);
    CHECK(read_reserved_for_ole() == 0);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_S_FALSE);
    CHECK(g_ctrl.stop_calls == 1);
    CHECK(g_ctrl.last.code == G_STOP_OLE32_UNLOADED);
    CHECK(strcmp((const char *)(uintptr_t)g_ctrl.last.message, "ole32 has been unloaded and re-loaded") == 0);

    // 11. Release even when verifier is disabled, double-release, and post-release rejection when enabled.
    write_nt_global_flag(saved_global_flags & ~G_FLG_APPLICATION_VERIFIER);
    pCoVrfReleaseThreadState(st_sta);
    pCoVrfReleaseThreadState(st_sta);
    write_nt_global_flag(saved_global_flags | G_FLG_APPLICATION_VERIFIER);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_sta) == G_E_INVALIDARG && g_ctrl.stop_calls == 0);

    // 12. Hardening regression: ProcessView ownership + invalid state pointer rejection when enabled.
    memset(&g_hook, 0, sizeof(g_hook));
    g_hook.pGet = pCoVrfGetThreadState;
    g_hook.pCheck = pCoVrfCheckThreadState;
    g_hook.pRelease = pCoVrfReleaseThreadState;
    g_hook.h_verifier = h_verifier;

    HANDLE proc_heap = GetProcessHeap();
    void *st_hard = NULL;
    CHECK(pCoVrfGetThreadState(&st_hard) == G_S_OK && st_hard != NULL);
    CHECK(HeapSize(proc_heap, 0, st_hard) == sizeof(ThreadStateBlock));
    CHECK(HeapFree(proc_heap, 0, st_hard) == FALSE);
    g_ctrl.stop_calls = 0;
    CHECK(pCoVrfCheckThreadState(st_hard) == G_S_OK && g_ctrl.stop_calls == 0);

    CHECK(pCoVrfCheckThreadState(NULL) == G_S_OK);
    CHECK(pCoVrfCheckThreadState((void *)(uintptr_t)0x1234ULL) == G_E_INVALIDARG);
    ThreadStateBlock forged;
    memset(&forged, 0, sizeof(forged));
    CHECK(pCoVrfCheckThreadState(&forged) == G_E_INVALIDARG);
    void *foreign_heap = HeapAlloc(proc_heap, HEAP_ZERO_MEMORY, sizeof(ThreadStateBlock));
    CHECK(foreign_heap != NULL);
    pCoVrfReleaseThreadState(foreign_heap);
    CHECK(HeapSize(proc_heap, 0, foreign_heap) == sizeof(ThreadStateBlock));
    CHECK(pCoVrfCheckThreadState(foreign_heap) == G_E_INVALIDARG);
    CHECK(HeapFree(proc_heap, 0, foreign_heap) != FALSE);
    CHECK(g_ctrl.stop_calls == 0);

    // 13. Hardening regression: VerifierQueryRuntimeFlags outputs are ProcessView-staged (never host stack).
    g_ctrl.query_hook = (uint64_t)(uintptr_t)hook_inspect_staged_query;
    void *st_staged = NULL;
    CHECK(pCoVrfGetThreadState(&st_staged) == G_S_OK && st_staged != NULL);
    CHECK(g_hook.observed_query_layout_ok == 1);
    CHECK(g_hook.observed_query_size == 2 * sizeof(uint32_t));
    CHECK(g_hook.observed_query_free_rejected == 1);
    pCoVrfReleaseThreadState(st_staged);

    // 14. Hardening regression: OutputSpan revalidation across VerifierQueryRuntimeFlags callbacks.
    // (a) HeapFree + ABA realloc of ppvState during callback -> E_POINTER.
    void **heap_ppv = (void **)HeapAlloc(proc_heap, HEAP_ZERO_MEMORY, sizeof(void *));
    CHECK(heap_ppv != NULL);
    *heap_ppv = (void *)(uintptr_t)0xCAFEBABEULL;
    g_hook.target_ptr = heap_ppv;
    g_hook.aba_reused = NULL;
    g_hook.action_ok = 0;
    g_ctrl.query_hook = (uint64_t)(uintptr_t)hook_heap_free_aba_ppv;
    CHECK(pCoVrfGetThreadState(heap_ppv) == G_E_POINTER);
    CHECK(g_hook.action_ok == 1);
    if (g_hook.aba_reused != NULL) {
        uint64_t after_val = 0;
        memcpy(&after_val, g_hook.aba_reused, sizeof(after_val));
        CHECK(after_val == 0x55AA55AA55AA55AAULL);
        CHECK(HeapFree(proc_heap, 0, g_hook.aba_reused) != FALSE);
    }

    // (b) VirtualProtect(PAGE_READONLY) of ppvState during callback -> E_POINTER, slot stays NULL.
    void **vm_ppv = (void **)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(vm_ppv != NULL);
    *vm_ppv = (void *)(uintptr_t)0x11223344ULL;
    g_hook.target_ptr = vm_ppv;
    g_hook.action_ok = 0;
    g_ctrl.query_hook = (uint64_t)(uintptr_t)hook_protect_ro_ppv;
    CHECK(pCoVrfGetThreadState(vm_ppv) == G_E_POINTER);
    CHECK(g_hook.action_ok == 1);
    CHECK(*vm_ppv == NULL);
    CHECK(VirtualFree(vm_ppv, 0, MEM_RELEASE) != FALSE);

    // (c) VirtualFree(MEM_RELEASE) of ppvState during callback -> E_POINTER.
    void **vm_ppv2 = (void **)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(vm_ppv2 != NULL);
    g_hook.target_ptr = vm_ppv2;
    g_hook.action_ok = 0;
    g_ctrl.query_hook = (uint64_t)(uintptr_t)hook_vfree_ppv;
    CHECK(pCoVrfGetThreadState(vm_ppv2) == G_E_POINTER);
    CHECK(g_hook.action_ok == 1);

    // 15. Hardening regression: recursion guards inside VerifierQueryRuntimeFlags & VerifierStopMessage.
    g_hook.live_state = st_hard;
    g_hook.nested_get_hr = G_S_OK;
    g_hook.nested_check_hr = G_S_OK;
    g_hook.nested_out_is_null = 0;
    g_ctrl.query_calls = 0;
    g_ctrl.query_hook = (uint64_t)(uintptr_t)hook_query_recurse;
    CHECK(pCoVrfCheckThreadState(st_hard) == G_S_OK);
    CHECK(g_ctrl.query_calls == 1);
    CHECK(g_hook.nested_get_hr == G_E_UNEXPECTED);
    CHECK(g_hook.nested_check_hr == G_E_UNEXPECTED);
    CHECK(g_hook.nested_out_is_null == 1);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_FALSE);
    g_hook.nested_get_hr = G_S_OK;
    g_hook.nested_check_hr = G_S_OK;
    g_hook.nested_out_is_null = 0;
    g_ctrl.stop_calls = 0;
    g_ctrl.stop_hook = (uint64_t)(uintptr_t)hook_stop_recurse;
    CHECK(pCoVrfCheckThreadState(st_hard) == G_S_FALSE);
    CHECK(g_ctrl.stop_calls == 1);
    CHECK(g_hook.observed_stop_code == G_STOP_COINIT_MISMATCH);
    CHECK(g_hook.nested_get_hr == G_E_UNEXPECTED);
    CHECK(g_hook.nested_check_hr == G_E_UNEXPECTED);
    CHECK(g_hook.nested_out_is_null == 1);
    pCoUninitialize();

    // 16. Hardening regression: mid-callback CoVrfReleaseThreadState rejected with E_INVALIDARG.
    g_ctrl.stop_calls = 0;
    g_ctrl.query_hook = (uint64_t)(uintptr_t)hook_query_release_state;
    CHECK(pCoVrfCheckThreadState(st_hard) == G_E_INVALIDARG);
    CHECK(g_ctrl.stop_calls == 0);

    // 17. Hardening regression: verifier module live identity across guest callbacks (real FreeLibrary).
    // (a) Unloading verifier.dll inside VerifierQueryRuntimeFlags treats verifier as inactive.
    g_hook.h_verifier = h_verifier;
    g_hook.action_ok = 0;
    g_ctrl.query_hook = (uint64_t)(uintptr_t)hook_query_unload_verifier;
    void *st_unloaded = (void *)(uintptr_t)0x1;
    CHECK(pCoVrfGetThreadState(&st_unloaded) == G_S_OK && st_unloaded == NULL);
    CHECK(g_hook.action_ok == 1);
    CHECK(GetModuleHandleW(L"verifier.dll") == NULL);

    // Reload verifier.dll for two-stop mid-stop unload test.
    h_verifier = LoadLibraryW(dll_path);
    CHECK(h_verifier != NULL);
    CHECK(GetModuleHandleW(L"verifier.dll") == h_verifier);
    g_hook.h_verifier = h_verifier;

    // (b) Two-stop mismatch (OleInitialize + CoPushServiceDomain): FreeLibrary during stop #1
    //     suppresses stop #2 while still returning S_FALSE.
    void *st_two = NULL;
    CHECK(pCoVrfGetThreadState(&st_two) == G_S_OK && st_two != NULL);
    void *ctx3 = create_frozen_context(pCoCreateInstance);
    CHECK(ctx3 != NULL);
    CHECK(pOleInitialize(NULL) == G_S_OK);
    CHECK(pCoPushServiceDomain(ctx3) == G_S_OK);
    g_ctrl.stop_calls = 0;
    g_hook.action_ok = 0;
    g_hook.observed_stop_code = 0;
    g_ctrl.stop_hook = (uint64_t)(uintptr_t)hook_stop_unload_verifier;
    CHECK(pCoVrfCheckThreadState(st_two) == G_S_FALSE);
    CHECK(g_hook.action_ok == 1);
    CHECK(g_hook.observed_stop_code == G_STOP_OLEINIT_MISMATCH);
    CHECK(g_ctrl.stop_calls == 1);
    CHECK(GetModuleHandleW(L"verifier.dll") == NULL);

    popped = NULL;
    CHECK(pCoPopServiceDomain(&popped) == G_S_OK && popped != NULL);
    (*(const ObjContextVtbl *const *)popped)->Release(popped);
    (*(const ObjContextVtbl *const *)ctx3)->Release(ctx3);
    pOleUninitialize();
    pCoVrfReleaseThreadState(st_two);
    pCoUninitialize();

    // Cleanup PEB flag, IFEO key, and temp files (h_verifier already unloaded in step 17b).
    write_nt_global_flag(saved_global_flags);
    pRegDeleteKeyW(G_HKEY_LOCAL_MACHINE, ifeo_path);
    CHECK(DeleteFileW(dll_path));
    CHECK(RemoveDirectoryW(dir_path));

    puts("PASS zero_verifier457");
    return 0;
}
