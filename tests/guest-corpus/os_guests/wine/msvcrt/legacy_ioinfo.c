// Inspect the Win64 low-level I/O views with the 56-byte pre-80 and
// 88-byte VC8–12 strides. All streams are anonymous temporary files.
#undef _WIN32_WINNT
#include "check.h"

static intptr_t handle_at(const volatile unsigned char *p) {
    return *(const volatile intptr_t *)p;
}
static unsigned exflag_at(const volatile unsigned char *p) {
    return *(const volatile unsigned *)(p + 12);
}

static int inspect(const WCHAR *version) {
    HMODULE old = LoadLibraryW(L"msvcrt.dll");
    HMODULE vc = LoadLibraryW(version);
    CHECK(old && vc);
    volatile unsigned char **old_table = (void *)GetProcAddress(old, "__pioinfo");
    volatile unsigned char **vc_table = (void *)GetProcAddress(vc, "__pioinfo");
    volatile unsigned char *old_bad = (void *)GetProcAddress(old, "__badioinfo");
    volatile unsigned char *vc_bad = (void *)GetProcAddress(vc, "__badioinfo");
    CHECK(old_table && vc_table && old_table != vc_table);
    CHECK(old_bad && vc_bad && old_bad != vc_bad);
    CHECK(handle_at(old_bad) == -1 && old_bad[8] == 0x80);
    CHECK(handle_at(vc_bad) == -1 && vc_bad[8] == 0x80);

    FILE *(__cdecl * make)(void) = (void *)GetProcAddress(vc, "tmpfile");
    int(__cdecl * descriptor)(FILE *) = (void *)GetProcAddress(old, "_fileno");
    intptr_t(__cdecl * oshandle)(int) = (void *)GetProcAddress(vc, "_get_osfhandle");
    int(__cdecl * mode)(int, int) = (void *)GetProcAddress(old, "_setmode");
    int(__cdecl * destroy)(FILE *) = (void *)GetProcAddress(vc, "fclose");
    CHECK(make && descriptor && oshandle && mode && destroy);
    FILE *fp = make();
    CHECK(fp);
    int fd = descriptor(fp);
    CHECK(fd >= 3 && fd < 2048);
    unsigned block = (unsigned)fd / 32, index = (unsigned)fd % 32;
    CHECK(old_table[block] && vc_table[block]);
    volatile unsigned char *older = old_table[block] + 56 * index;
    volatile unsigned char *later = vc_table[block] + 88 * index;
    CHECK((older[8] & 0x81) == 1 && (later[8] & 0x81) == 1);
    CHECK(exflag_at(older) == 4 && exflag_at(later) == 1 && later[56] == 0);
    intptr_t os = oshandle(fd);
    CHECK(os != -1 && os != 0);
    CHECK(handle_at(older) == os && handle_at(later) == os);
    CHECK(mode(fd, 0x40000) == 0x8000);
    CHECK((older[8] & 0x81) == 0x81 && (later[8] & 0x81) == 0x81);
    CHECK(exflag_at(older) == 5 && exflag_at(later) == 1 && later[56] == 1);
    CHECK(mode(fd, 0x20000) >= 0);
    CHECK(exflag_at(older) == 6 && later[56] == 2);
    CHECK(!destroy(fp));
    CHECK(handle_at(older) == -1 && handle_at(later) == -1);
    CHECK(!older[8] && !later[8]);
    CHECK(exflag_at(older) == 6 && exflag_at(later) == 1 && later[56] == 2);
    CHECK(FreeLibrary(vc) && FreeLibrary(old));
    return 0;
}

int main(void) {
    CHECK(!inspect(L"msvcr80.dll"));
    CHECK(!inspect(L"msvcr100.dll"));
    CHECK(!inspect(L"msvcr120.dll"));
    puts("PASS legacy_ioinfo");
    return 0;
}
