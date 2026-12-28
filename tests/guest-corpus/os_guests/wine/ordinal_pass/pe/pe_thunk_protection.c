// A guest patcher can restore RX on a thunk even though the ARM64 host
// never executes those bytes. The separate data cell must stay writable.
#undef _WIN32_WINNT
#include "check.h"

typedef WORD (WINAPI *task_fn)(void);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE module = LoadLibraryA("w32skrnl.dll");
    CHECK(is_port_builtin(module));
    void *thunk = (void *)GetProcAddress(module, MAKEINTRESOURCEA(3));
    void *cell = (void *)GetProcAddress(module, "WIN32SYSDLL");
    CHECK(thunk && cell && thunk == (void *)GetProcAddress(module, "GetCurrentTask32"));
    task_fn current = (task_fn)thunk;
    WORD task = current();
    CHECK(task);

    MEMORY_BASIC_INFORMATION view;
    CHECK(VirtualQuery(thunk, &view, sizeof(view)) == sizeof(view));
    CHECK(view.AllocationBase == module && view.Type == MEM_IMAGE && view.Protect == PAGE_EXECUTE_READ);
    CHECK(VirtualQuery(cell, &view, sizeof(view)) == sizeof(view));
    CHECK(view.Protect == PAGE_READWRITE && view.AllocationBase != module);

    DWORD old = 0xdeadbeef, replaced = 0;
    CHECK(VirtualProtect(thunk, 1, PAGE_READWRITE, &old));
    CHECK(old == PAGE_EXECUTE_READ);
    CHECK(VirtualQuery(thunk, &view, sizeof(view)) == sizeof(view) && view.Protect == PAGE_READWRITE);
    const IMAGE_DOS_HEADER *dos = (const void *)module;
    const IMAGE_NT_HEADERS64 *nt = (const void *)((BYTE *)module + dos->e_lfanew);
    BYTE *last = (BYTE *)module + nt->OptionalHeader.SizeOfImage - 1;
    // Touch only unused zero padding, never the thunk instructions.
    // The neighboring guest page shares this 16 KiB host page and stays RO.
    CHECK(((uintptr_t)last >> 12) == ((uintptr_t)thunk >> 12));
    volatile BYTE *padding = last - 1;
    CHECK(padding[-1] == 0 && padding[0] == 0 && padding[1] == 0);
    padding[0] = 0x5a;
    BYTE observed = padding[0];
    padding[0] = 0;
    CHECK(observed == 0x5a && padding[-1] == 0 && padding[0] == 0 && padding[1] == 0);
    CHECK(VirtualProtect(thunk, 1, old, &replaced) && replaced == PAGE_READWRITE);
    CHECK(VirtualQuery(thunk, &view, sizeof(view)) == sizeof(view) && view.Protect == PAGE_EXECUTE_READ);
    CHECK(current() == task);

    old = 0xdeadbeef;
    CHECK(!VirtualProtect(last, 2, PAGE_READWRITE, &old) && old == 0xdeadbeef);
    CHECK(VirtualQuery(thunk, &view, sizeof(view)) == sizeof(view) && view.Protect == PAGE_EXECUTE_READ);
    CHECK(VirtualQuery(cell, &view, sizeof(view)) == sizeof(view) && view.Protect == PAGE_READWRITE);
    CHECK(cell == (void *)GetProcAddress(module, MAKEINTRESOURCEA(21)));
    CHECK(current() == task);
    CHECK(FreeLibrary(module));
    puts("PASS pe_thunk_protection");
    return 0;
}
