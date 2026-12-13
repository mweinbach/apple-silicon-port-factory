#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

/* PHNT ntldr.h, pointer-width delta. All successful arithmetic is on
   ordinary private RW data. No images are loaded or protections changed. */
typedef PIMAGE_BASE_RELOCATION(WINAPI *process_block)(ULONG_PTR, ULONG, PUSHORT, LONG_PTR);
_Static_assert(sizeof(LONG_PTR) == 8 && sizeof(IMAGE_BASE_RELOCATION) == 8, "Win64");
static ULONG image_word = 0x44332211;
static USHORT image_entries[] = {0x3000};

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    process_block apply = (process_block)(void *)GetProcAddress(nt, "LdrProcessRelocationBlock");
    CHECK(nt && apply);
    unsigned char *buf = VirtualAlloc(NULL, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    unsigned char *guard = VirtualAlloc(NULL, 0x4000, MEM_RESERVE, PAGE_READWRITE);
    unsigned char *readonly = VirtualAlloc(NULL, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(buf && guard && readonly);
    unsigned char *page = buf + 1;
    unsigned char *entries = buf + 0x2001;
    const LONG_PTR diff = ((LONG_PTR)1 << 49) | 0x500060;
    memset(buf, 0xcc, 0x4000);
    USHORT codes[] = {0x1000, 0x2002, 0x3004, 0xaff8, 0x0000};
    USHORT initial16 = 0x505;
    ULONG initial32 = 0x50005;
    uint64_t initial64 = UINT64_MAX;
    memcpy(entries, codes, sizeof codes);
    memcpy(page, &initial16, 2);
    memcpy(page + 2, &initial16, 2);
    memcpy(page + 4, &initial32, 4);
    memcpy(page + 4088, &initial64, 8);

    SetLastError(0x12123344);
    CHECK((void *)apply((ULONG_PTR)page, 0, (PUSHORT)entries, 1) == entries);
    CHECK((void *)apply((ULONG_PTR)page, 5, (PUSHORT)entries, diff) == entries + sizeof codes);
    USHORT hi, lo;
    ULONG v;
    uint64_t wide;
    memcpy(&hi, page, 2);
    memcpy(&lo, page + 2, 2);
    memcpy(&v, page + 4, 4);
    memcpy(&wide, page + 4088, 8);
    CHECK(hi == 0x555 && lo == 0x565 && v == 0x550065 && wide == (uint64_t)diff - 1);
    CHECK(!memcmp(entries, codes, sizeof codes));
    CHECK(buf[0] == 0xcc && page[8] == 0xcc && page[4087] == 0xcc && page[4096] == 0xcc);
    CHECK(entries[-1] == 0xcc && entries[sizeof codes] == 0xcc);

    USHORT repeat[] = {0x2000, 0x2000};
    memcpy(entries, repeat, sizeof repeat);
    CHECK((void *)apply((ULONG_PTR)page, 2, (PUSHORT)entries, -1) == entries + 4);
    memcpy(&hi, page, 2);
    CHECK(hi == 0x553);
    unsigned char prior[8];
    memcpy(prior, page, 8);
    const USHORT bad[] = {0xf002, 0x4004, 0xaff9, 0x3fff};
    for (unsigned i = 0; i < sizeof bad / sizeof bad[0]; ++i) {
        memcpy(entries + 2, &bad[i], 2);
        CHECK(!apply((ULONG_PTR)page, 2, (PUSHORT)entries, 1));
    }
    CHECK(!apply((ULONG_PTR)entries, 1, (PUSHORT)entries, 1));
    CHECK(!apply((ULONG_PTR)page, 4097, (PUSHORT)entries, 1));
    CHECK(!apply((ULONG_PTR)&image_word, 1, (PUSHORT)entries, 1));
    CHECK(!apply((ULONG_PTR)page, 1, image_entries, 1));
    CHECK(!apply((ULONG_PTR)guard, 1, (PUSHORT)entries, 1));
    CHECK(!apply((ULONG_PTR)readonly, 1, (PUSHORT)entries, 1));
    CHECK(!apply((ULONG_PTR)page, 1, (PUSHORT)guard, 1));
    CHECK(!apply((ULONG_PTR)page, 1, (PUSHORT)readonly, 1));
    CHECK(!apply((ULONG_PTR)page, 1, (PUSHORT)(buf + 0x3fff), 1));
    CHECK(image_word == 0x44332211 && !memcmp(prior, page, 8));
    CHECK(GetLastError() == 0x12123344);
    CHECK(VirtualFree(guard, 0, MEM_RELEASE));
    CHECK(VirtualFree(readonly, 0, MEM_RELEASE));
    CHECK(VirtualFree(buf, 0, MEM_RELEASE));
    puts("PASS ntdll_relocation");
    return 0;
}
