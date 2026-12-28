// Win64 layout and native buffer semantics. Inputs are synthetic SID bytes.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
_Static_assert(sizeof(SID_AND_ATTRIBUTES) == 16, "Win64 SID_AND_ATTRIBUTES stride");
_Static_assert(_Alignof(SID_AND_ATTRIBUTES) == 8, "Win64 natural record alignment");
_Static_assert(offsetof(SID_AND_ATTRIBUTES, Sid) == 0, "Win64 SID pointer offset");
_Static_assert(offsetof(SID_AND_ATTRIBUTES, Attributes) == 8, "Win64 attribute offset");
_Static_assert(sizeof(((SID_AND_ATTRIBUTES *)0)->Attributes) == 4, "DWORD attributes");
_Static_assert(offsetof(SID, SubAuthority) == 8, "SID variable portion");
_Static_assert(_Alignof(SID) == 4, "SID has DWORD alignment");
_Static_assert(SECURITY_MAX_SID_SIZE == 68, "maximum SID storage");
typedef LONG(WINAPI *copy_sid_array)(ULONG, const SID_AND_ATTRIBUTES *, ULONG, SID_AND_ATTRIBUTES *, PSID,
                                     PSID *, ULONG *);

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt != NULL);
    copy_sid_array copy = (void *)GetProcAddress(nt, "RtlCopySidAndAttributesArray");
    CHECK(copy != NULL);
    BYTE a[] = {1, 1, 0, 0, 0, 0, 0, 5, 0xa3, 0, 0, 0};
    BYTE b[] = {1, 2, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0, 0xcd, 0x25, 0, 0};
    SID_AND_ATTRIBUTES input[2] = {{a, 0x92345678}, {b, 0xfe000009}}, output[2];
    BYTE area[36], dest[34];
    memset(dest, 0xcd, sizeof(dest));
    memset(area, 0xee, sizeof(area));
    PSID tail = (PSID)0x3456;
    ULONG free_size = 0xabcd;
    SID_AND_ATTRIBUTES *out = (void *)(dest + 1);
    CHECK(copy(2, input, 27, out, area + 1, &tail, &free_size) == (LONG)0xc0000023);
    CHECK(tail == (PSID)0x3456 && free_size == 0xabcd);
    memcpy(output, dest + 1, sizeof(output));
    CHECK(output[0].Sid == area + 1 && output[0].Attributes == input[0].Attributes);
    CHECK(!memcmp(area + 1, a, sizeof(a)));
    for (int i = 13; i < 36; ++i)
        CHECK(area[i] == 0xee);
    for (int i = 13; i < 34; ++i)
        CHECK(dest[i] == 0xcd);
    CHECK(!copy(2, input, 34, out, area + 1, &tail, &free_size));
    memcpy(output, dest + 1, sizeof(output));
    CHECK(output[0].Sid == area + 1 && output[1].Sid == area + 13);
    CHECK(output[0].Attributes == input[0].Attributes && output[1].Attributes == input[1].Attributes);
    CHECK(!memcmp(area + 1, a, sizeof(a)) && !memcmp(area + 13, b, sizeof(b)));
    CHECK(tail == area + 29 && free_size == 6);
    for (int i = 0; i < 4; ++i)
        CHECK(dest[13 + i] == 0xcd && dest[29 + i] == 0xcd);
    CHECK(dest[0] == 0xcd && dest[33] == 0xcd && area[0] == 0xee && area[35] == 0xee);
    CHECK(!copy(0, NULL, 13, NULL, area + 1, &tail, &free_size));
    CHECK(tail == area + 1 && free_size == 13);
    puts("PASS ntdll_sid_copy");
    return 0;
}
