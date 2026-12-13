// Address calculation only, using a caller-owned WOW64_CPURESERVED record.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    uintptr_t context, context_ex, flags_location, cpu;
    ULONG flag;
    USHORT machine;
    uintptr_t end;
} area_info;
_Static_assert(sizeof(area_info) == 48, "WOW64_CPU_AREA_INFO layout");

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    LONG(WINAPI * get_area)(BYTE *, ULONG, BYTE *) = (void *)GetProcAddress(nt, "RtlWow64GetCpuAreaInfo");
    CHECK(get_area != NULL);
    static const struct {
        USHORT machine;
        ULONG alignment, size, offset, flag;
    } cases[] = {
        {0x014c, 4, 0x46b, 0, 0x00010040},
        {0x8664, 16, 0x4ff, 0x30, 0x00100000},
        {0x01c4, 8, 0x1a0, 0, 0x00200000},
        {0xaa64, 16, 0x3bf, 0, 0x00400000},
    };
    BYTE input[0x540], before[sizeof(input)], output[50];
    memset(input, 0xab, sizeof(input));
    memset(output, 0xcc, sizeof(output));
    BYTE *out = output + 1;
    USHORT bad = 0x1c2;
    memcpy(input + 2, &bad, 2);
    CHECK((ULONG)get_area(input, 0, out) == 0xc000000d);
    for (unsigned i = 0; i < sizeof(output); ++i)
        CHECK(output[i] == 0xcc);

    for (unsigned i = 0; i < sizeof(cases) / sizeof(*cases); ++i) {
        for (unsigned j = 0; j < 16; ++j) {
            BYTE *cpu = input + j;
            uintptr_t mask = cases[i].alignment - 1;
            uintptr_t start = ((uintptr_t)cpu + 4 + mask) & ~mask;
            uintptr_t ex = (start + cases[i].size + 7) & ~(uintptr_t)7;
            memcpy(cpu + 2, &cases[i].machine, 2);
            memcpy(before, input, sizeof(before));
            SetLastError(0x4123);
            CHECK(!get_area(cpu, 7, out));
            CHECK(GetLastError() == 0x4123);
            area_info info;
            memcpy(&info, out, sizeof(info));
            CHECK(info.context == start && info.context_ex == ex);
            CHECK(info.end == ex + 8 && info.flags_location == start + cases[i].offset);
            CHECK(info.cpu == (uintptr_t)cpu && info.machine == cases[i].machine);
            CHECK(info.flag == cases[i].flag);
            CHECK(!memcmp(input, before, sizeof(input)));
            CHECK(output[0] == 0xcc && output[49] == 0xcc && out[38] == 0xcc && out[39] == 0xcc);
        }
    }
    puts("PASS ntdll_cpu_area");
    return 0;
}
