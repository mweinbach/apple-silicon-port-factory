// Companion Win64 test DLL for zero_natural410.c without DefaultInputHandler:
//   - Valid PE32+ DLL staged into isolated guest System32.
//   - Intentionally omits DefaultInputHandler to verify LoadNaturalInputHandler
//     (Win11 user32 26100.712 RVA 0x4d139 -> 0x4d189) calls FreeLibrary on the
//     module, caches NULL/initialized=1, and returns FALSE from #2518.
#define _WIN32_WINNT 0x0A00
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

static volatile LONG g_attach_count = 0;
static volatile LONG g_detach_count = 0;

BOOL WINAPI DllMain(HINSTANCE hinst, DWORD reason, LPVOID reserved) {
    (void)hinst;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        InterlockedIncrement(&g_attach_count);
    } else if (reason == DLL_PROCESS_DETACH) {
        InterlockedIncrement(&g_detach_count);
    }
    return TRUE;
}

__declspec(dllexport) DWORD WINAPI Natural410DummyExport(void) {
    return 0x4100DEADu;
}
