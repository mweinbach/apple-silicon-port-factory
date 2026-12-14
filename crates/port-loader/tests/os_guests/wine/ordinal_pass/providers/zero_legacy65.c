// Win64 guest system-directory repair, with synthetic metadata only.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

typedef DWORD (WINAPI *fix_mapi_fn)(void);

static void put_u16(BYTE *p, uint16_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put_u32(BYTE *p, uint32_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
    p[2] = (BYTE)((v >> 16) & 0xFFu);
    p[3] = (BYTE)((v >> 24) & 0xFFu);
}

static void build_synthetic_pe(
    BYTE out[0x600],
    int pe32_plus,
    const char *const *exports,
    size_t count
) {
    memset(out, 0, 0x600);
    out[0] = 'M';
    out[1] = 'Z';
    put_u32(out + 0x3C, 0x80u);

    out[0x80] = 'P';
    out[0x81] = 'E';
    out[0x82] = 0;
    out[0x83] = 0;

    uint16_t machine = pe32_plus ? 0x8664u : 0x014Cu;
    uint16_t opt_size = pe32_plus ? 0xF0u : 0xE0u;
    put_u16(out + 0x84, machine);
    put_u16(out + 0x86, 1u);
    put_u16(out + 0x94, opt_size);
    put_u16(out + 0x96, 0x2002u);

    size_t opt = 0x98;
    put_u16(out + opt, pe32_plus ? 0x020Bu : 0x010Bu);
    put_u32(out + opt + 32, 0x1000u);
    put_u32(out + opt + 36, 0x200u);
    put_u32(out + opt + 60, 0x200u);
    size_t num_dirs_rel = pe32_plus ? 108 : 92;
    size_t data_dir_rel = pe32_plus ? 112 : 96;
    put_u32(out + opt + num_dirs_rel, 16u);
    if (count > 0) {
        put_u32(out + opt + data_dir_rel, 0x1000u);
        put_u32(out + opt + data_dir_rel + 4, 0x180u);
    }

    size_t sh = opt + opt_size;
    memcpy(out + sh, ".edata", 6);
    put_u32(out + sh + 8, 0x300u);
    put_u32(out + sh + 12, 0x1000u);
    put_u32(out + sh + 16, 0x400u);
    put_u32(out + sh + 20, 0x200u);

    if (count > 0) {
        size_t exp = 0x200;
        put_u32(out + opt + 56, 0x2000u);
        put_u32(out + sh + 36, 0x60000020u);
        put_u32(out + exp + 20, (uint32_t)count);
        put_u32(out + exp + 28, 0x1100u);
        put_u32(out + exp + 36, 0x1140u);
        put_u32(out + exp + 24, (uint32_t)count);
        put_u32(out + exp + 32, 0x1028u);
        size_t str_off = exp + 40 + count * 4;
        for (size_t i = 0; i < count; i++) {
            put_u32(out + 0x300 + i * 4, 0x1200u);
            put_u16(out + 0x340 + i * 2, (uint16_t)i);
            uint32_t rva = (uint32_t)(0x1000u + (str_off - exp));
            put_u32(out + exp + 40 + i * 4, rva);
            size_t len = strlen(exports[i]);
            memcpy(out + str_off, exports[i], len + 1);
            str_off += len + 1;
        }
    }
}

static int write_all(const char *path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileA(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok ? 1 : 0;
}

static int file_matches(const char *path, const BYTE *expected, DWORD len) {
    HANDLE h = CreateFileA(
        path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    BYTE buf[0x700];
    DWORD got = 0;
    BOOL ok = ReadFile(h, buf, sizeof(buf), &got, NULL);
    CloseHandle(h);
    return (ok && got == len && memcmp(buf, expected, len) == 0) ? 1 : 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(mapi && stub);
    CHECK(is_port_builtin(mapi) && is_port_builtin(stub));

    struct { WORD ord; const char *name; } slots[] = {
        { 252, "FixMAPI" },
        { 253, "FixMAPI@0" },
    };
    for (size_t i = 0; i < sizeof(slots) / sizeof(slots[0]); i++) {
        void *m_name = (void *)GetProcAddress(mapi, slots[i].name);
        void *m_ord = (void *)GetProcAddress(mapi, MAKEINTRESOURCEA(slots[i].ord));
        void *s_name = (void *)GetProcAddress(stub, slots[i].name);
        void *s_ord = (void *)GetProcAddress(stub, MAKEINTRESOURCEA(slots[i].ord));
        CHECK(m_name && m_name == m_ord && s_name && s_name == s_ord);
    }

    fix_mapi_fn pFixMapi = (fix_mapi_fn)(void *)GetProcAddress(mapi, "FixMAPI");
    fix_mapi_fn pFixMapi0 = (fix_mapi_fn)(void *)GetProcAddress(mapi, "FixMAPI@0");
    fix_mapi_fn pFixStub = (fix_mapi_fn)(void *)GetProcAddress(stub, "FixMAPI");
    fix_mapi_fn pFixStub0 = (fix_mapi_fn)(void *)GetProcAddress(stub, "FixMAPI@0");
    char sysdir[MAX_PATH];
    UINT slen = GetSystemDirectoryA(sysdir, MAX_PATH);
    CHECK(slen > 0 && slen < MAX_PATH - 32);

    // Ensure guest Windows\System32 exists inside the isolated temporary drive.
    CreateDirectoryA("C:\\Windows", NULL);
    CreateDirectoryA(sysdir, NULL);

    char p_mapi32[MAX_PATH], p_mapistub[MAX_PATH], p_mapi32x[MAX_PATH];
    snprintf(p_mapi32, sizeof(p_mapi32), "%s\\mapi32.dll", sysdir);
    snprintf(p_mapistub, sizeof(p_mapistub), "%s\\mapistub.dll", sysdir);
    snprintf(p_mapi32x, sizeof(p_mapi32x), "%s\\mapi32x.dll", sysdir);
    static const char *const stub_exports[] = { "FixMAPI", "GetOutlookVersion" };
    static const char *const other_exports[] = { "MAPILogon", "MAPISendMail" };
    BYTE src[0x600], old[0x600];
    build_synthetic_pe(src, 1, stub_exports, 2);
    build_synthetic_pe(old, 1, other_exports, 2);
    // LoadLibrary materializes the builtin image on this fixture's private C: drive.
    CHECK(DeleteFileA(p_mapistub));
    CHECK(write_all(p_mapi32, old, sizeof(old)));
    CHECK(pFixMapi() == ERROR_FILE_NOT_FOUND);
    CHECK(file_matches(p_mapi32, old, sizeof(old)));
    CHECK(write_all(p_mapistub, src, 0x240));
    CHECK(pFixStub0() == ERROR_BAD_EXE_FORMAT && file_matches(p_mapi32, old, sizeof(old)));
    CHECK(write_all(p_mapistub, src, sizeof(src)));
    char stage[MAX_PATH];
    snprintf(stage, sizeof(stage), "%s\\fixmapi.tmp", sysdir);
    CHECK(write_all(stage, old, sizeof(old)));
    CHECK(pFixMapi0() == ERROR_FILE_EXISTS);
    CHECK(file_matches(stage, old, sizeof(old)) && file_matches(p_mapi32, old, sizeof(old)));
    CHECK(DeleteFileA(stage));
    CHECK(pFixMapi0() == 0 && file_matches(p_mapi32x, old, sizeof(old)));
    CHECK(file_matches(p_mapi32, src, sizeof(src)) && pFixStub() == 0);
    CHECK(write_all(p_mapi32, old, sizeof(old)));
    CHECK(pFixStub0() == ERROR_ALREADY_EXISTS && file_matches(p_mapi32, old, sizeof(old)));
    CHECK(DeleteFileA(p_mapi32));
    CHECK(pFixStub0() == 0 && file_matches(p_mapi32, src, sizeof(src)));
    CHECK(DeleteFileA(p_mapi32) && DeleteFileA(p_mapistub) && DeleteFileA(p_mapi32x));
    puts("PASS zero_legacy65");
    return 0;
}
