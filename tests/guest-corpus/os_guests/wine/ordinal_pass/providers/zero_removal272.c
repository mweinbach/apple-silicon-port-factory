// Win64 guest test for win32u WDDM process device-removal support syscall:
//   - NtGdiDdDDISetProcessDeviceRemovalSupport (const BOOLEAN *, 1 B read-only)
// Verified against Windows 11 10.0.26100.863 dxgkrnl.sys (RVA 0x3f37a0) and
// dxgi.dll!DXGIDeclareAdapterRemovalSupport, exercising real guest consumers:
//   - NtGdiDdDDIGetProcessDeviceRemovalSupport
//   - dxgi.dll!DXGIDeclareAdapterRemovalSupport
//   - NtGdiDdDDICreateDevice / NtGdiDdDDIDestroyDevice
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);
typedef LONG (WINAPI *KmtConstFn)(const void *);
typedef HRESULT (WINAPI *DeclareRemovalFn)(void);

#define UNSUCCESSFUL_ST           ((LONG)0xc0000001)
#define INVALID_HANDLE_ST         ((LONG)0xc0000008)
#define INVALID_PARAM_ST          ((LONG)0xc000000d)
#define ALREADY_INITIALIZED_ST    ((LONG)0xc0000510)
#define DXGI_ERR_INVALID_CALL     ((HRESULT)0x887a0001)
#define DXGI_ERR_ALREADY_EXISTS   ((HRESULT)0x887a0036)

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var != NULL)

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} AdapterInfo;

typedef struct {
    UINT count;
    AdapterInfo *items;
} EnumAdapters2Desc;

typedef struct {
    union {
        UINT adapter;
        void *pointer;
    };
    UINT flags;
    UINT device;
    void *commands;
    UINT size;
    void *allocations;
    UINT count;
    void *patches;
    UINT entries;
} CreateDeviceDesc;

typedef struct {
    HANDLE hProcess;
    LUID AdapterLuid;
    BYTE Support;
    BYTE Pad[7];
} GetProcessDeviceRemovalSupportDesc;

_Static_assert(sizeof(AdapterInfo) == 20, "D3DKMT_ADAPTERINFO size");
_Static_assert(sizeof(EnumAdapters2Desc) == 16, "D3DKMT_ENUMADAPTERS2 size");
_Static_assert(sizeof(CreateDeviceDesc) == 64, "D3DKMT_CREATEDEVICE size");
_Static_assert(sizeof(GetProcessDeviceRemovalSupportDesc) == 24, "D3DKMT_GETPROCESSDEVICEREMOVALSUPPORT size");
_Static_assert(offsetof(GetProcessDeviceRemovalSupportDesc, AdapterLuid) == 8, "AdapterLuid offset");
_Static_assert(offsetof(GetProcessDeviceRemovalSupportDesc, Support) == 16, "Support offset");

static LONG query_support_unaligned(
    KmtFn get_removal,
    HANDLE process,
    LUID luid,
    BYTE *support_out
) {
    BYTE raw[26];
    memset(raw, 0x5a, sizeof(raw));
    GetProcessDeviceRemovalSupportDesc pkt;
    pkt.hProcess = process;
    pkt.AdapterLuid = luid;
    pkt.Support = 0xa5;
    memset(pkt.Pad, 0xc3, sizeof(pkt.Pad));
    memcpy(raw + 1, &pkt, sizeof(pkt));

    LONG st = get_removal(raw + 1);
    CHECK(raw[0] == 0x5a && raw[25] == 0x5a);
    memcpy(&pkt, raw + 1, sizeof(pkt));
    for (size_t i = 0; i < sizeof(pkt.Pad); i++) {
        CHECK(pkt.Pad[i] == 0xc3);
    }
    *support_out = pkt.Support;
    return st;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE dxgi = LoadLibraryW(L"dxgi.dll");
    CHECK(win32u != NULL && dxgi != NULL);
    CHECK(is_port_builtin(win32u) && is_port_builtin(dxgi));

    GET(win32u, KmtConstFn, set_removal, NtGdiDdDDISetProcessDeviceRemovalSupport);
    GET(win32u, KmtFn, get_removal, NtGdiDdDDIGetProcessDeviceRemovalSupport);
    GET(win32u, KmtFn, enum2, NtGdiDdDDIEnumAdapters2);
    GET(win32u, KmtFn, close_adapter, NtGdiDdDDICloseAdapter);
    GET(win32u, KmtFn, create_device, NtGdiDdDDICreateDevice);
    GET(win32u, KmtFn, destroy_device, NtGdiDdDDIDestroyDevice);
    GET(dxgi, DeclareRemovalFn, declare_removal, DXGIDeclareAdapterRemovalSupport);

    // Prepare a PAGE_READONLY page immediately followed by a PAGE_NOACCESS guard page.
    // Putting the 1-byte BOOLEAN at pages + 0x3fff verifies exact 1-byte read-only capture.
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    pages[0x3fff] = 0x00; // FALSE -> transitions Unset -> Disabled
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages, 0x4000, PAGE_READONLY, &old_prot) != 0);
    CHECK(VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old_prot) != 0);

    // 1. Unset state: invalid/unmapped pointers fail with STATUS_INVALID_PARAMETER
    //    without mutating state or clobbering LastError.
    SetLastError(0x7272u);
    CHECK(set_removal(NULL) == INVALID_PARAM_ST);
    CHECK(set_removal((const void *)(uintptr_t)0x1000u) == INVALID_PARAM_ST);
    CHECK(set_removal(pages + 0x4000) == INVALID_PARAM_ST);
    CHECK(get_removal(NULL) == INVALID_PARAM_ST);
    CHECK(GetLastError() == 0x7272u);

    AdapterInfo adapter_info;
    memset(&adapter_info, 0, sizeof(adapter_info));
    EnumAdapters2Desc e2 = { 1, &adapter_info };
    CHECK(enum2(&e2) == 0 && e2.count <= 1);
    CHECK(GetLastError() == 0x7272u);

    if (e2.count == 1) {
        BYTE support = 0;
        CHECK(query_support_unaligned(
                  get_removal,
                  (HANDLE)(uintptr_t)0xdeadbeefu,
                  adapter_info.luid,
                  &support) == INVALID_HANDLE_ST);
        CHECK(support == 0xa5);

        CHECK(query_support_unaligned(
                  get_removal,
                  GetCurrentProcess(),
                  adapter_info.luid,
                  &support) == 0);
        CHECK(support == 1);

        CHECK(query_support_unaligned(
                  get_removal,
                  NULL,
                  adapter_info.luid,
                  &support) == 0);
        CHECK(support == 1);
        CHECK(GetLastError() == 0x7272u);
    }

    // 2. Exact 1-byte PAGE_READONLY boundary capture transitions Unset -> Disabled.
    CHECK(set_removal(pages + 0x3fff) == 0);
    CHECK(GetLastError() == 0x7272u);

    // 3. Disabled state before device creation:
    //    - Pointer probe still precedes STATUS_ALREADY_INITIALIZED.
    //    - Valid TRUE/FALSE calls return STATUS_ALREADY_INITIALIZED (0xc0000510).
    //    - dxgi!DXGIDeclareAdapterRemovalSupport sees Disabled as already specified
    //      and returns DXGI_ERROR_ALREADY_EXISTS (0x887a0036).
    CHECK(set_removal(NULL) == INVALID_PARAM_ST);
    CHECK(set_removal(pages + 0x4000) == INVALID_PARAM_ST);

    BYTE val_one = 1;
    BYTE val_nonzero = 0x55;
    BYTE val_zero = 0;
    CHECK(set_removal(&val_one) == ALREADY_INITIALIZED_ST);
    CHECK(set_removal(&val_nonzero) == ALREADY_INITIALIZED_ST);
    CHECK(set_removal(&val_zero) == ALREADY_INITIALIZED_ST);
    CHECK(declare_removal() == DXGI_ERR_ALREADY_EXISTS);
    CHECK(GetLastError() == 0x7272u);

    if (e2.count == 1) {
        BYTE support = 0;
        // Still no live device on adapter -> removal remains safe (Support == 1).
        CHECK(query_support_unaligned(
                  get_removal,
                  GetCurrentProcess(),
                  adapter_info.luid,
                  &support) == 0);
        CHECK(support == 1);

        // 4. Create a live KMT device on the adapter:
        //    - Disabled + live device reports Support == 0.
        //    - created_device check precedes both pointer capture and ALREADY_INITIALIZED,
        //      returning STATUS_UNSUCCESSFUL (0xc0000001) / DXGI_ERROR_INVALID_CALL.
        CreateDeviceDesc dev;
        memset(&dev, 0, sizeof(dev));
        dev.adapter = adapter_info.handle;
        CHECK(create_device(&dev) == 0 && dev.device != 0);

        CHECK(query_support_unaligned(
                  get_removal,
                  GetCurrentProcess(),
                  adapter_info.luid,
                  &support) == 0);
        CHECK(support == 0);

        CHECK(set_removal(&val_one) == UNSUCCESSFUL_ST);
        CHECK(set_removal(&val_zero) == UNSUCCESSFUL_ST);
        CHECK(set_removal(NULL) == UNSUCCESSFUL_ST);
        CHECK(set_removal(pages + 0x4000) == UNSUCCESSFUL_ST);
        CHECK(declare_removal() == DXGI_ERR_INVALID_CALL);
        CHECK(GetLastError() == 0x7272u);

        // 5. Destroy the live KMT device:
        //    - No live device remains -> GetProcessDeviceRemovalSupport returns Support == 1.
        //    - created_device remains permanently true -> Set / DXGI still return
        //      STATUS_UNSUCCESSFUL / DXGI_ERROR_INVALID_CALL.
        CHECK(destroy_device(&dev.device) == 0);
        CHECK(query_support_unaligned(
                  get_removal,
                  GetCurrentProcess(),
                  adapter_info.luid,
                  &support) == 0);
        CHECK(support == 1);

        CHECK(set_removal(&val_one) == UNSUCCESSFUL_ST);
        CHECK(set_removal(NULL) == UNSUCCESSFUL_ST);
        CHECK(declare_removal() == DXGI_ERR_INVALID_CALL);
        CHECK(GetLastError() == 0x7272u);

        CHECK(close_adapter(&adapter_info.handle) == 0);
    }

    CHECK(GetLastError() == 0x7272u);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE) != 0);

    puts("PASS zero_removal272");
    return 0;
}
