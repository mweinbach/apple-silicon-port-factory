// Dynamic Win64 guest regression for mmdevapi.dll ordinal #14 (RVA 0x1cbc0 ->
// 0x177c0, HRESULT WINAPI ord14(void **out)) and ordinal #2 (RVA 0x15e0,
// HRESULT WINAPI ord2(void)):
//   - Absent guest System32 AUDIOSES.DLL -> HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND)
//     (0x8007007E) without mutating caller output; #2 on empty cache -> S_OK.
//   - Exclusively installs a standalone relocatable PE32+ AMD64 guest
//     System32\AUDIOSES.DLL (CREATE_NEW, never overwriting existing files)
//     exporting DllGetClassObject with real IClassFactory + IPolicyConfig COM
//     callbacks in pure RIP-relative AMD64 machine code.
//   - Verifies exact GUIDs passed to DllGetClassObject and CreateInstance:
//       * rclsid = {870af99c-171d-4f9e-af0d-e63df40c2bc9}
//       * factory riid = {00000001-0000-0000-c000-000000000046} (IID_IClassFactory)
//       * instance riid = {ca286fc3-91fd-42c3-8e9b-caafa66242e3}
//       * pUnkOuter == NULL
//   - Exercises positive (S_OK, S_FALSE, custom positive) and negative
//     (CLASS_E_CLASSNOTAVAILABLE, E_ACCESSDENIED, E_NOINTERFACE, E_OUTOFMEMORY,
//     E_POINTER) HRESULT paths across both DllGetClassObject and CreateInstance,
//     unaligned and NULL out pointers, live returned COM object methods, and
//     IClassFactory::Release on every factory acquisition.
//   - Verifies DLL cache reuse across repeated #14 calls followed by #2
//     releasing the cached module reference, clean re-activation on a later #14,
//     and idempotent #2 teardown.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define HR_OK                ((HRESULT)0x00000000L)
#define HR_FALSE             ((HRESULT)0x00000001L)
#define HR_POS_CUSTOM        ((HRESULT)0x00040123L)
#define HR_NOINTERFACE       ((HRESULT)0x80004002L)
#define HR_POINTER           ((HRESULT)0x80004003L)
#define HR_CLASSNOTAVAILABLE ((HRESULT)0x80040111L)
#define HR_ACCESSDENIED      ((HRESULT)0x80070005L)
#define HR_OUTOFMEMORY       ((HRESULT)0x8007000EL)
#define HR_MOD_NOT_FOUND     ((HRESULT)0x8007007EL)

// .data offsets (relative to AUDIOSES.DLL base + 0x3000)
#define OFF_ATTACH_COUNT  0x00u
#define OFF_DETACH_COUNT  0x04u
#define OFF_DGCO_CALLS    0x08u
#define OFF_CREATE_CALLS  0x0Cu
#define OFF_FAC_ADDREF    0x10u
#define OFF_FAC_RELEASE   0x14u
#define OFF_FAC_QI        0x18u
#define OFF_FAC_LOCK      0x1Cu
#define OFF_CFG_DGCO_HR   0x20u
#define OFF_CFG_CRE_HR    0x24u
#define OFF_CFG_TOKEN     0x28u
#define OFF_POL_PING      0x2Cu
#define OFF_SAVED_THIS    0x30u
#define OFF_SAVED_OUTER   0x38u
#define OFF_SAVED_CLSID   0x40u
#define OFF_SAVED_FIID    0x50u
#define OFF_SAVED_IIID    0x60u
#define OFF_FAC_OBJ       0xB0u
#define OFF_FAC_REF       0xB8u
#define OFF_POL_OBJ       0xE0u
#define OFF_POL_REF       0xE8u

#define POLICY_MAGIC_TOKEN 0x402A0D10u

typedef HRESULT (WINAPI *fn_mmdev_ord14)(void **out);
typedef HRESULT (WINAPI *fn_mmdev_ord2)(void);

typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *addref_fn)(void *);
typedef ULONG   (WINAPI *release_fn)(void *);
typedef HRESULT (WINAPI *policy_token_fn)(void *, uint32_t *);

_Static_assert(sizeof(GUID) == 16u, "GUID must be 16 bytes");

// Exact GUIDs verified from retail mmdevapi.dll (0x180053f60 / 0x1800536d8 / 0x180053f70)
static const GUID kCLSID_PolicyConfig =
    {0x870af99cu, 0x171du, 0x4f9eu, {0xafu, 0x0du, 0xe6u, 0x3du, 0xf4u, 0x0cu, 0x2bu, 0xc9u}};
static const GUID kIID_IClassFactory =
    {0x00000001u, 0x0000u, 0x0000u, {0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u}};
static const GUID kIID_IPolicyConfig =
    {0xca286fc3u, 0x91fdu, 0x42c3u, {0x8eu, 0x9bu, 0xcau, 0xafu, 0xa6u, 0x62u, 0x42u, 0xe3u}};
static const GUID kIID_IUnknown =
    {0x00000000u, 0x0000u, 0x0000u, {0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u}};
static const GUID kIID_Bogus =
    {0x11223344u, 0x5566u, 0x7788u, {0x99u, 0xaau, 0xbbu, 0xccu, 0xddu, 0xeeu, 0xffu, 0x00u}};

#define EXPECT(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "FAIL: line %d: %s (last error %lu)\n", \
                __LINE__, #expr, GetLastError()); \
        goto cleanup; \
    } \
} while (0)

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

static void write_i32_unaligned(void *p, int32_t v) {
    memcpy(p, &v, sizeof(v));
}

static int write_new_file_w(const wchar_t *path, const BYTE *data, DWORD len, int *created) {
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

// Build a standalone relocatable Win64 PE32+ AUDIOSES.DLL (0xC00 bytes on disk,
// 0x4000 mapped: .text @0x1000, .rdata @0x2000, .data @0x3000):
//   - Pure RIP-relative leaf AMD64 code with zero external imports.
//   - DllMain @ RVA 0x1000 records attach/detach counts and initializes
//     IClassFactory and IPolicyConfig vtables via RIP-relative LEA.
//   - Exports DllGetClassObject @ RVA 0x1100: records call count and exact
//     16-byte rclsid/riid, validates kCLSID_PolicyConfig + kIID_IClassFactory,
//     applies .data+0x20 (cfg_dgco_hr), and returns &g_factory_obj when >= 0.
//   - IClassFactory::CreateInstance @ RVA 0x12C0: records call count, this,
//     pUnkOuter, and exact 16-byte riid, validates pUnkOuter==NULL and
//     kIID_IPolicyConfig, applies .data+0x24 (cfg_create_hr), and returns
//     &g_policy_obj when >= 0.
//   - IClassFactory::Release @ RVA 0x12A0 tracks release count and refcount.
//   - IPolicyConfig object (@.data+0xE0) implements QueryInterface, AddRef,
//     Release, and slot 3 GetToken (@ RVA 0x1480).
static void build_audioses_dll(BYTE img[0xC00]) {
    memset(img, 0, 0xC00);
    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // IMAGE_FILE_MACHINE_AMD64
    put_u16(img + 0x86, 3u);      // NumberOfSections
    put_u16(img + 0x94, 240u);    // SizeOfOptionalHeader (PE32+)
    put_u16(img + 0x96, 0x2022u); // DLL | EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE

    size_t opt = 0x98;
    put_u16(img + opt + 0, 0x020Bu);          // PE32+
    put_u32(img + opt + 16, 0x1000u);         // AddressOfEntryPoint (DllMain)
    put_u64(img + opt + 24, 0x180000000ull);  // ImageBase
    put_u32(img + opt + 32, 0x1000u);         // SectionAlignment
    put_u32(img + opt + 36, 0x200u);          // FileAlignment
    put_u16(img + opt + 40, 6u);              // MajorOperatingSystemVersion
    put_u16(img + opt + 48, 6u);              // MajorSubsystemVersion
    put_u32(img + opt + 56, 0x4000u);         // SizeOfImage
    put_u32(img + opt + 60, 0x200u);          // SizeOfHeaders
    put_u16(img + opt + 68, 3u);              // Subsystem = CUI
    put_u16(img + opt + 70, 0x0040u);         // DYNAMIC_BASE
    put_u64(img + opt + 72, 0x100000ull);
    put_u64(img + opt + 80, 0x10000ull);
    put_u64(img + opt + 88, 0x100000ull);
    put_u64(img + opt + 96, 0x10000ull);
    put_u32(img + opt + 108, 16u);            // NumberOfRvaAndSizes
    // DataDirectory[0]: Export Directory @ RVA 0x2000, size 0x100
    put_u32(img + opt + 112, 0x2000u);
    put_u32(img + opt + 116, 0x100u);

    size_t sh = opt + 240u;
    // [0] .text @ RVA 0x1000, raw 0x200, size 0x600
    memcpy(img + sh, ".text", 5);
    put_u32(img + sh + 8, 0x600u);
    put_u32(img + sh + 12, 0x1000u);
    put_u32(img + sh + 16, 0x600u);
    put_u32(img + sh + 20, 0x200u);
    put_u32(img + sh + 36, 0x60000020u);
    // [1] .rdata @ RVA 0x2000, raw 0x800, size 0x200
    sh += 40u;
    memcpy(img + sh, ".rdata", 6);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x2000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0x800u);
    put_u32(img + sh + 36, 0x40000040u);
    // [2] .data @ RVA 0x3000, raw 0xA00, size 0x200
    sh += 40u;
    memcpy(img + sh, ".data", 5);
    put_u32(img + sh + 8, 0x200u);
    put_u32(img + sh + 12, 0x3000u);
    put_u32(img + sh + 16, 0x200u);
    put_u32(img + sh + 20, 0xA00u);
    put_u32(img + sh + 36, 0xC0000040u);

    // .text at raw 0x200 (RVA 0x1000): pad with int3 (0xCC).
    memset(img + 0x200, 0xCC, 0x600);

    // RVA 0x1000: DllMain
    static const BYTE code_dllmain[] = {
        0x83, 0xFA, 0x01, 0x0F, 0x85, 0xA2, 0x00, 0x00, 0x00, 0xFF, 0x05, 0xF1,
        0x1F, 0x00, 0x00, 0x48, 0x8D, 0x05, 0xEA, 0x01, 0x00, 0x00, 0x48, 0x89,
        0x05, 0x63, 0x20, 0x00, 0x00, 0x48, 0x8D, 0x05, 0x5C, 0x02, 0x00, 0x00,
        0x48, 0x89, 0x05, 0x5D, 0x20, 0x00, 0x00, 0x48, 0x8D, 0x05, 0x6E, 0x02,
        0x00, 0x00, 0x48, 0x89, 0x05, 0x57, 0x20, 0x00, 0x00, 0x48, 0x8D, 0x05,
        0x80, 0x02, 0x00, 0x00, 0x48, 0x89, 0x05, 0x51, 0x20, 0x00, 0x00, 0x48,
        0x8D, 0x05, 0x52, 0x03, 0x00, 0x00, 0x48, 0x89, 0x05, 0x4B, 0x20, 0x00,
        0x00, 0x48, 0x8D, 0x05, 0x24, 0x20, 0x00, 0x00, 0x48, 0x89, 0x05, 0x4D,
        0x20, 0x00, 0x00, 0x48, 0x8D, 0x05, 0x56, 0x03, 0x00, 0x00, 0x48, 0x89,
        0x05, 0x4F, 0x20, 0x00, 0x00, 0x48, 0x8D, 0x05, 0xC8, 0x03, 0x00, 0x00,
        0x48, 0x89, 0x05, 0x49, 0x20, 0x00, 0x00, 0x48, 0x8D, 0x05, 0xDA, 0x03,
        0x00, 0x00, 0x48, 0x89, 0x05, 0x43, 0x20, 0x00, 0x00, 0x48, 0x8D, 0x05,
        0xEC, 0x03, 0x00, 0x00, 0x48, 0x89, 0x05, 0x3D, 0x20, 0x00, 0x00, 0x48,
        0x8D, 0x05, 0x1E, 0x20, 0x00, 0x00, 0x48, 0x89, 0x05, 0x37, 0x20, 0x00,
        0x00, 0xEB, 0x0A, 0x85, 0xD2, 0x75, 0x06, 0xFF, 0x05, 0x4F, 0x1F, 0x00,
        0x00, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3,
    };
    memcpy(img + 0x200, code_dllmain, sizeof(code_dllmain));

    // RVA 0x1100: DllGetClassObject(rcx=rclsid, rdx=riid, r8=ppv)
    static const BYTE code_dgco[] = {
        0xFF, 0x05, 0x02, 0x1F, 0x00, 0x00, 0x4D, 0x85, 0xC0, 0x74, 0x7A, 0x49,
        0xC7, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0x85, 0xC9, 0x74, 0x74, 0x48,
        0x85, 0xD2, 0x74, 0x6F, 0x48, 0x8B, 0x01, 0x4C, 0x8B, 0x51, 0x08, 0x48,
        0x89, 0x05, 0x16, 0x1F, 0x00, 0x00, 0x4C, 0x89, 0x15, 0x17, 0x1F, 0x00,
        0x00, 0x4C, 0x8B, 0x1A, 0x4C, 0x8B, 0x4A, 0x08, 0x4C, 0x89, 0x1D, 0x11,
        0x1F, 0x00, 0x00, 0x4C, 0x89, 0x0D, 0x12, 0x1F, 0x00, 0x00, 0x48, 0x3B,
        0x05, 0xB3, 0x0F, 0x00, 0x00, 0x75, 0x42, 0x4C, 0x3B, 0x15, 0xB2, 0x0F,
        0x00, 0x00, 0x75, 0x39, 0x4C, 0x3B, 0x1D, 0xB1, 0x0F, 0x00, 0x00, 0x75,
        0x36, 0x4C, 0x3B, 0x0D, 0xB0, 0x0F, 0x00, 0x00, 0x75, 0x2D, 0x8B, 0x05,
        0xB0, 0x1E, 0x00, 0x00, 0x85, 0xC0, 0x78, 0x10, 0xFF, 0x05, 0x3E, 0x1F,
        0x00, 0x00, 0x4C, 0x8D, 0x15, 0x2F, 0x1F, 0x00, 0x00, 0x4D, 0x89, 0x10,
        0xC3, 0xB8, 0x03, 0x40, 0x00, 0x80, 0xC3, 0xB8, 0x57, 0x00, 0x07, 0x80,
        0xC3, 0xB8, 0x11, 0x01, 0x04, 0x80, 0xC3, 0xB8, 0x02, 0x40, 0x00, 0x80,
        0xC3,
    };
    memcpy(img + 0x300, code_dgco, sizeof(code_dgco));

    // RVA 0x1200: Factory_QueryInterface(rcx=this, rdx=riid, r8=ppv)
    static const BYTE code_fac_qi[] = {
        0xFF, 0x05, 0x12, 0x1E, 0x00, 0x00, 0x4D, 0x85, 0xC0, 0x74, 0x3D, 0x49,
        0xC7, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0x85, 0xD2, 0x74, 0x31, 0x48,
        0x8B, 0x02, 0x4C, 0x8B, 0x52, 0x08, 0x48, 0x3B, 0x05, 0x0B, 0x0F, 0x00,
        0x00, 0x75, 0x09, 0x4C, 0x3B, 0x15, 0x0A, 0x0F, 0x00, 0x00, 0x74, 0x1E,
        0x48, 0x3B, 0x05, 0xD9, 0x0E, 0x00, 0x00, 0x75, 0x09, 0x4C, 0x3B, 0x15,
        0xD8, 0x0E, 0x00, 0x00, 0x74, 0x0C, 0xB8, 0x02, 0x40, 0x00, 0x80, 0xC3,
        0xB8, 0x03, 0x40, 0x00, 0x80, 0xC3, 0xFF, 0x41, 0x08, 0x49, 0x89, 0x08,
        0x31, 0xC0, 0xC3,
    };
    memcpy(img + 0x400, code_fac_qi, sizeof(code_fac_qi));

    // RVA 0x1280: Factory_AddRef(rcx=this)
    static const BYTE code_fac_addref[] = {
        0xFF, 0x05, 0x8A, 0x1D, 0x00, 0x00, 0x8B, 0x41, 0x08, 0xFF, 0xC0, 0x89,
        0x41, 0x08, 0xC3,
    };
    memcpy(img + 0x480, code_fac_addref, sizeof(code_fac_addref));

    // RVA 0x12A0: Factory_Release(rcx=this)
    static const BYTE code_fac_rel[] = {
        0xFF, 0x05, 0x6E, 0x1D, 0x00, 0x00, 0x8B, 0x41, 0x08, 0x85, 0xC0, 0x74,
        0x05, 0xFF, 0xC8, 0x89, 0x41, 0x08, 0xC3,
    };
    memcpy(img + 0x4A0, code_fac_rel, sizeof(code_fac_rel));

    // RVA 0x12C0: Factory_CreateInstance(rcx=this, rdx=pUnkOuter, r8=riid, r9=ppv)
    static const BYTE code_fac_create[] = {
        0xFF, 0x05, 0x46, 0x1D, 0x00, 0x00, 0x48, 0x89, 0x0D, 0x63, 0x1D, 0x00,
        0x00, 0x48, 0x89, 0x15, 0x64, 0x1D, 0x00, 0x00, 0x4D, 0x85, 0xC9, 0x74,
        0x53, 0x49, 0xC7, 0x01, 0x00, 0x00, 0x00, 0x00, 0x48, 0x85, 0xD2, 0x75,
        0x4D, 0x4D, 0x85, 0xC0, 0x74, 0x42, 0x49, 0x8B, 0x00, 0x4D, 0x8B, 0x50,
        0x08, 0x48, 0x89, 0x05, 0x68, 0x1D, 0x00, 0x00, 0x4C, 0x89, 0x15, 0x69,
        0x1D, 0x00, 0x00, 0x48, 0x3B, 0x05, 0x1A, 0x0E, 0x00, 0x00, 0x75, 0x30,
        0x4C, 0x3B, 0x15, 0x19, 0x0E, 0x00, 0x00, 0x75, 0x27, 0x8B, 0x05, 0x0D,
        0x1D, 0x00, 0x00, 0x85, 0xC0, 0x78, 0x10, 0xFF, 0x05, 0xC7, 0x1D, 0x00,
        0x00, 0x4C, 0x8D, 0x15, 0xB8, 0x1D, 0x00, 0x00, 0x4D, 0x89, 0x11, 0xC3,
        0xB8, 0x03, 0x40, 0x00, 0x80, 0xC3, 0xB8, 0x10, 0x01, 0x04, 0x80, 0xC3,
        0xB8, 0x02, 0x40, 0x00, 0x80, 0xC3,
    };
    memcpy(img + 0x4C0, code_fac_create, sizeof(code_fac_create));

    // RVA 0x13A0: Factory_LockServer(rcx=this, edx=fLock)
    static const BYTE code_fac_lock[] = {
        0xFF, 0x05, 0x76, 0x1C, 0x00, 0x00, 0x31, 0xC0, 0xC3,
    };
    memcpy(img + 0x5A0, code_fac_lock, sizeof(code_fac_lock));

    // RVA 0x13C0: Policy_QueryInterface(rcx=this, rdx=riid, r8=ppv)
    static const BYTE code_pol_qi[] = {
        0x4D, 0x85, 0xC0, 0x74, 0x3D, 0x49, 0xC7, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x48, 0x85, 0xD2, 0x74, 0x31, 0x48, 0x8B, 0x02, 0x4C, 0x8B, 0x52, 0x08,
        0x48, 0x3B, 0x05, 0x51, 0x0D, 0x00, 0x00, 0x75, 0x09, 0x4C, 0x3B, 0x15,
        0x50, 0x0D, 0x00, 0x00, 0x74, 0x1E, 0x48, 0x3B, 0x05, 0x2F, 0x0D, 0x00,
        0x00, 0x75, 0x09, 0x4C, 0x3B, 0x15, 0x2E, 0x0D, 0x00, 0x00, 0x74, 0x0C,
        0xB8, 0x02, 0x40, 0x00, 0x80, 0xC3, 0xB8, 0x03, 0x40, 0x00, 0x80, 0xC3,
        0xFF, 0x41, 0x08, 0x49, 0x89, 0x08, 0x31, 0xC0, 0xC3,
    };
    memcpy(img + 0x5C0, code_pol_qi, sizeof(code_pol_qi));

    // RVA 0x1440: Policy_AddRef(rcx=this)
    static const BYTE code_pol_addref[] = {
        0x8B, 0x41, 0x08, 0xFF, 0xC0, 0x89, 0x41, 0x08, 0xC3,
    };
    memcpy(img + 0x640, code_pol_addref, sizeof(code_pol_addref));

    // RVA 0x1460: Policy_Release(rcx=this)
    static const BYTE code_pol_rel[] = {
        0x8B, 0x41, 0x08, 0x85, 0xC0, 0x74, 0x05, 0xFF, 0xC8, 0x89, 0x41, 0x08,
        0xC3,
    };
    memcpy(img + 0x660, code_pol_rel, sizeof(code_pol_rel));

    // RVA 0x1480: Policy_GetToken(rcx=this, rdx=out_u32)
    static const BYTE code_pol_token[] = {
        0x48, 0x85, 0xD2, 0x74, 0x11, 0xFF, 0x05, 0xA1, 0x1B, 0x00, 0x00, 0x8B,
        0x05, 0x97, 0x1B, 0x00, 0x00, 0x89, 0x02, 0x31, 0xC0, 0xC3, 0xB8, 0x03,
        0x40, 0x00, 0x80, 0xC3,
    };
    memcpy(img + 0x680, code_pol_token, sizeof(code_pol_token));

    // .rdata at raw 0x800 (RVA 0x2000): Export Directory
    size_t exp = 0x800;
    put_u32(img + exp + 12, 0x2040u); // Name ("AUDIOSES.DLL")
    put_u32(img + exp + 16, 1u);      // Base
    put_u32(img + exp + 20, 1u);      // NumberOfFunctions
    put_u32(img + exp + 24, 1u);      // NumberOfNames
    put_u32(img + exp + 28, 0x2028u); // AddressOfFunctions
    put_u32(img + exp + 32, 0x202Cu); // AddressOfNames
    put_u32(img + exp + 36, 0x2030u); // AddressOfNameOrdinals

    put_u32(img + 0x828, 0x1100u);    // DllGetClassObject RVA
    put_u32(img + 0x82C, 0x2050u);    // "DllGetClassObject" RVA
    put_u16(img + 0x830, 0u);         // Ordinal index 0

    static const char dll_name[] = "AUDIOSES.DLL";
    static const char exp_name[] = "DllGetClassObject";
    memcpy(img + 0x840, dll_name, sizeof(dll_name));
    memcpy(img + 0x850, exp_name, sizeof(exp_name));

    // Expected GUID constants in .rdata (RVA 0x2100..0x213F)
    memcpy(img + 0x900, &kCLSID_PolicyConfig, sizeof(GUID));
    memcpy(img + 0x910, &kIID_IClassFactory, sizeof(GUID));
    memcpy(img + 0x920, &kIID_IPolicyConfig, sizeof(GUID));
    memcpy(img + 0x930, &kIID_IUnknown, sizeof(GUID));

    // .data initial values at raw 0xA00 (RVA 0x3000)
    put_u32(img + 0xA00 + OFF_CFG_TOKEN, POLICY_MAGIC_TOKEN);
    put_u64(img + 0xA00 + OFF_SAVED_OUTER, 0xFFFFFFFFFFFFFFFFull);
}

int main(void) {
    int rc = 1;
    int created_dll = 0;
    wchar_t sys_audioses_path[MAX_PATH];
    memset(sys_audioses_path, 0, sizeof(sys_audioses_path));

    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    EXPECT(k32 != NULL && is_port_builtin(k32));

    HMODULE mmdevapi = LoadLibraryA("mmdevapi.dll");
    EXPECT(mmdevapi != NULL && is_port_builtin(mmdevapi));

    fn_mmdev_ord14 pOrd14 =
        (fn_mmdev_ord14)(void *)GetProcAddress(mmdevapi, MAKEINTRESOURCEA(14));
    fn_mmdev_ord2 pOrd2 =
        (fn_mmdev_ord2)(void *)GetProcAddress(mmdevapi, MAKEINTRESOURCEA(2));
    EXPECT(pOrd14 != NULL && pOrd2 != NULL);
    EXPECT((void *)pOrd14 != (void *)pOrd2);

    // Resolve private guest System32\AUDIOSES.DLL and refuse to overwrite.
    wchar_t sys_dir[MAX_PATH];
    memset(sys_dir, 0, sizeof(sys_dir));
    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    EXPECT(sys_len > 0 && sys_len < MAX_PATH - 20u);

    size_t pos = (size_t)sys_len;
    memcpy(sys_audioses_path, sys_dir, pos * sizeof(wchar_t));
    if (sys_audioses_path[pos - 1u] != L'\\') {
        sys_audioses_path[pos++] = L'\\';
    }
    static const wchar_t k_dll_leaf[] = L"AUDIOSES.DLL";
    memcpy(sys_audioses_path + pos, k_dll_leaf, sizeof(k_dll_leaf));

    EXPECT(GetFileAttributesW(sys_audioses_path) == INVALID_FILE_ATTRIBUTES);

    // 1. Missing AUDIOSES.DLL: #2 is a clean S_OK no-op, #14 fails with
    //    HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND) without clobbering *out.
    void *sentinel = (void *)(uintptr_t)0xDEADBEEFull;
    void *out = sentinel;
    EXPECT(GetModuleHandleW(L"AUDIOSES.DLL") == NULL);
    EXPECT(pOrd2() == HR_OK);
    EXPECT(pOrd14(&out) == HR_MOD_NOT_FOUND);
    EXPECT(out == sentinel);
    EXPECT(GetModuleHandleW(L"AUDIOSES.DLL") == NULL);

    // 2. Exclusively stage synthetic PE32+ AMD64 AUDIOSES.DLL in guest System32.
    BYTE pe_buf[0xC00];
    build_audioses_dll(pe_buf);
    EXPECT(write_new_file_w(sys_audioses_path, pe_buf, (DWORD)sizeof(pe_buf), &created_dll));

    // 3. First positive #14 call: loads & caches System32\AUDIOSES.DLL, invokes
    //    DllGetClassObject(CLSID_PolicyConfig, IID_IClassFactory) -> CreateInstance(
    //    NULL, IID_IPolicyConfig) -> IClassFactory::Release, returns live COM object.
    out = sentinel;
    EXPECT(pOrd14(&out) == HR_OK);

    HMODULE h_ses = GetModuleHandleW(L"AUDIOSES.DLL");
    EXPECT(h_ses != NULL && !is_port_builtin(h_ses));
    EXPECT((BYTE *)(void *)GetProcAddress(h_ses, "DllGetClassObject") == (BYTE *)h_ses + 0x1100);

    BYTE *ses_data = (BYTE *)h_ses + 0x3000;
    EXPECT(out == (void *)(ses_data + OFF_POL_OBJ));
    EXPECT(read_u32_unaligned(ses_data + OFF_ATTACH_COUNT) == 1u);
    EXPECT(read_u32_unaligned(ses_data + OFF_DETACH_COUNT) == 0u);
    EXPECT(read_u32_unaligned(ses_data + OFF_DGCO_CALLS) == 1u);
    EXPECT(read_u32_unaligned(ses_data + OFF_CREATE_CALLS) == 1u);
    EXPECT(read_u64_unaligned(ses_data + OFF_SAVED_THIS) == (uint64_t)(uintptr_t)(ses_data + OFF_FAC_OBJ));
    EXPECT(read_u64_unaligned(ses_data + OFF_SAVED_OUTER) == 0ull);
    EXPECT(memcmp(ses_data + OFF_SAVED_CLSID, &kCLSID_PolicyConfig, sizeof(GUID)) == 0);
    EXPECT(memcmp(ses_data + OFF_SAVED_FIID, &kIID_IClassFactory, sizeof(GUID)) == 0);
    EXPECT(memcmp(ses_data + OFF_SAVED_IIID, &kIID_IPolicyConfig, sizeof(GUID)) == 0);

    uint32_t fac_rel = read_u32_unaligned(ses_data + OFF_FAC_RELEASE);
    uint32_t fac_extra = read_u32_unaligned(ses_data + OFF_FAC_ADDREF) +
                         read_u32_unaligned(ses_data + OFF_FAC_QI);
    EXPECT(fac_rel == 1u + fac_extra);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_REF) == 0u);
    EXPECT(read_u32_unaligned(ses_data + OFF_POL_REF) == 1u);

    // Exercise returned COM object methods (QI, AddRef, Release, slot 3 GetToken).
    EXPECT(com_addref(out) == 2u);
    void *unk = NULL;
    EXPECT(com_qi(out, &kIID_IUnknown, &unk) == HR_OK && unk == out);
    void *pol2 = NULL;
    EXPECT(com_qi(out, &kIID_IPolicyConfig, &pol2) == HR_OK && pol2 == out);
    void *bogus = sentinel;
    EXPECT(com_qi(out, &kIID_Bogus, &bogus) == HR_NOINTERFACE && bogus == NULL);

    policy_token_fn pGetToken = (policy_token_fn)(*(void ***)out)[3];
    uint32_t tok = 0u;
    EXPECT(pGetToken(out, &tok) == HR_OK && tok == POLICY_MAGIC_TOKEN);
    EXPECT(read_u32_unaligned(ses_data + OFF_POL_PING) == 1u);
    EXPECT(pGetToken(out, NULL) == HR_POINTER);
    EXPECT(com_release(pol2) == 3u);
    EXPECT(com_release(unk) == 2u);
    EXPECT(com_release(out) == 1u);
    EXPECT(com_release(out) == 0u);
    EXPECT(read_u32_unaligned(ses_data + OFF_POL_REF) == 0u);

    // 4. Positive non-zero HRESULTs reuse the cached DLL and propagate verbatim.
    // 4a. DllGetClassObject -> S_OK, CreateInstance -> S_FALSE.
    write_i32_unaligned(ses_data + OFF_CFG_DGCO_HR, HR_OK);
    write_i32_unaligned(ses_data + OFF_CFG_CRE_HR, HR_FALSE);
    uint32_t rel_before = read_u32_unaligned(ses_data + OFF_FAC_RELEASE);
    out = sentinel;
    EXPECT(pOrd14(&out) == HR_FALSE);
    EXPECT(out == (void *)(ses_data + OFF_POL_OBJ));
    EXPECT(read_u32_unaligned(ses_data + OFF_DGCO_CALLS) == 2u);
    EXPECT(read_u32_unaligned(ses_data + OFF_CREATE_CALLS) == 2u);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_RELEASE) > rel_before);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_REF) == 0u);
    EXPECT(com_release(out) == 0u);

    // 4b. DllGetClassObject -> S_FALSE (SUCCEEDED), CreateInstance -> custom positive.
    write_i32_unaligned(ses_data + OFF_CFG_DGCO_HR, HR_FALSE);
    write_i32_unaligned(ses_data + OFF_CFG_CRE_HR, HR_POS_CUSTOM);
    rel_before = read_u32_unaligned(ses_data + OFF_FAC_RELEASE);
    out = sentinel;
    EXPECT(pOrd14(&out) == HR_POS_CUSTOM);
    EXPECT(out == (void *)(ses_data + OFF_POL_OBJ));
    EXPECT(read_u32_unaligned(ses_data + OFF_DGCO_CALLS) == 3u);
    EXPECT(read_u32_unaligned(ses_data + OFF_CREATE_CALLS) == 3u);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_RELEASE) > rel_before);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_REF) == 0u);
    EXPECT(com_release(out) == 0u);

    // 5. Negative HRESULTs from DllGetClassObject skip CreateInstance & keep *out intact.
    write_i32_unaligned(ses_data + OFF_CFG_DGCO_HR, HR_CLASSNOTAVAILABLE);
    write_i32_unaligned(ses_data + OFF_CFG_CRE_HR, HR_OK);
    rel_before = read_u32_unaligned(ses_data + OFF_FAC_RELEASE);
    out = sentinel;
    EXPECT(pOrd14(&out) == HR_CLASSNOTAVAILABLE);
    EXPECT(out == sentinel);
    EXPECT(read_u32_unaligned(ses_data + OFF_DGCO_CALLS) == 4u);
    EXPECT(read_u32_unaligned(ses_data + OFF_CREATE_CALLS) == 3u);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_RELEASE) == rel_before);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_REF) == 0u);

    write_i32_unaligned(ses_data + OFF_CFG_DGCO_HR, HR_ACCESSDENIED);
    out = sentinel;
    EXPECT(pOrd14(&out) == HR_ACCESSDENIED);
    EXPECT(out == sentinel);
    EXPECT(read_u32_unaligned(ses_data + OFF_DGCO_CALLS) == 5u);
    EXPECT(read_u32_unaligned(ses_data + OFF_CREATE_CALLS) == 3u);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_RELEASE) == rel_before);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_REF) == 0u);

    // 6. Negative HRESULTs from CreateInstance still release the class factory.
    write_i32_unaligned(ses_data + OFF_CFG_DGCO_HR, HR_OK);
    write_i32_unaligned(ses_data + OFF_CFG_CRE_HR, HR_NOINTERFACE);
    rel_before = read_u32_unaligned(ses_data + OFF_FAC_RELEASE);
    out = sentinel;
    EXPECT(pOrd14(&out) == HR_NOINTERFACE);
    EXPECT(out == NULL);
    EXPECT(read_u32_unaligned(ses_data + OFF_DGCO_CALLS) == 6u);
    EXPECT(read_u32_unaligned(ses_data + OFF_CREATE_CALLS) == 4u);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_RELEASE) > rel_before);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_REF) == 0u);

    write_i32_unaligned(ses_data + OFF_CFG_CRE_HR, HR_OUTOFMEMORY);
    rel_before = read_u32_unaligned(ses_data + OFF_FAC_RELEASE);
    out = sentinel;
    EXPECT(pOrd14(&out) == HR_OUTOFMEMORY);
    EXPECT(out == NULL);
    EXPECT(read_u32_unaligned(ses_data + OFF_DGCO_CALLS) == 7u);
    EXPECT(read_u32_unaligned(ses_data + OFF_CREATE_CALLS) == 5u);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_RELEASE) > rel_before);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_REF) == 0u);

    // 7. Unaligned and NULL out pointers while cached.
    write_i32_unaligned(ses_data + OFF_CFG_DGCO_HR, HR_OK);
    write_i32_unaligned(ses_data + OFF_CFG_CRE_HR, HR_OK);
    BYTE raw_out[16];
    memset(raw_out, 0x55, sizeof(raw_out));
    void **unaligned_out = (void **)(void *)(raw_out + 3);
    rel_before = read_u32_unaligned(ses_data + OFF_FAC_RELEASE);
    EXPECT(pOrd14(unaligned_out) == HR_OK);
    void *obj = NULL;
    memcpy(&obj, unaligned_out, sizeof(obj));
    EXPECT(obj == (void *)(ses_data + OFF_POL_OBJ));
    EXPECT(raw_out[0] == 0x55 && raw_out[2] == 0x55 && raw_out[11] == 0x55 && raw_out[15] == 0x55);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_RELEASE) > rel_before);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_REF) == 0u);
    EXPECT(com_release(obj) == 0u);

    EXPECT(pOrd14(NULL) == HR_POINTER);
    EXPECT(read_u32_unaligned(ses_data + OFF_FAC_REF) == 0u);

    // 8. Cache reuse check + #2 releases cached AUDIOSES.DLL handle.
    EXPECT(GetModuleHandleW(L"AUDIOSES.DLL") == h_ses);
    EXPECT(read_u32_unaligned(ses_data + OFF_ATTACH_COUNT) == 1u);
    uint32_t dgco_before_teardown = read_u32_unaligned(ses_data + OFF_DGCO_CALLS);
    uint32_t create_before_teardown = read_u32_unaligned(ses_data + OFF_CREATE_CALLS);

    EXPECT(pOrd2() == HR_OK);
    // All repeated #14 calls shared a single cached ref, so one #2 drops it to 0.
    EXPECT(GetModuleHandleW(L"AUDIOSES.DLL") == NULL);
    SetLastError(0u);
    EXPECT(!FreeLibrary(h_ses) && GetLastError() == ERROR_MOD_NOT_FOUND);
    // Repeated #2 on cleared cache stays S_OK.
    EXPECT(pOrd2() == HR_OK);
    EXPECT(GetModuleHandleW(L"AUDIOSES.DLL") == NULL);

    // 9. Re-activation after #2 re-populates the cache cleanly; second #2 clears it.
    out = sentinel;
    EXPECT(pOrd14(&out) == HR_OK);
    HMODULE h_ses2 = GetModuleHandleW(L"AUDIOSES.DLL");
    EXPECT(h_ses2 != NULL && !is_port_builtin(h_ses2));
    BYTE *ses_data2 = (BYTE *)h_ses2 + 0x3000;
    EXPECT(out == (void *)(ses_data2 + OFF_POL_OBJ));
    EXPECT(read_u32_unaligned(ses_data2 + OFF_FAC_REF) == 0u);
    if (h_ses2 == h_ses) {
        EXPECT(read_u32_unaligned(ses_data2 + OFF_DGCO_CALLS) == dgco_before_teardown + 1u);
        EXPECT(read_u32_unaligned(ses_data2 + OFF_CREATE_CALLS) == create_before_teardown + 1u);
    } else {
        EXPECT(read_u32_unaligned(ses_data2 + OFF_DGCO_CALLS) == 1u);
        EXPECT(read_u32_unaligned(ses_data2 + OFF_CREATE_CALLS) == 1u);
    }
    tok = 0u;
    pGetToken = (policy_token_fn)(*(void ***)out)[3];
    EXPECT(pGetToken(out, &tok) == HR_OK && tok == POLICY_MAGIC_TOKEN);
    EXPECT(com_release(out) == 0u);

    EXPECT(pOrd2() == HR_OK);
    EXPECT(GetModuleHandleW(L"AUDIOSES.DLL") == NULL);

    rc = 0;

cleanup:
    if (created_dll && sys_audioses_path[0]) {
        DeleteFileW(sys_audioses_path);
    }
    if (rc == 0) {
        puts("PASS zero_activate402");
    }
    return rc;
}
