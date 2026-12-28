#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

/* The assembler and linker emit a genuine AMD64 .pdata/.xdata entry.
   These instructions are inspected, never invoked. */
__asm__(".text\n"
        ".p2align 4\n"
        ".globl unwind_fixture\n"
        ".seh_proc unwind_fixture\n"
        "unwind_fixture:\n"
        " pushq %rbx\n"
        " .seh_pushreg %rbx\n"
        " subq $32,%rsp\n"
        " .seh_stackalloc 32\n"
        " .seh_endprologue\n"
        ".globl unwind_body\n"
        "unwind_body:\n"
        " nop\n"
        ".globl unwind_epilogue\n"
        "unwind_epilogue:\n"
        " addq $32,%rsp\n"
        " popq %rbx\n"
        " retq\n"
        ".seh_endproc\n");
extern const unsigned char unwind_fixture[], unwind_body[], unwind_epilogue[];

typedef LONG(WINAPI *unwind_fn)(DWORD, DWORD64, DWORD64, PRUNTIME_FUNCTION, PCONTEXT, PBOOLEAN, PVOID *,
                                PDWORD64, PKNONVOLATILE_CONTEXT_POINTERS, PDWORD64, PDWORD64,
                                PEXCEPTION_ROUTINE *, DWORD);
typedef PRUNTIME_FUNCTION(WINAPI *lookup_fn)(DWORD64, PDWORD64, void *);
typedef PRUNTIME_FUNCTION(WINAPI *table_fn)(DWORD64, PDWORD64, ULONG *);
_Static_assert(sizeof(CONTEXT) == 0x4d0 && offsetof(CONTEXT, Rip) == 0xf8, "x64 context");
_Static_assert(sizeof(RUNTIME_FUNCTION) == 12, "AMD64 runtime function");
_Static_assert(sizeof(KNONVOLATILE_CONTEXT_POINTERS) == 256, "AMD64 saved addresses");
_Static_assert(offsetof(KNONVOLATILE_CONTEXT_POINTERS, IntegerContext) == 128, "integer slots");

#define ACCESS_FAULT ((LONG)0xc0000005)
#define BAD_STACK ((LONG)0xc0000028)
#define BAD_TABLE ((LONG)0xc00000ff)
#define BAD_ARGUMENT ((LONG)0xc000000d)
#define UNSUPPORTED ((LONG)0xc00000bb)
#define SENTINEL 0x10112233u

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    unwind_fn unwind = (unwind_fn)(void *)GetProcAddress(ntdll, "RtlVirtualUnwind2");
    lookup_fn lookup = (lookup_fn)(void *)GetProcAddress(ntdll, "RtlLookupFunctionEntry");
    table_fn table = (table_fn)(void *)GetProcAddress(ntdll, "RtlLookupFunctionTable");
    CHECK(unwind && lookup && table);
    DWORD64 pc = (uintptr_t)unwind_body, base = 0, second = 0;
    PRUNTIME_FUNCTION f = lookup(pc, &base, NULL);
    CHECK(f && base == (uintptr_t)GetModuleHandleW(NULL));
    CHECK(base + f->BeginAddress == (uintptr_t)unwind_fixture && base + f->EndAddress > pc);
    ULONG length = 0;
    PRUNTIME_FUNCTION directory = table(pc, &second, &length);
    CHECK(directory && second == base && length >= sizeof *f);
    /* The loader also indexes a sorted copy of the PE directory. Resolve
       the same 12-byte descriptor in the original, then test both forms. */
    PRUNTIME_FUNCTION linked = NULL;
    CHECK(length % sizeof *f == 0);
    for (ULONG i = 0; i < length / sizeof *f; ++i)
        if (!memcmp(f, &directory[i], sizeof *f)) {
            linked = &directory[i];
            break;
        }
    CHECK(linked);

    unsigned char storage[66], raw[sizeof(CONTEXT) + 2], slots[258];
    PCONTEXT out = (PCONTEXT)(raw + 1);
    PKNONVOLATILE_CONTEXT_POINTERS pointers = (PKNONVOLATILE_CONTEXT_POINTERS)(slots + 1);
    CONTEXT original, next;
    KNONVOLATILE_CONTEXT_POINTERS saved, expected;
    memset(storage, 0xcc, sizeof storage);
    DWORD64 rbx = 0x1122334455667788ULL, ret = 0xa1b2c3d4e5f60718ULL;
    memcpy(storage + 1 + 32, &rbx, 8);
    memcpy(storage + 1 + 40, &ret, 8);
    DWORD64 sp = (uintptr_t)(storage + 1);
    memset(&original, 0x55, sizeof original);
    original.Rsp = sp;
    memset(raw, 0xa5, sizeof raw);
    memcpy(raw + 1, &original, sizeof original);
    memset(slots, 0xab, sizeof slots);
    memset(&expected, 0xab, sizeof expected);
    expected.IntegerContext[3] = (PDWORD64)(uintptr_t)(sp + 32);

    BOOLEAN machine = 0;
    DWORD64 frame = 0x1111222233334444ULL, low = sp, high = sp + 48;
    PVOID data = (PVOID)0x10001234;
    PEXCEPTION_ROUTINE handler = (PEXCEPTION_ROUTINE)(uintptr_t)0x10003210;
    SetLastError(SENTINEL);

    /* Slots 9 through 13 all have distinct nonzero values on this call. */
    CHECK(unwind(0, base, pc, f, out, &machine, &data, &frame, pointers, &low, &high, &handler, 0x44556677) ==
          UNSUPPORTED);
    ++low;
    CHECK(unwind(0, base, pc, f, out, &machine, &data, &frame, pointers, &low, &high, &handler, 0) ==
          BAD_STACK);
    --low;
    --high;
    CHECK(unwind(0, base, pc, f, out, &machine, &data, &frame, pointers, &low, &high, &handler, 0) ==
          BAD_STACK);
    ++high;
    CHECK(unwind(0, base, pc, f, out, &machine, &data, &frame, pointers, &low, &high,
                 (PEXCEPTION_ROUTINE *)&frame, 0) == BAD_ARGUMENT);
    CHECK(!memcmp(raw + 1, &original, sizeof original));
    CHECK(frame == 0x1111222233334444ULL && (uintptr_t)handler == 0x10003210);
    CHECK(!machine && data == (void *)0x10001234 && slots[1] == 0xab);
    for (int i = 0; i < 2; ++i) {
        DWORD64 ip = i ? (uintptr_t)unwind_epilogue : pc;
        memcpy(raw + 1, &original, sizeof original);
        memset(slots, 0xab, sizeof slots);
        CHECK(!unwind(0, base, ip, i ? linked : f, out, &machine, &data, &frame, pointers, &low, &high,
                      &handler, 0));
        memcpy(&next, raw + 1, sizeof next);
        memcpy(&saved, slots + 1, sizeof saved);
        CHECK(next.Rsp == sp + 48 && next.Rip == ret && next.Rbx == rbx && next.Rbp == original.Rbp);
        CHECK(!handler && !machine && frame == sp && data == (void *)0x10001234);
        CHECK(!memcmp(&saved, &expected, sizeof saved));
        CHECK(raw[0] == 0xa5 && raw[sizeof raw - 1] == 0xa5 && slots[0] == 0xab && slots[257] == 0xab);
    }

    /* Leaf record and a data-only PUSH_MACHFRAME with a handler descriptor. */
    unsigned char image[128] = {0};
    RUNTIME_FUNCTION rf;
    memset(&rf, 0, sizeof rf);
    rf.BeginAddress = 0x10;
    rf.EndAddress = 0x14;
    rf.UnwindData = 0x40;
    image[0x10] = 0x90;
    const unsigned char info[] = {9, 0, 1, 0, 0, 10, 0, 0, 0x70, 0, 0, 0, 0x77};
    memcpy(image + 0x40, info, sizeof info);
    memcpy(storage + 1, &ret, 8);
    DWORD64 next_sp = sp + 56;
    memcpy(storage + 1 + 24, &next_sp, 8);
    high = sp + 64;
    next = original;
    CHECK(!unwind(1, base, pc, NULL, &next, NULL, &data, &frame, NULL, NULL, NULL, &handler, 0));
    CHECK(!data && !handler && next.Rip == ret && next.Rsp == sp + 8 && frame == sp);
    base = (uintptr_t)image;
    next = original;
    CHECK(!unwind(1, base, base + 0x10, &rf, &next, &machine, &data, &frame, pointers, &low, &high, &handler,
                  0));
    CHECK(machine == 1 && next.Rip == ret && next.Rsp == next_sp && frame == sp);
    CHECK(data == image + 0x4c && (uintptr_t)handler == base + 0x70);
    image[0x40] = 0xff;
    next = original;
    CHECK(unwind(1, base, base + 0x10, &rf, &next, &machine, &data, &frame, pointers, &low, &high, &handler,
                 0) == BAD_TABLE);
    CHECK(!memcmp(&next, &original, sizeof next));
    CHECK(storage[0] == 0xcc && storage[65] == 0xcc && GetLastError() == SENTINEL);
    /* None of the failing reads may partially update the caller. */
    void *uncommitted = VirtualAlloc(NULL, 0x10000, MEM_RESERVE, PAGE_NOACCESS);
    CHECK(uncommitted);
    machine = 0;
    handler = (PEXCEPTION_ROUTINE)(uintptr_t)0x20004321;
    frame = 0x5555666677778888ULL;
    data = (void *)0x20001234;
    DWORD64 inaccessible = (uintptr_t)uncommitted;
    SetLastError(SENTINEL);
    CHECK(unwind(0, base, base + 0x10, (PRUNTIME_FUNCTION)uncommitted, &next, &machine, &data, &frame,
                 pointers, &low, &high, &handler, 0) == ACCESS_FAULT);
    CHECK(unwind(0, inaccessible, inaccessible + 0x10, &rf, &next, &machine, &data, &frame, pointers, &low,
                 &high, &handler, 0) == ACCESS_FAULT);
    CHECK(unwind(0, base, pc, NULL, &next, &machine, &data, &frame, pointers, (PDWORD64)uncommitted, &high,
                 &handler, 0) == ACCESS_FAULT);
    CHECK(unwind(0, base, pc, NULL, &next, &machine, &data, &frame,
                 (PKNONVOLATILE_CONTEXT_POINTERS)uncommitted, &low, &high, &handler, 0) == ACCESS_FAULT);
    CHECK(!memcmp(&next, &original, sizeof next));
    next.Rsp = inaccessible;
    CHECK(unwind(0, base, pc, NULL, &next, &machine, &data, &frame, pointers, NULL, NULL, &handler, 0) ==
          ACCESS_FAULT);
    CHECK(next.Rsp == inaccessible && next.Rip == original.Rip);
    CHECK(frame == 0x5555666677778888ULL && (uintptr_t)handler == 0x20004321);
    CHECK(!machine && data == (void *)0x20001234 && GetLastError() == SENTINEL);
    CHECK(VirtualFree(uncommitted, 0, MEM_RELEASE));
    puts("PASS ntdll_virtual_unwind");
    return 0;
}
