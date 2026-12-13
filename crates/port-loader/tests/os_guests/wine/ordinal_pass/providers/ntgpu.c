// Win32u guest-local WDDM adapter enumeration (EnumAdapters3) and exclusive
// VidPN ownership query (CheckExclusiveOwnership).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);
typedef BYTE (WINAPI *CheckExclusiveFn)(void);

#define INVALID ((LONG)0xc000000d)
#define BUFFER_TOO_SMALL ((LONG)0xc0000023)

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} AdapterInfo;

typedef struct {
    UINT64 filter;
    UINT count;
    AdapterInfo *items;
} EnumAdapters3;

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
    UINT device;
    UINT *types;
    UINT *sources;
    UINT count;
} VidPnOwnerDesc;

_Static_assert(sizeof(AdapterInfo) == 20, "D3DKMT_ADAPTERINFO size");
_Static_assert(sizeof(EnumAdapters3) == 24, "D3DKMT_ENUMADAPTERS3 size");
_Static_assert(offsetof(EnumAdapters3, count) == 8, "NumAdapters offset");
_Static_assert(offsetof(EnumAdapters3, items) == 16, "pAdapters offset");
_Static_assert(sizeof(CreateDeviceDesc) == 64 && sizeof(VidPnOwnerDesc) == 32, "KMT sizes");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u);

    KmtFn enum3 = (KmtFn)(void *)GetProcAddress(win32u, "NtDxgkEnumAdapters3");
    CheckExclusiveFn check_exclusive =
        (CheckExclusiveFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICheckExclusiveOwnership");
    KmtFn close_adapter = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICloseAdapter");
    KmtFn create_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateDevice");
    KmtFn destroy_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyDevice");
    KmtFn set_owner = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISetVidPnSourceOwner");
    CHECK(enum3 && check_exclusive && close_adapter && create_device && destroy_device && set_owner);

    SetLastError(0x3141);
    CHECK(enum3(NULL) == INVALID);
    CHECK(check_exclusive() == 0);
    CHECK(GetLastError() == 0x3141);

    BYTE desc_raw[26];
    memset(desc_raw, 0x5a, sizeof(desc_raw));
    EnumAdapters3 desc = {0};
    desc.filter = 1ULL << 3;
    desc.count = 0x11223344;
    memcpy(desc_raw + 1, &desc, sizeof(desc));
    CHECK(enum3(desc_raw + 1) == INVALID);
    memcpy(&desc, desc_raw + 1, sizeof(desc));
    CHECK(desc.count == 0x11223344 && desc_raw[0] == 0x5a && desc_raw[25] == 0x5a);

    desc.filter = 1ULL << 63;
    memcpy(desc_raw + 1, &desc, sizeof(desc));
    CHECK(enum3(desc_raw + 1) == INVALID);

    // Count query (pAdapters == NULL) succeeds with capacity hint.
    memset(desc_raw, 0x5a, sizeof(desc_raw));
    desc.filter = 0;
    desc.count = 0;
    desc.items = NULL;
    memcpy(desc_raw + 1, &desc, sizeof(desc));
    CHECK(enum3(desc_raw + 1) == 0);
    memcpy(&desc, desc_raw + 1, sizeof(desc));
    CHECK(desc.count >= 1 && desc_raw[0] == 0x5a && desc_raw[25] == 0x5a);

    // Output overlapping the 24-byte descriptor is rejected.
    desc.count = 1;
    desc.items = (AdapterInfo *)(void *)(desc_raw + 21);
    memcpy(desc_raw + 1, &desc, sizeof(desc));
    CHECK(enum3(desc_raw + 1) == INVALID);

    // Unaligned D3DKMT_ADAPTERINFO output with zero capacity returns BUFFER_TOO_SMALL
    // when an adapter exists, without touching output bytes.
    BYTE info_raw[22];
    memset(info_raw, 0x6b, sizeof(info_raw));
    desc.filter = 0;
    desc.count = 0;
    desc.items = (AdapterInfo *)(void *)(info_raw + 1);
    memcpy(desc_raw + 1, &desc, sizeof(desc));
    LONG zero_status = enum3(desc_raw + 1);
    CHECK(zero_status == BUFFER_TOO_SMALL || zero_status == 0);
    if (zero_status == BUFFER_TOO_SMALL) {
        for (size_t i = 0; i < sizeof(info_raw); i++) {
            CHECK(info_raw[i] == 0x6b);
        }

        const UINT64 filters[] = {0, 1, 2, 4, 7};
        UINT saved_adapter = 0;
        UINT saved_sources = 0;
        for (size_t i = 0; i < sizeof(filters) / sizeof(filters[0]); i++) {
            memset(info_raw, 0x6b, sizeof(info_raw));
            desc.filter = filters[i];
            desc.count = 1;
            desc.items = (AdapterInfo *)(void *)(info_raw + 1);
            memcpy(desc_raw + 1, &desc, sizeof(desc));
            CHECK(enum3(desc_raw + 1) == 0);
            memcpy(&desc, desc_raw + 1, sizeof(desc));
            AdapterInfo info = {0};
            memcpy(&info, info_raw + 1, sizeof(info));
            CHECK(desc.count == 1 && info.handle != 0 && !info.precise);
            CHECK((info.luid.LowPart | info.luid.HighPart) != 0);
            CHECK(info_raw[0] == 0x6b && info_raw[21] == 0x6b);
            if (i + 1 < sizeof(filters) / sizeof(filters[0])) {
                CHECK(close_adapter(&info.handle) == 0);
                CHECK(close_adapter(&info.handle) == INVALID);
            } else {
                saved_adapter = info.handle;
                saved_sources = info.sources;
            }
        }

        CHECK(saved_adapter != 0);
        if (saved_sources > 0) {
            CreateDeviceDesc dev = {0};
            dev.adapter = saved_adapter;
            CHECK(create_device(&dev) == 0 && dev.device != 0);

            UINT mode = 4; // D3DKMT_VIDPNSOURCEOWNER_EMULATED
            UINT source = 0;
            VidPnOwnerDesc own = {dev.device, &mode, &source, 1};
            CHECK(set_owner(&own) == 0);
            CHECK(check_exclusive() == 0);

            mode = 0; // UNOWNED
            CHECK(set_owner(&own) == 0);
            mode = 2; // D3DKMT_VIDPNSOURCEOWNER_EXCLUSIVE
            CHECK(set_owner(&own) == 0);
            CHECK(check_exclusive() == 1);

            CHECK(destroy_device(&dev.device) == 0);
            CHECK(check_exclusive() == 0);
        }
        CHECK(close_adapter(&saved_adapter) == 0);
        CHECK(close_adapter(&saved_adapter) == INVALID);
    }

    CHECK(GetLastError() == 0x3141);
    puts("PASS ntgpu");
    return 0;
}
