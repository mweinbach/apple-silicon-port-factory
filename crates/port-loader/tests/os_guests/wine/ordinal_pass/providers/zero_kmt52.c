// Win64 guest test for win32u D3DKMT GPU/CPU clock calibration
// (`NtGdiDdDDIQueryClockCalibration`).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);

#define INVALID_PARAM ((LONG)0xc000000d)
#define NOT_SUPPORTED ((LONG)0xc00000bb)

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

// Microsoft WDK shared/d3dkmdt.h (under #include <pshpack1.h>, WDDM 2.4+).
#pragma pack(push, 1)
typedef struct {
    UINT64 GpuFrequency;
    UINT64 GpuClockCounter;
    UINT64 CpuClockCounter;
    UINT32 Flags;
} GpuClockData;

typedef struct {
    UINT32 hAdapter;
    UINT32 NodeOrdinal;
    UINT32 PhysicalAdapterIndex;
    GpuClockData ClockData;
} QueryClockCalibrationDesc;
#pragma pack(pop)

_Static_assert(sizeof(GpuClockData) == 28, "DXGK_GPUCLOCKDATA size");
_Static_assert(offsetof(GpuClockData, GpuFrequency) == 0, "GpuFrequency offset");
_Static_assert(offsetof(GpuClockData, GpuClockCounter) == 8, "GpuClockCounter offset");
_Static_assert(offsetof(GpuClockData, CpuClockCounter) == 16, "CpuClockCounter offset");
_Static_assert(offsetof(GpuClockData, Flags) == 24, "Flags offset");
_Static_assert(sizeof(QueryClockCalibrationDesc) == 40, "D3DKMT_QUERYCLOCKCALIBRATION size");
_Static_assert(offsetof(QueryClockCalibrationDesc, hAdapter) == 0, "hAdapter offset");
_Static_assert(offsetof(QueryClockCalibrationDesc, NodeOrdinal) == 4, "NodeOrdinal offset");
_Static_assert(offsetof(QueryClockCalibrationDesc, PhysicalAdapterIndex) == 8, "PhysicalAdapterIndex offset");
_Static_assert(offsetof(QueryClockCalibrationDesc, ClockData) == 12, "ClockData offset");

static UINT64 ticks_to_ms(UINT64 ticks, UINT64 freq) {
    return (ticks / freq) * 1000ULL + ((ticks % freq) * 1000ULL) / freq;
}

static UINT64 abs_diff_u64(UINT64 a, UINT64 b) {
    return a >= b ? (a - b) : (b - a);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);
    CHECK(is_port_builtin(win32u));

    KmtFn enum2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIEnumAdapters2");
    KmtFn close_adapter = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICloseAdapter");
    KmtFn query_clock = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIQueryClockCalibration");
    CHECK(enum2 && close_adapter && query_clock);

    SetLastError(0x5252);

    // Reject NULL and unmapped low-address pointers.
    CHECK(query_clock(NULL) == INVALID_PARAM);
    CHECK(query_clock((void *)(uintptr_t)0x1000) == INVALID_PARAM);

    // Odd-aligned packet buffer with guard sentinels before and after.
    BYTE raw[sizeof(QueryClockCalibrationDesc) + 2];
    memset(raw, 0xa5, sizeof(raw));

    QueryClockCalibrationDesc desc;
    memset(&desc, 0x5a, sizeof(desc));
    desc.hAdapter = 0xdeadbeefu;
    desc.NodeOrdinal = 0;
    desc.PhysicalAdapterIndex = 0;
    memcpy(raw + 1, &desc, sizeof(desc));
    CHECK(query_clock(raw + 1) == INVALID_PARAM);
    memcpy(&desc, raw + 1, sizeof(desc));
    CHECK(desc.ClockData.GpuFrequency == 0x5a5a5a5a5a5a5a5aULL);
    CHECK(desc.ClockData.Flags == 0x5a5a5a5au);

    desc.hAdapter = 0;
    memcpy(raw + 1, &desc, sizeof(desc));
    CHECK(query_clock(raw + 1) == INVALID_PARAM);
    memcpy(&desc, raw + 1, sizeof(desc));
    CHECK(desc.ClockData.GpuFrequency == 0x5a5a5a5a5a5a5a5aULL);
    CHECK(raw[0] == 0xa5 && raw[sizeof(raw) - 1] == 0xa5);

    // Enumerate the guest adapter.
    AdapterInfo info;
    memset(&info, 0, sizeof(info));
    EnumAdapters2Desc enum_desc = {1, &info};
    CHECK(enum2(&enum_desc) == 0);

    if (enum_desc.count > 0 && info.handle != 0) {
        UINT32 h_adapter = info.handle;

        // Invalid NodeOrdinal and PhysicalAdapterIndex rejected without mutating ClockData.
        memset(&desc, 0x5a, sizeof(desc));
        desc.hAdapter = h_adapter;
        desc.NodeOrdinal = 1;
        desc.PhysicalAdapterIndex = 0;
        memcpy(raw + 1, &desc, sizeof(desc));
        CHECK(query_clock(raw + 1) == INVALID_PARAM);
        memcpy(&desc, raw + 1, sizeof(desc));
        CHECK(desc.ClockData.GpuFrequency == 0x5a5a5a5a5a5a5a5aULL);

        desc.NodeOrdinal = 0;
        desc.PhysicalAdapterIndex = 1;
        memcpy(raw + 1, &desc, sizeof(desc));
        CHECK(query_clock(raw + 1) == INVALID_PARAM);
        memcpy(&desc, raw + 1, sizeof(desc));
        CHECK(desc.ClockData.GpuFrequency == 0x5a5a5a5a5a5a5a5aULL);

        // Read-only and RW->RO page-straddling packets rejected.
        BYTE *pages = (BYTE *)VirtualAlloc(NULL, 8192, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        memset(&desc, 0, sizeof(desc));
        desc.hAdapter = h_adapter;
        desc.NodeOrdinal = 0;
        desc.PhysicalAdapterIndex = 0;
        memcpy(pages + 4096, &desc, sizeof(desc));
        memcpy(pages + 4096 - 16, &desc, sizeof(desc));
        DWORD old_prot = 0;
        CHECK(VirtualProtect(pages + 4096, 4096, PAGE_READONLY, &old_prot));
        SetLastError(0x5252);
        CHECK(query_clock(pages + 4096) == INVALID_PARAM);
        CHECK(query_clock(pages + 4096 - 16) == INVALID_PARAM);
        CHECK(GetLastError() == 0x5252);
        CHECK(VirtualProtect(pages + 4096, 4096, PAGE_READWRITE, &old_prot));
        CHECK(VirtualFree(pages, 0, MEM_RELEASE));

        // Positive unaligned calibration queries correlated with QueryPerformanceCounter.
        LARGE_INTEGER qpf, qpc0, qpc1;
        CHECK(QueryPerformanceFrequency(&qpf));
        CHECK(qpf.QuadPart > 0);

        memset(&desc, 0x5a, sizeof(desc));
        desc.hAdapter = h_adapter;
        desc.NodeOrdinal = 0;
        desc.PhysicalAdapterIndex = 0;
        memcpy(raw + 1, &desc, sizeof(desc));

        SetLastError(0x5252);
        CHECK(QueryPerformanceCounter(&qpc0));
        LONG st1 = query_clock(raw + 1);
        CHECK(QueryPerformanceCounter(&qpc1));
        CHECK(GetLastError() == 0x5252);
        CHECK(qpc1.QuadPart >= qpc0.QuadPart);

        if (st1 == 0) {
            QueryClockCalibrationDesc cal1;
            memcpy(&cal1, raw + 1, sizeof(cal1));
            CHECK(cal1.hAdapter == h_adapter);
            CHECK(cal1.NodeOrdinal == 0);
            CHECK(cal1.PhysicalAdapterIndex == 0);
            CHECK(cal1.ClockData.GpuFrequency > 0);
            CHECK(cal1.ClockData.GpuClockCounter > 0);
            CHECK(cal1.ClockData.CpuClockCounter > 0);
            CHECK(cal1.ClockData.Flags == 0);

            // CpuClockCounter aligns with QPC ticks.
            UINT64 tol_qpc = (UINT64)(qpf.QuadPart / 2);
            CHECK(abs_diff_u64(cal1.ClockData.CpuClockCounter, (UINT64)qpc0.QuadPart) < tol_qpc);
            CHECK(abs_diff_u64(cal1.ClockData.CpuClockCounter, (UINT64)qpc1.QuadPart) < tol_qpc);

            // Second sample after a short pause is monotonic with stable frequency.
            Sleep(1);
            SetLastError(0x5252);
            CHECK(query_clock(raw + 1) == 0);
            CHECK(GetLastError() == 0x5252);

            QueryClockCalibrationDesc cal2;
            memcpy(&cal2, raw + 1, sizeof(cal2));
            CHECK(cal2.hAdapter == h_adapter);
            CHECK(cal2.NodeOrdinal == 0);
            CHECK(cal2.PhysicalAdapterIndex == 0);
            CHECK(cal2.ClockData.GpuFrequency == cal1.ClockData.GpuFrequency);
            CHECK(cal2.ClockData.GpuClockCounter >= cal1.ClockData.GpuClockCounter);
            CHECK(cal2.ClockData.CpuClockCounter >= cal1.ClockData.CpuClockCounter);
            UINT64 gpu_ms = ticks_to_ms(cal2.ClockData.GpuClockCounter - cal1.ClockData.GpuClockCounter, cal1.ClockData.GpuFrequency);
            UINT64 cpu_ms = ticks_to_ms(cal2.ClockData.CpuClockCounter - cal1.ClockData.CpuClockCounter, (UINT64)qpf.QuadPart);
            CHECK(abs_diff_u64(gpu_ms, cpu_ms) < 50ULL);
            CHECK(cal2.ClockData.Flags == 0);
        } else {
            CHECK(st1 == NOT_SUPPORTED);
        }

        // Closing the adapter invalidates subsequent calibration queries.
        CHECK(close_adapter(&h_adapter) == 0);
        memset(&desc, 0x3c, sizeof(desc));
        desc.hAdapter = h_adapter;
        desc.NodeOrdinal = 0;
        desc.PhysicalAdapterIndex = 0;
        memcpy(raw + 1, &desc, sizeof(desc));
        SetLastError(0x5252);
        CHECK(query_clock(raw + 1) == INVALID_PARAM);
        CHECK(GetLastError() == 0x5252);
        memcpy(&desc, raw + 1, sizeof(desc));
        CHECK(desc.ClockData.GpuFrequency == 0x3c3c3c3c3c3c3c3cULL);
        CHECK(desc.ClockData.Flags == 0x3c3c3c3cu);
    }

    CHECK(raw[0] == 0xa5 && raw[sizeof(raw) - 1] == 0xa5);

    SetLastError(0x5252);
    CHECK(query_clock(NULL) == INVALID_PARAM);
    CHECK(GetLastError() == 0x5252);

    puts("PASS zero_kmt52");
    return 0;
}
