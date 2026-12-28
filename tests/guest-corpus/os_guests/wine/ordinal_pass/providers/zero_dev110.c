// Verified Win64 dynamic guest test for retail-verified setupapi.dll export:
//   ShouldDeviceBeExcluded (retail pSetupShouldDeviceBeExcluded).
// Strictly guest-local: removes temporary guest INF files and temporary guest
// devnodes before exiting.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#define PAGE_STRIDE     0x4000u
#define INF_STYLE_WIN4  2u
#define CR_SUCCESS      0u
#define CM_DRP_HARDWAREID 2u

typedef struct {
    DWORD     cbSize;
    BYTE      ClassGuid[16];
    DWORD     DevInst;
    ULONG_PTR Reserved;
} SP_DEVINFO_DATA_W64;

_Static_assert(sizeof(SP_DEVINFO_DATA_W64) == 32, "SP_DEVINFO_DATA_W64 size");
_Static_assert(offsetof(SP_DEVINFO_DATA_W64, DevInst) == 20, "DevInst offset");

typedef BOOL   (WINAPI *ShouldDeviceBeExcludedFn)(PCWSTR, HANDLE, PBOOL);
typedef HANDLE (WINAPI *SetupOpenInfFileWFn)(PCWSTR, PCWSTR, DWORD, PUINT);
typedef BOOL   (WINAPI *SetupOpenAppendInfFileWFn)(PCWSTR, HANDLE, PUINT);
typedef VOID   (WINAPI *SetupCloseInfFileFn)(HANDLE);

typedef HANDLE (WINAPI *SetupDiCreateDeviceInfoListFn)(const BYTE *, HWND);
typedef BOOL   (WINAPI *SetupDiCreateDeviceInfoWFn)(HANDLE, PCWSTR, const BYTE *, PCWSTR, HWND, DWORD, void *);
typedef BOOL   (WINAPI *SetupDiRegisterDeviceInfoFn)(HANDLE, void *, DWORD, uintptr_t, PVOID, void *);
typedef BOOL   (WINAPI *SetupDiRemoveDeviceFn)(HANDLE, const void *);
typedef BOOL   (WINAPI *SetupDiDestroyDeviceInfoListFn)(HANDLE);
typedef DWORD  (WINAPI *CM_Set_DevNode_Registry_PropertyWFn)(DWORD, DWORD, const void *, DWORD, DWORD);
typedef DWORD  (WINAPI *CM_Get_DevNode_Registry_PropertyWFn)(DWORD, DWORD, PDWORD, PVOID, PDWORD, DWORD);

static int write_temp_text(const WCHAR *path, const char *text) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return -1;
    }
    DWORD len = (DWORD)strlen(text);
    DWORD written = 0;
    BOOL ok = WriteFile(h, text, len, &written, NULL);
    CloseHandle(h);
    return (ok && written == len) ? 0 : -1;
}

static void make_temp_path(WCHAR *out, size_t cap, const WCHAR *dir, DWORD pid, const WCHAR *tag) {
    swprintf(out, cap, L"%lsdev110_%lu_%ls.inf", dir, (unsigned long)pid, tag);
}

int main(void) {
    HMODULE setupapi = LoadLibraryA("setupapi.dll");
    CHECK(setupapi != NULL);

    BIND(setupapi, ShouldDeviceBeExcluded, ShouldDeviceBeExcludedFn);
    BIND(setupapi, SetupOpenInfFileW, SetupOpenInfFileWFn);
    BIND(setupapi, SetupOpenAppendInfFileW, SetupOpenAppendInfFileWFn);
    BIND(setupapi, SetupCloseInfFile, SetupCloseInfFileFn);
    BIND(setupapi, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoListFn);
    BIND(setupapi, SetupDiCreateDeviceInfoW, SetupDiCreateDeviceInfoWFn);
    BIND(setupapi, SetupDiRegisterDeviceInfo, SetupDiRegisterDeviceInfoFn);
    BIND(setupapi, SetupDiRemoveDevice, SetupDiRemoveDeviceFn);
    BIND(setupapi, SetupDiDestroyDeviceInfoList, SetupDiDestroyDeviceInfoListFn);
    BIND(setupapi, CM_Set_DevNode_Registry_PropertyW, CM_Set_DevNode_Registry_PropertyWFn);
    BIND(setupapi, CM_Get_DevNode_Registry_PropertyW, CM_Get_DevNode_Registry_PropertyWFn);

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64u);
    DWORD pid = GetCurrentProcessId();

    WCHAR p_main[MAX_PATH], p_append[MAX_PATH], p_nocf[MAX_PATH], p_wild[MAX_PATH], p_wild_arch[MAX_PATH];
    make_temp_path(p_main, MAX_PATH, temp_dir, pid, L"main");
    make_temp_path(p_append, MAX_PATH, temp_dir, pid, L"append");
    make_temp_path(p_nocf, MAX_PATH, temp_dir, pid, L"nocf");
    make_temp_path(p_wild, MAX_PATH, temp_dir, pid, L"wild");
    make_temp_path(p_wild_arch, MAX_PATH, temp_dir, pid, L"wild_arch");

    CHECK(write_temp_text(
        p_main,
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "[ControlFlags]\r\n"
        "ExcludeFromSelect\r\n"
        "ExcludeFromSelect = PCI\\VEN_1111&DEV_0001, %StringDev%\r\n"
        "ExcludeFromSelect.NT = PCI\\VEN_1111&DEV_0002\r\n"
        "ExcludeFromSelect.NTamd64 = PCI\\VEN_1111&DEV_0003, ROOT\\DEV110_GUEST_HWID\r\n"
        "ExcludeFromSelect.NTx86 = PCI\\VEN_1111&DEV_0004\r\n"
        "ExcludeFromSelect.NTamd64 = PCI\\ORDER\r\n"
        "ExcludeFromSelect = PCI\\ORDER\r\n"
        "ExcludeFromSelect = PCI\\BOTH\r\n"
        "AlwaysExcludeFromSelect = PCI\\VEN_1111&DEV_0005\r\n"
        "AlwaysExcludeFromSelect.NT = PCI\\VEN_1111&DEV_0006\r\n"
        "AlwaysExcludeFromSelect.NTamd64 = PCI\\VEN_1111&DEV_0007, PCI\\BOTH\r\n"
        "AlwaysExcludeFromSelect.NTx86 = PCI\\VEN_1111&DEV_0008\r\n"
        "[Strings]\r\n"
        "StringDev = \"PCI\\VEN_1111&DEV_STR1\"\r\n"
    ) == 0);

    CHECK(write_temp_text(
        p_append,
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "[ControlFlags]\r\n"
        "AlwaysExcludeFromSelect.NTamd64 = PCI\\APPENDED\r\n"
    ) == 0);

    CHECK(write_temp_text(
        p_nocf,
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
    ) == 0);

    CHECK(write_temp_text(
        p_wild,
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "[ControlFlags]\r\n"
        "ExcludeFromSelect = *\r\n"
    ) == 0);

    CHECK(write_temp_text(
        p_wild_arch,
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "[ControlFlags]\r\n"
        "AlwaysExcludeFromSelect.NTamd64 = *\r\n"
    ) == 0);

    HANDLE hinf = SetupOpenInfFileW(p_main, NULL, INF_STYLE_WIN4, NULL);
    CHECK(hinf != INVALID_HANDLE_VALUE);

    // 1. Positive matching: ExcludeFromSelect[.{NT,NTamd64}], AlwaysExcludeFromSelect[.{NT,NTamd64}],
    //    %StringDev% expansion, case insensitivity, precedence, optional NULL out-param, and LastError preservation.
    SetLastError(0x13572468u);
    BOOL arch = 77;
    CHECK(ShouldDeviceBeExcluded(L"pci\\ven_1111&dev_0001", hinf, &arch) == TRUE);
    CHECK(arch == FALSE);
    CHECK(GetLastError() == 0x13572468u);

    arch = 77;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_STR1", hinf, &arch) == TRUE);
    CHECK(arch == FALSE);

    arch = 77;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0002", hinf, &arch) == TRUE);
    CHECK(arch == FALSE);

    arch = 0;
    CHECK(ShouldDeviceBeExcluded(L"pci\\ven_1111&dev_0003", hinf, &arch) == TRUE);
    CHECK(arch == TRUE);

    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0003", hinf, NULL) == TRUE);

    arch = 77;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0005", hinf, &arch) == TRUE);
    CHECK(arch == FALSE);

    arch = 77;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0006", hinf, &arch) == TRUE);
    CHECK(arch == FALSE);

    arch = 0;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0007", hinf, &arch) == TRUE);
    CHECK(arch == TRUE);

    // Pass 1 (ExcludeFromSelect) takes precedence over Pass 2 (AlwaysExcludeFromSelect.NTamd64).
    arch = 77;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\BOTH", hinf, &arch) == TRUE);
    CHECK(arch == FALSE);

    // Within Pass 1, section line order determines ArchitectureOnly.
    arch = 0;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\ORDER", hinf, &arch) == TRUE);
    CHECK(arch == TRUE);

    // Appended INF extends [ControlFlags].
    arch = 0x55555555;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\APPENDED", hinf, &arch) == FALSE);
    CHECK(arch == 0x55555555);
    CHECK(SetupOpenAppendInfFileW(p_append, hinf, NULL) == TRUE);
    CHECK(ShouldDeviceBeExcluded(L"pci\\appended", hinf, &arch) == TRUE);
    CHECK(arch == TRUE);

    // 2. Negative & error paths: wrong arch (.NTx86), keyless line, absent section, bad handles, NULL DeviceId.
    arch = 0x44444444;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0004", hinf, &arch) == FALSE);
    CHECK(arch == 0x44444444);
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0008", hinf, &arch) == FALSE);
    CHECK(arch == 0x44444444);
    CHECK(ShouldDeviceBeExcluded(L"ExcludeFromSelect", hinf, &arch) == FALSE);
    CHECK(arch == 0x44444444);
    CHECK(ShouldDeviceBeExcluded(NULL, hinf, &arch) == FALSE);
    CHECK(arch == 0x44444444);
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0001", NULL, &arch) == FALSE);
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0001", INVALID_HANDLE_VALUE, &arch) == FALSE);
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0001", (HANDLE)(uintptr_t)0xDEAD0001u, &arch) == FALSE);
    CHECK(arch == 0x44444444);

    HANDLE h_nocf = SetupOpenInfFileW(p_nocf, NULL, INF_STYLE_WIN4, NULL);
    CHECK(h_nocf != INVALID_HANDLE_VALUE);
    CHECK(ShouldDeviceBeExcluded(L"PCI\\ANY", h_nocf, &arch) == FALSE);
    CHECK(arch == 0x44444444);
    SetupCloseInfFile(h_nocf);

    // Wildcard "*" matches before reading DeviceId.
    HANDLE h_wild = SetupOpenInfFileW(p_wild, NULL, INF_STYLE_WIN4, NULL);
    CHECK(h_wild != INVALID_HANDLE_VALUE);
    arch = 77;
    CHECK(ShouldDeviceBeExcluded(NULL, h_wild, &arch) == TRUE);
    CHECK(arch == FALSE);
    SetupCloseInfFile(h_wild);

    HANDLE h_wild_arch = SetupOpenInfFileW(p_wild_arch, NULL, INF_STYLE_WIN4, NULL);
    CHECK(h_wild_arch != INVALID_HANDLE_VALUE);
    arch = 0;
    CHECK(ShouldDeviceBeExcluded(NULL, h_wild_arch, &arch) == TRUE);
    CHECK(arch == TRUE);
    SetupCloseInfFile(h_wild_arch);

    // 3. Live guest device tree integration: publish HardwareID on a live guest devnode,
    //    query via CM_Get_DevNode_Registry_PropertyW, and evaluate ShouldDeviceBeExcluded.
    {
        const BYTE cls[16] = {
            0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98,
            0xa9, 0xba, 0xcb, 0xdc, 0xed, 0xfe, 0x0f, 0x11
        };
        HANDLE set = SetupDiCreateDeviceInfoList(cls, NULL);
        CHECK(set != INVALID_HANDLE_VALUE);

        SP_DEVINFO_DATA_W64 dev;
        memset(&dev, 0, sizeof(dev));
        dev.cbSize = sizeof(dev);
        CHECK(SetupDiCreateDeviceInfoW(set, L"Dev110GuestNode", cls, NULL, NULL, 1u, &dev) == TRUE);
        CHECK(SetupDiRegisterDeviceInfo(set, &dev, 0u, 0u, NULL, NULL) == TRUE);
        CHECK(dev.DevInst != 0u);

        static const WCHAR msz_hwid[] = L"ROOT\\DEV110_GUEST_HWID\0";
        CHECK(CM_Set_DevNode_Registry_PropertyW(
            dev.DevInst, CM_DRP_HARDWAREID, msz_hwid, (DWORD)sizeof(msz_hwid), 0u
        ) == CR_SUCCESS);

        DWORD prop_ty = 0;
        WCHAR live_hwid[128];
        DWORD prop_len = sizeof(live_hwid);
        memset(live_hwid, 0, sizeof(live_hwid));
        CHECK(CM_Get_DevNode_Registry_PropertyW(
            dev.DevInst, CM_DRP_HARDWAREID, &prop_ty, live_hwid, &prop_len, 0u
        ) == CR_SUCCESS);
        CHECK(wcscmp(live_hwid, L"ROOT\\DEV110_GUEST_HWID") == 0);

        arch = 0;
        CHECK(ShouldDeviceBeExcluded(live_hwid, hinf, &arch) == TRUE);
        CHECK(arch == TRUE);

        CHECK(SetupDiRemoveDevice(set, &dev) == TRUE);
        CHECK(SetupDiDestroyDeviceInfoList(set) == TRUE);
    }

    // 4. Odd-aligned (+1) buffers and 0x4000-stride guard pages (PAGE_NOACCESS + PAGE_READONLY).
    {
        static const WCHAR target[] = L"pci\\ven_1111&dev_0003";
        const size_t target_bytes = sizeof(target);

        unsigned char odd_id[1 + sizeof(target) + 1];
        memset(odd_id, 0xA5, sizeof(odd_id));
        memcpy(odd_id + 1, target, target_bytes);

        unsigned char odd_out[1 + sizeof(BOOL) + 1];
        memset(odd_out, 0x5A, sizeof(odd_out));

        CHECK(ShouldDeviceBeExcluded(
            (PCWSTR)(const void *)(odd_id + 1),
            hinf,
            (PBOOL)(void *)(odd_out + 1)
        ) == TRUE);
        CHECK(odd_id[0] == 0xA5 && odd_id[sizeof(odd_id) - 1] == 0xA5);
        CHECK(odd_out[0] == 0x5A && odd_out[sizeof(odd_out) - 1] == 0x5A);
        BOOL odd_val = 0;
        memcpy(&odd_val, odd_out + 1, sizeof(odd_val));
        CHECK(odd_val == TRUE);

        // 3 contiguous 0x4000-byte pages: [0] RW, [1] PAGE_NOACCESS, [2] PAGE_READONLY.
        BYTE *region = (BYTE *)VirtualAlloc(NULL, 3u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(region != NULL);
        BYTE *noacc = region + PAGE_STRIDE;
        BYTE *ro    = region + 2u * PAGE_STRIDE;
        DWORD old_prot = 0;
        CHECK(VirtualProtect(noacc, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
        CHECK(VirtualProtect(ro,    PAGE_STRIDE, PAGE_READONLY, &old_prot));

        // Exact tail placement of DeviceId right before PAGE_NOACCESS.
        BYTE *tail_id = noacc - target_bytes;
        memcpy(tail_id, target, target_bytes);
        BOOL tail_arch = 0;
        CHECK(ShouldDeviceBeExcluded((PCWSTR)(const void *)tail_id, hinf, &tail_arch) == TRUE);
        CHECK(tail_arch == TRUE);

        // Exact tail placement of ArchitectureOnly right before PAGE_NOACCESS.
        BYTE *tail_out = noacc - sizeof(BOOL);
        memset(tail_out, 0, sizeof(BOOL));
        CHECK(ShouldDeviceBeExcluded(target, hinf, (PBOOL)(void *)tail_out) == TRUE);
        memcpy(&tail_arch, tail_out, sizeof(BOOL));
        CHECK(tail_arch == TRUE);

        // Guard-page negative checks (no fault):
        // - DeviceId directly in PAGE_NOACCESS
        arch = 0x22222222;
        CHECK(ShouldDeviceBeExcluded((PCWSTR)(const void *)noacc, hinf, &arch) == FALSE);
        CHECK(arch == 0x22222222);

        // - Unterminated DeviceId straddling into PAGE_NOACCESS
        BYTE *straddle = noacc - 4u;
        memcpy(straddle, target, 4u);
        CHECK(ShouldDeviceBeExcluded((PCWSTR)(const void *)straddle, hinf, &arch) == FALSE);
        CHECK(arch == 0x22222222);

        // - Matching DeviceId with unwritable ArchitectureOnly (PAGE_READONLY / PAGE_NOACCESS)
        CHECK(ShouldDeviceBeExcluded(target, hinf, (PBOOL)(void *)ro) == FALSE);
        CHECK(ShouldDeviceBeExcluded(target, hinf, (PBOOL)(void *)noacc) == FALSE);

        // - Non-matching DeviceId with PAGE_READONLY ArchitectureOnly does not write
        CHECK(ShouldDeviceBeExcluded(L"PCI\\MISS", hinf, (PBOOL)(void *)ro) == FALSE);

        CHECK(VirtualFree(region, 0, MEM_RELEASE));
    }

    // Closed HINF returns FALSE.
    SetupCloseInfFile(hinf);
    arch = 0x66666666;
    CHECK(ShouldDeviceBeExcluded(L"PCI\\VEN_1111&DEV_0001", hinf, &arch) == FALSE);
    CHECK(arch == 0x66666666);

    (void)DeleteFileW(p_main);
    (void)DeleteFileW(p_append);
    (void)DeleteFileW(p_nocf);
    (void)DeleteFileW(p_wild);
    (void)DeleteFileW(p_wild_arch);

    puts("PASS zero_dev110");
    return 0;
}
