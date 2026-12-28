// Dynamic Win64 guest regression for mscorwks.dll!GetUserStore and
// mscorwks.dll!GetUserStateManager (ClickOnce / dfshim.dll forwarders):
//   - Absent dfshim.dll -> HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND) (0x8007007E)
//     without dereferencing riid/ppv
//   - Unsupported / negative dfshim.dll candidates via isolated temp
//     SetDllDirectoryA (x86 PE32, non-DLL, self-recursive mscorwks.dll name,
//     non-executable .data export, forwarder export, wrong-case export) ->
//     rejected cleanly without loading or pinning
//   - Genuine guest-supplied loaded PE32+ AMD64 dfshim.dll:
//       * GetUserStore forwards via real PE IAT import to
//         mscorwks.dll!GetUserStoreInternal -> real observable IStore COM object
//       * GetUserStateManager produces a real observable COM IStateManager
//         implemented in dfshim.dll (QueryInterface/AddRef/Release/Scavenge)
//       * Unaligned riid/ppv round-trip and 0x4000 guard-page rejection before
//         entering guest dfshim.dll code
//       * Retail pinning verification: dropping guest LoadLibraryA ref via
//         FreeLibrary keeps dfshim.dll live and callable on both exports
//   - Zero host loading and zero filesystem writes outside GetTempPathA.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define PAGE_STRIDE 0x4000u

#define HR_OK             ((HRESULT)0x00000000L)
#define HR_NOTIMPL        ((HRESULT)0x80004001L)
#define HR_NOINTERFACE    ((HRESULT)0x80004002L)
#define HR_POINTER        ((HRESULT)0x80004003L)
#define HR_INVALIDARG     ((HRESULT)0x80070057L)
#define HR_MOD_NOT_FOUND  ((HRESULT)0x8007007EL)
#define HR_PROC_NOT_FOUND ((HRESULT)0x8007007FL)
#define HR_BAD_EXE_FORMAT ((HRESULT)0x800700C1L)

typedef HRESULT (WINAPI *fn_get_user_store)(DWORD, HANDLE, const GUID *, void **);
typedef HRESULT (WINAPI *fn_get_user_state_manager)(DWORD, HANDLE, const GUID *, void **);
typedef BOOL (WINAPI *fn_set_dll_dir_a)(LPCSTR);

typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG (WINAPI *addref_fn)(void *);
typedef ULONG (WINAPI *release_fn)(void *);
typedef HRESULT (WINAPI *store_enum_asm_fn)(void *, DWORD, void *, const GUID *, void **);
typedef HRESULT (WINAPI *store_query_change_id_fn)(void *, void *, ULONGLONG *);
typedef HRESULT (WINAPI *statemgr_scavenge_fn)(void *, DWORD, DWORD *);

static const GUID kIID_IUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IStore =
    {0xa5c62f6d, 0x5e3e, 0x4cd9, {0xb3, 0x45, 0x6b, 0x28, 0x1d, 0x7a, 0x1d, 0x1e}};
static const GUID kIID_IEnumSTORE_ASSEMBLY =
    {0xa5c637bf, 0x6eaa, 0x4e5f, {0xb5, 0x35, 0x55, 0x29, 0x96, 0x57, 0xe3, 0x3e}};
static const GUID kIID_IStateManager =
    {0x07662534, 0x750b, 0x4ed5, {0x9c, 0xfb, 0x1c, 0x5b, 0xc5, 0xac, 0xfd, 0x07}};
static const GUID kIID_Bogus =
    {0x11223344, 0x5566, 0x7788, {0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00}};

enum {
    MODE_VALID = 0,
    MODE_BAD_EXPORTS = 1,
    MODE_WRONG_CASE = 2,
    MODE_NON_DLL = 3,
    MODE_X86 = 4,
    MODE_SELF_COPY = 5,
};

static ULONG com_addref(void *p) {
    return ((addref_fn)(*(void ***)p)[1])(p);
}

static ULONG com_release(void *p) {
    return ((release_fn)(*(void ***)p)[2])(p);
}

static HRESULT com_qi(void *p, const GUID *iid, void **out) {
    return ((qi_fn)(*(void ***)p)[0])(p, iid, out);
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

static uint32_t read_u32_unaligned(const void *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint64_t read_u64_unaligned(const void *p) {
    uint64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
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

// Build a real standalone relocatable Win64 PE32+ dfshim.dll (0x800 bytes on
// disk, 0x4000 bytes mapped: .text @0x1000, .rdata @0x2000, .data @0x3000):
//   - Imports mscorwks.dll!GetUserStoreInternal via real PE Import Table
//     (INT @0x2130, IAT @0x3000).
//   - Exports GetUserStore @0x1060 -> increments g_store_calls (@0x3010),
//     records g_last_store_flags (@0x3018), forwards to IAT[0]
//     (mscorwks!GetUserStoreInternal).
//   - Exports GetUserStateManager @0x1080 -> increments g_state_calls (@0x3014),
//     records flags/hToken (@0x301C/@0x3020), validates args, and returns a
//     live COM IStateManager object (@0x3050, vtable @0x3030 initialized in
//     DllMain via RIP-relative LEA) supporting QueryInterface, AddRef, Release,
//     and Scavenge (slot 3).
static void build_dfshim_dll(BYTE img[0x800], int mode) {
    memset(img, 0, 0x800);
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    int pe32_plus = (mode != MODE_X86);
    uint16_t machine = pe32_plus ? 0x8664u : 0x014Cu;
    uint16_t opt_size = pe32_plus ? 240u : 224u;
    uint16_t chars = (mode == MODE_NON_DLL) ? 0x0022u : 0x2022u;

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, machine);
    put_u16(img + 0x86, 3u);
    put_u16(img + 0x94, opt_size);
    put_u16(img + 0x96, chars);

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
        // DataDirectory[0]: Export Directory @ RVA 0x2000, size 0x100
        put_u32(img + opt + 112, 0x2000u);
        put_u32(img + opt + 116, 0x100u);
        // DataDirectory[1]: Import Directory @ RVA 0x2100, size 0x28
        put_u32(img + opt + 120, 0x2100u);
        put_u32(img + opt + 124, 0x28u);
        // DataDirectory[12]: IAT @ RVA 0x3000, size 0x10
        put_u32(img + opt + 112 + 12 * 8, 0x3000u);
        put_u32(img + opt + 112 + 12 * 8 + 4, 0x10u);
    } else {
        put_u32(img + opt + 92, 16u);
        put_u32(img + opt + 96, 0x2000u);
        put_u32(img + opt + 100, 0x100u);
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

    // RVA 0x1000: DllMain (initializes g_state_vtbl[0..4] and g_state_obj.lpVtbl)
    static const BYTE code_dllmain[] = {
        0x83, 0xFA, 0x01, 0x75, 0x46, 0x48, 0x8D, 0x05, 0xF4, 0x00, 0x00, 0x00,
        0x48, 0x89, 0x05, 0x1D, 0x20, 0x00, 0x00, 0x48, 0x8D, 0x05, 0x46, 0x01,
        0x00, 0x00, 0x48, 0x89, 0x05, 0x17, 0x20, 0x00, 0x00, 0x48, 0x8D, 0x05,
        0x48, 0x01, 0x00, 0x00, 0x48, 0x89, 0x05, 0x11, 0x20, 0x00, 0x00, 0x48,
        0x8D, 0x05, 0x4A, 0x01, 0x00, 0x00, 0x48, 0x89, 0x05, 0x0B, 0x20, 0x00,
        0x00, 0x48, 0x8D, 0x05, 0xEC, 0x1F, 0x00, 0x00, 0x48, 0x89, 0x05, 0x05,
        0x20, 0x00, 0x00, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3,
    };
    memcpy(img + 0x200, code_dllmain, sizeof(code_dllmain));

    // RVA 0x1060: GetUserStore -> records call + flags, calls IAT mscorwks!GetUserStoreInternal
    static const BYTE code_get_user_store[] = {
        0xFF, 0x05, 0xAA, 0x1F, 0x00, 0x00, 0x89, 0x0D, 0xAC, 0x1F, 0x00, 0x00,
        0x48, 0x83, 0xEC, 0x28, 0xFF, 0x15, 0x8A, 0x1F, 0x00, 0x00, 0x48, 0x83,
        0xC4, 0x28, 0xC3,
    };
    memcpy(img + 0x260, code_get_user_store, sizeof(code_get_user_store));

    // RVA 0x1080: GetUserStateManager -> validates args, dispatches to StateMgr_QI
    static const BYTE code_get_user_state_manager[] = {
        0xFF, 0x05, 0x8E, 0x1F, 0x00, 0x00, 0x89, 0x0D, 0x90, 0x1F, 0x00, 0x00,
        0x48, 0x89, 0x15, 0x8D, 0x1F, 0x00, 0x00, 0x4D, 0x85, 0xC9, 0x74, 0x24,
        0x49, 0xC7, 0x01, 0x00, 0x00, 0x00, 0x00, 0x85, 0xC9, 0x75, 0x1F, 0x48,
        0x85, 0xD2, 0x75, 0x20, 0x4D, 0x85, 0xC0, 0x74, 0x0F, 0x48, 0x8D, 0x0D,
        0x9C, 0x1F, 0x00, 0x00, 0x4C, 0x89, 0xC2, 0x4D, 0x89, 0xC8, 0xEB, 0x44,
        0xB8, 0x03, 0x40, 0x00, 0x80, 0xC3, 0xB8, 0x57, 0x00, 0x07, 0x80, 0xC3,
        0xB8, 0x01, 0x40, 0x00, 0x80, 0xC3,
    };
    memcpy(img + 0x280, code_get_user_state_manager, sizeof(code_get_user_state_manager));

    // RVA 0x1100: StateMgr_QueryInterface(rcx=this, rdx=riid, r8=ppv)
    static const BYTE code_state_qi[] = {
        0x4D, 0x85, 0xC0, 0x74, 0x3D, 0x49, 0xC7, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x48, 0x85, 0xD2, 0x74, 0x31, 0x48, 0x8B, 0x02, 0x4C, 0x8B, 0x52, 0x08,
        0x48, 0x3B, 0x05, 0x61, 0x10, 0x00, 0x00, 0x75, 0x09, 0x4C, 0x3B, 0x15,
        0x60, 0x10, 0x00, 0x00, 0x74, 0x1E, 0x48, 0x3B, 0x05, 0x5F, 0x10, 0x00,
        0x00, 0x75, 0x09, 0x4C, 0x3B, 0x15, 0x5E, 0x10, 0x00, 0x00, 0x74, 0x0C,
        0xB8, 0x02, 0x40, 0x00, 0x80, 0xC3, 0xB8, 0x03, 0x40, 0x00, 0x80, 0xC3,
        0xFF, 0x41, 0x08, 0x49, 0x89, 0x08, 0x31, 0xC0, 0xC3,
    };
    memcpy(img + 0x300, code_state_qi, sizeof(code_state_qi));

    // RVA 0x1160: StateMgr_AddRef(rcx=this)
    static const BYTE code_state_addref[] = {
        0x8B, 0x41, 0x08, 0xFF, 0xC0, 0x89, 0x41, 0x08, 0xC3,
    };
    memcpy(img + 0x360, code_state_addref, sizeof(code_state_addref));

    // RVA 0x1170: StateMgr_Release(rcx=this)
    static const BYTE code_state_release[] = {
        0x8B, 0x41, 0x08, 0x85, 0xC0, 0x74, 0x05, 0xFF, 0xC8, 0x89, 0x41, 0x08,
        0xC3,
    };
    memcpy(img + 0x370, code_state_release, sizeof(code_state_release));

    // RVA 0x1180: StateMgr_Scavenge(rcx=this, edx=dwFlags, r8=pDisposition)
    static const BYTE code_state_scavenge[] = {
        0x85, 0xD2, 0x75, 0x13, 0x4D, 0x85, 0xC0, 0x74, 0x14, 0x8B, 0x41, 0x0C,
        0xFF, 0xC0, 0x89, 0x41, 0x0C, 0x41, 0x89, 0x00, 0x31, 0xC0, 0xC3, 0xB8,
        0x57, 0x00, 0x07, 0x80, 0xC3, 0xB8, 0x03, 0x40, 0x00, 0x80, 0xC3,
    };
    memcpy(img + 0x380, code_state_scavenge, sizeof(code_state_scavenge));

    // .rdata at raw 0x400 (RVA 0x2000): Export Directory (sorted ASCII)
    size_t exp = 0x400;
    put_u32(img + exp + 12, 0x2050u); // Name
    put_u32(img + exp + 16, 1u);      // Base
    put_u32(img + exp + 20, 2u);      // NumberOfFunctions
    put_u32(img + exp + 24, 2u);      // NumberOfNames
    put_u32(img + exp + 28, 0x2028u); // AddressOfFunctions
    put_u32(img + exp + 32, 0x2030u); // AddressOfNames
    put_u32(img + exp + 36, 0x2038u); // AddressOfNameOrdinals

    if (mode == MODE_BAD_EXPORTS) {
        // [0] GetUserStateManager -> forwarder string inside export dir (0x20A0)
        // [1] GetUserStore        -> non-executable .data section (0x3010)
        put_u32(img + 0x428, 0x20A0u);
        put_u32(img + 0x42C, 0x3010u);
    } else {
        put_u32(img + 0x428, 0x1080u);
        put_u32(img + 0x42C, 0x1060u);
    }
    put_u32(img + 0x430, 0x2060u);
    put_u32(img + 0x434, 0x2078u);
    put_u16(img + 0x438, 0u);
    put_u16(img + 0x43A, 1u);

    const char *dll_name = (mode == MODE_SELF_COPY) ? "mscorwks.dll" : "dfshim.dll";
    const char *name0 = (mode == MODE_WRONG_CASE) ? "getuserstatemanager" : "GetUserStateManager";
    const char *name1 = (mode == MODE_WRONG_CASE) ? "getuserstore" : "GetUserStore";
    memcpy(img + 0x450, dll_name, strlen(dll_name) + 1);
    memcpy(img + 0x460, name0, strlen(name0) + 1);
    memcpy(img + 0x478, name1, strlen(name1) + 1);
    static const char fwd[] = "mscorwks.GetUserStoreInternal";
    memcpy(img + 0x4A0, fwd, sizeof(fwd));

    // .rdata + 0x100 (raw 0x500, RVA 0x2100): Import Directory -> mscorwks.dll!GetUserStoreInternal
    if (pe32_plus) {
        put_u32(img + 0x500, 0x2130u); // OriginalFirstThunk (INT)
        put_u32(img + 0x50C, 0x2140u); // Name
        put_u32(img + 0x510, 0x3000u); // FirstThunk (IAT in .data)
        put_u64(img + 0x530, 0x2150ull);
        put_u64(img + 0x538, 0ull);
        static const char imp_dll[] = "mscorwks.dll";
        memcpy(img + 0x540, imp_dll, sizeof(imp_dll));
        put_u16(img + 0x550, 0u);
        static const char imp_fn[] = "GetUserStoreInternal";
        memcpy(img + 0x552, imp_fn, sizeof(imp_fn));

        // .data at raw 0x600 (RVA 0x3000): initial IAT matches INT
        put_u64(img + 0x600, 0x2150ull);
        put_u64(img + 0x608, 0ull);
    }

    // GUID constants in .rdata (RVA 0x2180 / 0x2190)
    memcpy(img + 0x580, &kIID_IUnknown, sizeof(GUID));
    memcpy(img + 0x590, &kIID_IStateManager, sizeof(GUID));
}

int main(void) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    CHECK(k32 && is_port_builtin(k32));

    HMODULE mscorwks = LoadLibraryA("mscorwks.dll");
    CHECK(mscorwks && is_port_builtin(mscorwks));

    fn_get_user_store pGetUserStore =
        (fn_get_user_store)(void *)GetProcAddress(mscorwks, "GetUserStore");
    fn_get_user_state_manager pGetUserStateManager =
        (fn_get_user_state_manager)(void *)GetProcAddress(mscorwks, "GetUserStateManager");
    fn_get_user_store pGetUserStoreInternal =
        (fn_get_user_store)(void *)GetProcAddress(mscorwks, "GetUserStoreInternal");
    fn_set_dll_dir_a pSetDllDirectoryA =
        (fn_set_dll_dir_a)(void *)GetProcAddress(k32, "SetDllDirectoryA");
    CHECK(pGetUserStore && pGetUserStateManager && pGetUserStoreInternal && pSetDllDirectoryA);
    CHECK((void *)pGetUserStore != (void *)pGetUserStoreInternal);

    // Allocate 2 * 0x4000 region with second page PAGE_NOACCESS for guard-page checks.
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(region != NULL);
    BYTE *guard = region + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // 1. Absent dfshim.dll: both entry points return HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND)
    //    without dereferencing riid/ppv or mutating caller output.
    void *sentinel = (void *)(uintptr_t)0xDEADBEEFull;
    void *out = sentinel;
    CHECK(GetModuleHandleA("dfshim.dll") == NULL);
    CHECK(pGetUserStore(0, NULL, &kIID_IStore, &out) == HR_MOD_NOT_FOUND);
    CHECK(out == sentinel);
    CHECK(pGetUserStateManager(0, NULL, &kIID_IStateManager, &out) == HR_MOD_NOT_FOUND);
    CHECK(out == sentinel);
    CHECK(pGetUserStore(0, NULL, (const GUID *)(void *)guard, (void **)(void *)guard) == HR_MOD_NOT_FOUND);
    CHECK(pGetUserStateManager(0, NULL, (const GUID *)(void *)guard, (void **)(void *)guard) == HR_MOD_NOT_FOUND);

    // Prepare isolated subdirectories strictly under GetTempPathA.
    char tmp_root[MAX_PATH] = {0};
    DWORD tlen = GetTempPathA(MAX_PATH, tmp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);

    char base_dir[MAX_PATH];
    snprintf(base_dir, sizeof(base_dir), "%sdfshim381_test", tmp_root);
    CreateDirectoryA(base_dir, NULL);

    static const struct {
        const char *sub;
        int mode;
        HRESULT expect_store;
        HRESULT expect_state;
    } neg_cases[] = {
        { "bad_x86",      MODE_X86,         HR_BAD_EXE_FORMAT, HR_BAD_EXE_FORMAT },
        { "bad_nondll",   MODE_NON_DLL,     HR_BAD_EXE_FORMAT, HR_BAD_EXE_FORMAT },
        { "bad_selfcopy", MODE_SELF_COPY,   HR_BAD_EXE_FORMAT, HR_BAD_EXE_FORMAT },
        { "bad_exports",  MODE_BAD_EXPORTS, HR_PROC_NOT_FOUND, HR_PROC_NOT_FOUND },
        { "bad_case",     MODE_WRONG_CASE,  HR_PROC_NOT_FOUND, HR_PROC_NOT_FOUND },
    };

    BYTE pe_buf[0x800];
    // 2. Unsupported/invalid dfshim.dll candidates are rejected before loading/pinning.
    for (size_t i = 0; i < sizeof(neg_cases) / sizeof(neg_cases[0]); i++) {
        char sub_dir[MAX_PATH], dll_path[MAX_PATH];
        snprintf(sub_dir, sizeof(sub_dir), "%s\\%s", base_dir, neg_cases[i].sub);
        CreateDirectoryA(sub_dir, NULL);
        snprintf(dll_path, sizeof(dll_path), "%s\\dfshim.dll", sub_dir);
        build_dfshim_dll(pe_buf, neg_cases[i].mode);
        CHECK(write_all(dll_path, pe_buf, sizeof(pe_buf)));

        CHECK(pSetDllDirectoryA(sub_dir));
        out = sentinel;
        CHECK(pGetUserStore(0, NULL, &kIID_IStore, &out) == neg_cases[i].expect_store);
        CHECK(out == sentinel);
        CHECK(pGetUserStateManager(0, NULL, &kIID_IStateManager, &out) == neg_cases[i].expect_state);
        CHECK(out == sentinel);
        CHECK(GetModuleHandleA("dfshim.dll") == NULL);

        CHECK(pSetDllDirectoryA(NULL));
        DeleteFileA(dll_path);
        RemoveDirectoryA(sub_dir);
    }

    // 3. Genuine guest-supplied loaded PE32+ AMD64 dfshim.dll.
    char good_dir[MAX_PATH], good_dll[MAX_PATH];
    snprintf(good_dir, sizeof(good_dir), "%s\\good", base_dir);
    CreateDirectoryA(good_dir, NULL);
    snprintf(good_dll, sizeof(good_dll), "%s\\dfshim.dll", good_dir);
    build_dfshim_dll(pe_buf, MODE_VALID);
    CHECK(write_all(good_dll, pe_buf, sizeof(pe_buf)));

    // Let the CLR load the inspected bytes before acquiring our own reference.
    CHECK(pSetDllDirectoryA(good_dir));
    void *store = NULL;
    CHECK(pGetUserStore(0, NULL, &kIID_IStore, &store) == HR_OK);
    CHECK(store != NULL && GetModuleHandleA("dfshim.dll") != NULL);
    CHECK(pSetDllDirectoryA(NULL));
    HMODULE h_dfshim = LoadLibraryA(good_dll);
    CHECK(h_dfshim != NULL && !is_port_builtin(h_dfshim));
    CHECK((BYTE *)(void *)GetProcAddress(h_dfshim, "GetUserStore") == (BYTE *)h_dfshim + 0x1060);
    CHECK((BYTE *)(void *)GetProcAddress(h_dfshim, "GetUserStateManager") == (BYTE *)h_dfshim + 0x1080);

    const BYTE *dfshim_data = (const BYTE *)h_dfshim + 0x3000;

    // 3a. GetUserStore forwards through dfshim.dll -> mscorwks!GetUserStoreInternal
    //     and produces a real observable IStore COM object.
    CHECK(read_u32_unaligned(dfshim_data + 0x10) == 1u);
    CHECK(read_u32_unaligned(dfshim_data + 0x18) == 0u);

    void *store_unk = NULL;
    CHECK(com_qi(store, &kIID_IUnknown, &store_unk) == HR_OK && store_unk != NULL);
    void *bogus_if = sentinel;
    CHECK(com_qi(store, &kIID_Bogus, &bogus_if) == HR_NOINTERFACE && bogus_if == NULL);

    // Real IStore methods: QueryChangeID (slot 13) -> E_NOTIMPL, EnumAssemblies (slot 8) -> S_OK.
    ULONGLONG change_id = 0x5555ull;
    store_query_change_id_fn pQueryChangeId = (store_query_change_id_fn)(*(void ***)store)[13];
    CHECK(pQueryChangeId(store, NULL, &change_id) == HR_NOTIMPL);
    CHECK(change_id == 0ull);

    void *enum_asm = NULL;
    store_enum_asm_fn pEnumAsm = (store_enum_asm_fn)(*(void ***)store)[8];
    CHECK(pEnumAsm(store, 0, NULL, &kIID_IEnumSTORE_ASSEMBLY, &enum_asm) == HR_OK);
    CHECK(enum_asm != NULL);
    CHECK(com_release(enum_asm) == 0u);
    CHECK(com_release(store_unk) == 1u);
    CHECK(com_release(store) == 0u);

    // Forwarded GetUserStoreInternal error codes through dfshim.dll.
    out = sentinel;
    CHECK(pGetUserStore(1, NULL, &kIID_IStore, &out) == HR_INVALIDARG && out == NULL);
    CHECK(read_u32_unaligned(dfshim_data + 0x18) == 1u);
    CHECK(pGetUserStore(0, (HANDLE)(uintptr_t)1, &kIID_IStore, &out) == HR_NOTIMPL && out == NULL);
    CHECK(pGetUserStore(0, NULL, &kIID_Bogus, &out) == HR_NOINTERFACE && out == NULL);
    CHECK(pGetUserStore(0, NULL, NULL, &out) == HR_POINTER && out == NULL);
    CHECK(pGetUserStore(0, NULL, &kIID_IStore, NULL) == HR_POINTER);
    CHECK(read_u32_unaligned(dfshim_data + 0x10) == 6u);

    // 3b. GetUserStateManager forwards through dfshim.dll -> real observable COM IStateManager.
    void *mgr = NULL;
    CHECK(pGetUserStateManager(0, NULL, &kIID_IStateManager, &mgr) == HR_OK);
    CHECK(mgr != NULL);
    CHECK(read_u32_unaligned(dfshim_data + 0x14) == 1u);
    CHECK(read_u32_unaligned(dfshim_data + 0x1C) == 0u);
    CHECK(read_u64_unaligned(dfshim_data + 0x20) == 0ull);

    CHECK(com_addref(mgr) == 2u);
    void *mgr_unk = NULL;
    CHECK(com_qi(mgr, &kIID_IUnknown, &mgr_unk) == HR_OK && mgr_unk == mgr);
    bogus_if = sentinel;
    CHECK(com_qi(mgr, &kIID_Bogus, &bogus_if) == HR_NOINTERFACE && bogus_if == NULL);

    statemgr_scavenge_fn pScavenge = (statemgr_scavenge_fn)(*(void ***)mgr)[3];
    DWORD disp = 0;
    CHECK(pScavenge(mgr, 0, &disp) == HR_OK && disp == 1u);
    CHECK(pScavenge(mgr, 0, &disp) == HR_OK && disp == 2u);
    CHECK(pScavenge(mgr, 1, &disp) == HR_INVALIDARG);
    CHECK(pScavenge(mgr, 0, NULL) == HR_POINTER);
    CHECK(com_release(mgr_unk) == 2u);
    CHECK(com_release(mgr) == 1u);
    CHECK(com_release(mgr) == 0u);

    // Forwarded GetUserStateManager error codes and full 64-bit HANDLE width.
    CHECK(pGetUserStateManager(7, NULL, &kIID_IStateManager, &out) == HR_INVALIDARG && out == NULL);
    CHECK(read_u32_unaligned(dfshim_data + 0x1C) == 7u);
    CHECK(pGetUserStateManager(0, (HANDLE)(uintptr_t)0x123456789abcull, &kIID_IStateManager, &out) == HR_NOTIMPL);
    CHECK(read_u64_unaligned(dfshim_data + 0x20) == 0x123456789abcull);
    CHECK(pGetUserStateManager(0, NULL, &kIID_Bogus, &out) == HR_NOINTERFACE && out == NULL);
    CHECK(pGetUserStateManager(0, NULL, NULL, &out) == HR_POINTER && out == NULL);
    CHECK(pGetUserStateManager(0, NULL, &kIID_IStateManager, NULL) == HR_POINTER);
    CHECK(read_u32_unaligned(dfshim_data + 0x14) == 6u);

    // 4. Unaligned riid and ppv round-trip on both exports.
    BYTE raw_guid[32], raw_out[16];
    memset(raw_guid, 0xAA, sizeof(raw_guid));
    memset(raw_out, 0x55, sizeof(raw_out));
    const GUID *unaligned_riid = (const GUID *)(void *)(raw_guid + 1);
    void **unaligned_ppv = (void **)(void *)(raw_out + 3);

    memcpy(raw_guid + 1, &kIID_IStore, sizeof(GUID));
    CHECK(pGetUserStore(0, NULL, unaligned_riid, unaligned_ppv) == HR_OK);
    memcpy(&store, unaligned_ppv, sizeof(store));
    CHECK(store != NULL);
    pQueryChangeId = (store_query_change_id_fn)(*(void ***)store)[13];
    CHECK(pQueryChangeId(store, NULL, &change_id) == HR_NOTIMPL);
    CHECK(com_release(store) == 0u);

    memcpy(raw_guid + 1, &kIID_IStateManager, sizeof(GUID));
    CHECK(pGetUserStateManager(0, NULL, unaligned_riid, unaligned_ppv) == HR_OK);
    memcpy(&mgr, unaligned_ppv, sizeof(mgr));
    CHECK(mgr != NULL);
    pScavenge = (statemgr_scavenge_fn)(*(void ***)mgr)[3];
    CHECK(pScavenge(mgr, 0, &disp) == HR_OK && disp == 3u);
    CHECK(com_release(mgr) == 0u);

    // 5. 0x4000 guard-page rejection before entering guest dfshim.dll code.
    uint32_t store_calls_before = read_u32_unaligned(dfshim_data + 0x10);
    uint32_t state_calls_before = read_u32_unaligned(dfshim_data + 0x14);
    CHECK(pGetUserStore(0, NULL, (const GUID *)(void *)guard, &out) == HR_POINTER);
    CHECK(pGetUserStore(0, NULL, (const GUID *)(void *)(guard - 4), &out) == HR_POINTER);
    CHECK(pGetUserStore(0, NULL, &kIID_IStore, (void **)(void *)guard) == HR_POINTER);
    CHECK(pGetUserStore(0, NULL, &kIID_IStore, (void **)(void *)(guard - 4)) == HR_POINTER);
    CHECK(pGetUserStateManager(0, NULL, (const GUID *)(void *)guard, &out) == HR_POINTER);
    CHECK(pGetUserStateManager(0, NULL, (const GUID *)(void *)(guard - 4), &out) == HR_POINTER);
    CHECK(pGetUserStateManager(0, NULL, &kIID_IStateManager, (void **)(void *)guard) == HR_POINTER);
    CHECK(pGetUserStateManager(0, NULL, &kIID_IStateManager, (void **)(void *)(guard - 4)) == HR_POINTER);
    CHECK(read_u32_unaligned(dfshim_data + 0x10) == store_calls_before);
    CHECK(read_u32_unaligned(dfshim_data + 0x14) == state_calls_before);

    // 6. Retail pinning check: dropping guest's LoadLibraryA ref keeps dfshim.dll
    //    pinned and callable through mscorwks!GetUserStore and GetUserStateManager.
    CHECK(FreeLibrary(h_dfshim));
    CHECK(GetModuleHandleA("dfshim.dll") == h_dfshim);

    store = NULL;
    CHECK(pGetUserStore(0, NULL, &kIID_IStore, &store) == HR_OK && store != NULL);
    CHECK(read_u32_unaligned(dfshim_data + 0x10) == store_calls_before + 1u);
    enum_asm = NULL;
    pEnumAsm = (store_enum_asm_fn)(*(void ***)store)[8];
    CHECK(pEnumAsm(store, 0, NULL, &kIID_IEnumSTORE_ASSEMBLY, &enum_asm) == HR_OK && enum_asm != NULL);
    CHECK(com_release(enum_asm) == 0u);
    CHECK(com_release(store) == 0u);

    mgr = NULL;
    CHECK(pGetUserStateManager(0, NULL, &kIID_IStateManager, &mgr) == HR_OK && mgr != NULL);
    CHECK(read_u32_unaligned(dfshim_data + 0x14) == state_calls_before + 1u);
    pScavenge = (statemgr_scavenge_fn)(*(void ***)mgr)[3];
    CHECK(pScavenge(mgr, 0, &disp) == HR_OK && disp == 4u);
    CHECK(com_release(mgr) == 0u);

    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    DeleteFileA(good_dll);
    RemoveDirectoryA(good_dir);
    RemoveDirectoryA(base_dir);

    puts("PASS zero_dfshim381");
    return 0;
}
