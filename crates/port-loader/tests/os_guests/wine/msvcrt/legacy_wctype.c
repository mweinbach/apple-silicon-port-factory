#undef _WIN32_WINNT
#include "check.h"

#define PROC(dll, id, ret, name, ...)                                  \
    ret(__cdecl *id)(__VA_ARGS__) = (void *)GetProcAddress(dll, name); \
    CHECK(id)

typedef unsigned short Unit;
typedef unsigned char Byte;

/* Tail-call the real two-WORD target with dirty high bits in both registers.
 * Keep the caller's Win64 shadow space and return address unchanged. */
typedef int(__cdecl *Classify)(Unit, Unit);
extern int dirty_mask(Classify, unsigned, unsigned);
__asm__(".text\n"
        ".p2align 4\n"
        "dirty_mask:\n"
        "movq %rcx, %rax\n"
        "movl %edx, %ecx\n"
        "movl %r8d, %edx\n"
        "jmpq *%rax\n");

static int check_locale(HMODULE dll) {
    PROC(dll, create, void *, "_create_locale", int, const char *);
    PROC(dll, destroy, void, "_free_locale", void *);
    PROC(dll, is_kana, int, "_ismbbkprint_l", unsigned, void *);
    PROC(dll, search, Byte *, "_mbsstr_l", const Byte *, const Byte *, void *);
    PROC(dll, step, Byte *, "_mbsninc_l", const Byte *, size_t, void *);
    PROC(dll, fill, int, "_mbsnset_s_l", Byte *, size_t, unsigned, size_t, void *);
    PROC(dll, length, size_t, "_mbstrnlen_l", const char *, size_t, void *);
    void *jp = create(0, "Japanese_Japan.932");
    CHECK(jp);
    CHECK(is_kana(0xa1, jp) && !is_kana(0x82, jp));
    const Byte text[] = {0x95, 0x5c, 0x5c, 0};
    const Byte query[] = {0x5c, 0};
    CHECK(search(text, query, jp) == text + 2);
    CHECK(step(text, 1, jp) == text + 2);
    CHECK(length((const char *)text, sizeof(text), jp) == 2);
    Byte dst[] = "!1234?";
    dst[5] = 0;
    CHECK(fill(dst + 1, 5, 0x82a0, 1, jp) == 0);
    CHECK(dst[0] == '!' && dst[1] == 0x82 && dst[2] == 0xa0 && dst[3] == '3' && !dst[5]);
    destroy(jp);
    return 0;
}

int main(void) {
    const wchar_t *names[] = {L"crtdll.dll",   L"msvcrt.dll",   L"msvcr80.dll", L"msvcr90.dll",
                              L"msvcr100.dll", L"msvcr110.dll", L"msvcr120.dll"};
    HMODULE handles[7];
    Unit **slots[7] = {0};
    for (int i = 0; i < 7; ++i) {
        const int vc12 = i == 6;
        HMODULE dll = handles[i] = LoadLibraryW(names[i]);
        CHECK(dll);
        PROC(dll, mask, int, "iswctype", Unit, Unit);
        PROC(dll, legacy_mask, int, "is_wctype", Unit, Unit);
        PROC(dll, digit, int, "iswdigit", Unit);
        CHECK(mask(9, 0xffff) == (vc12 ? 0x28 : 0x68));
        CHECK(legacy_mask(0xa0, 0xffff) == (vc12 ? 0x08 : 0x48));
        CHECK(mask(0x85, 0xffff) == 0x20 && mask(0xaa, 0xffff) == 0x10);
        CHECK(mask(0xffff, 0xffff) == 0 && mask('A', 0xffff) == 0x181);
        CHECK(dirty_mask(mask, 0xabcd0041U, 0xdeaf01ffU) == 0x181);
        CHECK(dirty_mask(legacy_mask, 0x9876ffffU, 0x7654ffffU) == 0);
        CHECK(dirty_mask(mask, 0x11110009U, 0x2222ffffU) == (vc12 ? 0x28 : 0x68));
        CHECK(digit(0xb2) == (vc12 ? 0 : 4));
        if (i == 0)
            continue;
        PROC(dll, table, const Unit *, "__pwctype_func", void);
        const Unit *data = (const Unit *)(void *)GetProcAddress(dll, "_wctype");
        Unit **slot = slots[i] = (Unit **)(void *)GetProcAddress(dll, "_pwctype");
        CHECK(slot && data && data[0] == 0 && *slot == data + 1 && table() == *slot);
        CHECK(data[10] == (vc12 ? 0x28 : 0x68));
        for (int j = 1; j < i; ++j)
            CHECK(slots[j] != slot && *slots[j] != *slot);
        if (i == 1)
            continue;
        PROC(dll, get_slot, Unit **, "__p__pwctype", void);
        CHECK(get_slot() == slot);
        Unit redirected[256] = {0};
        redirected['#'] = 4;
        Unit *saved = *slot;
        *slot = redirected;
        int changed = digit('#');
        *slot = saved;
        CHECK(changed == 4 && digit('#') == 0);
        CHECK(check_locale(dll) == 0);
    }
    for (int i = 6; i >= 0; --i)
        CHECK(FreeLibrary(handles[i]));
    puts("PASS legacy_wctype");
    return 0;
}
