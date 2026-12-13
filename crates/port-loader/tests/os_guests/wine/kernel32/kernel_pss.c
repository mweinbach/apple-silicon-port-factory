// Local metadata-only PSS. Never requests a clone or a foreign process.
#undef _WIN32_WINNT
#include "check.h"
#include <processsnapshot.h>
#include <stddef.h>

#define BIND(module, type, name, ...)                                           \
    type(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

int main(void) {
    _Static_assert(sizeof(PSS_PROCESS_INFORMATION) == 704, "Win64 PSS size");
    _Static_assert(offsetof(PSS_PROCESS_INFORMATION, ImageFileName) == 180, "PSS image");
    _Static_assert(offsetof(PSS_PROCESS_INFORMATION, PeakVirtualSize) == 80, "PSS memory");
    _Static_assert(sizeof(PSS_THREAD_INFORMATION) == 8, "PSS thread count");
    _Static_assert(sizeof(PSS_VA_SPACE_INFORMATION) == 4, "PSS regions");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE base = GetModuleHandleW(L"kernelbase.dll");
    CHECK(k32 && base);
    BIND(k32, DWORD, PssCaptureSnapshot, HANDLE, PSS_CAPTURE_FLAGS, DWORD, HPSS *);
    BIND(base, DWORD, PssQuerySnapshot, HPSS, PSS_QUERY_INFORMATION_CLASS, void *, DWORD);
    BIND(k32, DWORD, PssFreeSnapshot, HANDLE, HPSS);

    HANDLE self = GetCurrentProcess();
    BYTE raw[10];
    memset(raw, 0x5a, sizeof(raw));
    HPSS *packed = (HPSS *)(raw + 1);
    CHECK(pPssCaptureSnapshot(self, PSS_CAPTURE_HANDLES, 0, packed) == ERROR_NOT_SUPPORTED);
    CHECK(raw[1] == 0x5a && raw[8] == 0x5a);
    CHECK(pPssCaptureSnapshot(self, PSS_CAPTURE_NONE, 0, NULL) == ERROR_INVALID_PARAMETER);

    BYTE *block = VirtualAlloc(NULL, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(block != NULL);
    SetLastError(0x22223333);
    PSS_CAPTURE_FLAGS flags = PSS_CAPTURE_THREADS | PSS_CAPTURE_VA_SPACE;
    CHECK(pPssCaptureSnapshot(self, flags, 0, packed) == ERROR_SUCCESS);
    CHECK(GetLastError() == 0x22223333);
    CHECK(raw[0] == 0x5a && raw[9] == 0x5a);
    HPSS snapshot;
    memcpy(&snapshot, raw + 1, sizeof(snapshot));
    CHECK(snapshot != NULL);
    PSS_PROCESS_INFORMATION pi;
    BYTE buf[sizeof(pi) + 2];
    memset(buf, 0x8e, sizeof(buf));
    CHECK(pPssQuerySnapshot(snapshot, PSS_QUERY_PROCESS_INFORMATION, buf + 1, sizeof(pi) - 1) ==
          ERROR_BAD_LENGTH);
    CHECK(buf[1] == 0x8e && buf[sizeof(pi)] == 0x8e);
    CHECK(pPssQuerySnapshot(snapshot, PSS_QUERY_PROCESS_INFORMATION, buf + 1, sizeof(pi)) == ERROR_SUCCESS);
    CHECK(buf[0] == 0x8e && buf[sizeof(pi) + 1] == 0x8e);
    memcpy(&pi, buf + 1, sizeof(pi));
    CHECK(pi.ProcessId == GetCurrentProcessId() && pi.ExitStatus == STILL_ACTIVE);
    CHECK(pi.PebBaseAddress && pi.AffinityMask != 0 && pi.PriorityClass == GetPriorityClass(self));
    CHECK(pi.ImageFileName[0] && pi.ImageFileName[MAX_PATH - 1] == 0);
    WCHAR name[MAX_PATH];
    DWORD size = MAX_PATH;
    CHECK(QueryFullProcessImageNameW(self, 0, name, &size) && size < MAX_PATH);
    CHECK(!memcmp(pi.ImageFileName, name, (size + 1) * sizeof(WCHAR)));
    CHECK(pi.VirtualSize && pi.WorkingSetSize);
    PSS_THREAD_INFORMATION threads;
    CHECK(pPssQuerySnapshot(snapshot, PSS_QUERY_THREAD_INFORMATION, &threads, sizeof(threads)) == 0);
    CHECK(threads.ThreadsCaptured && !threads.ContextLength);
    PSS_VA_SPACE_INFORMATION regions = {0}, frozen = {0};
    CHECK(pPssQuerySnapshot(snapshot, PSS_QUERY_VA_SPACE_INFORMATION, &regions, sizeof(regions)) == 0);
    CHECK(regions.RegionCount && VirtualFree(block, 0, MEM_RELEASE));
    CHECK(pPssQuerySnapshot(snapshot, PSS_QUERY_VA_SPACE_INFORMATION, &frozen, sizeof(frozen)) == 0);
    CHECK(frozen.RegionCount == regions.RegionCount);
    CHECK(pPssQuerySnapshot(snapshot, PSS_QUERY_PROCESS_INFORMATION, buf + 1, sizeof(pi)) == 0);
    CHECK(!memcmp(&pi, buf + 1, sizeof(pi)));
    CHECK(pPssQuerySnapshot(snapshot, PSS_QUERY_HANDLE_INFORMATION, buf + 1, 4) == ERROR_NOT_FOUND);
    CHECK(pPssFreeSnapshot(self, snapshot) == ERROR_SUCCESS);
    CHECK(pPssFreeSnapshot(self, snapshot) == ERROR_INVALID_HANDLE);
    CHECK(pPssQuerySnapshot(snapshot, PSS_QUERY_PROCESS_INFORMATION, buf + 1, sizeof(pi)) ==
          ERROR_INVALID_HANDLE);

    HPSS next = NULL;
    CHECK(pPssCaptureSnapshot(self, PSS_CAPTURE_NONE, 0, &next) == 0 && next && next != snapshot);
    CHECK(pPssQuerySnapshot(next, PSS_QUERY_THREAD_INFORMATION, &threads, sizeof(threads)) ==
          ERROR_NOT_FOUND);
    CHECK(pPssFreeSnapshot(self, next) == ERROR_SUCCESS);
    puts("PASS kernel_pss");
    return 0;
}
