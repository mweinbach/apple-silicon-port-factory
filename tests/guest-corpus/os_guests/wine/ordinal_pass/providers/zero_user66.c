#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif

#define INPUT_LOCALE_INFO_SIZE   0x40u
typedef BOOL   (WINAPI *GetInputLocaleInfoFn)(HKL, void *);
typedef HKL    (WINAPI *GetKbdLayoutFn)(DWORD);
typedef int    (WINAPI *GetKbdLayoutListFn)(int, HKL *);
static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserGetInputLocaleInfo, GetInputLocaleInfoFn);
    BIND(u32, GetKeyboardLayout, GetKbdLayoutFn);
    BIND(u32, GetKeyboardLayoutList, GetKbdLayoutListFn);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    {
        uint32_t sz = INPUT_LOCALE_INFO_SIZE;
        memcpy(ro_page, &sz, sizeof(sz));
    }
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));

    // ------------------------------------------------------------------
    // 1. NtUserGetInputLocaleInfo (HKL resolution, 64-byte layout, errors)
    // ------------------------------------------------------------------
    {
        HKL active = GetKeyboardLayout(0);
        CHECK(active != NULL);
        int n_hkls = GetKeyboardLayoutList(0, NULL);
        CHECK(n_hkls >= 1);

        WCHAR exe_path[260];
        memset(exe_path, 0, sizeof(exe_path));
        DWORD exe_len = GetModuleFileNameW(NULL, exe_path, 260);
        CHECK(exe_len > 0 && exe_len < 260);
        const WCHAR *base = exe_path;
        for (DWORD i = 0; i < exe_len; ++i) {
            if (exe_path[i] == L'\\' || exe_path[i] == L'/') {
                base = exe_path + i + 1;
            }
        }
        WCHAR exp_name[16];
        memset(exp_name, 0, sizeof(exp_name));
        size_t base_len = wcslen(base);
        if (base_len > 15) base_len = 15;
        memcpy(exp_name, base, base_len * sizeof(WCHAR));
        exp_name[base_len] = 0;

        HKL queries[4] = {
            NULL,
            (HKL)(uintptr_t)1u,
            (HKL)(uintptr_t)((uint16_t)(uintptr_t)active),
            active,
        };
        unsigned char raw[INPUT_LOCALE_INFO_SIZE + 2];
        for (size_t qi = 0; qi < sizeof(queries) / sizeof(queries[0]); ++qi) {
            memset(raw, 0x5a, sizeof(raw));
            wr_u32(raw, 1, INPUT_LOCALE_INFO_SIZE);
            SetLastError(0x1357u);
            CHECK(NtUserGetInputLocaleInfo(queries[qi], raw + 1));
            CHECK(GetLastError() == 0x1357u);
            CHECK(raw[0] == 0x5a && raw[INPUT_LOCALE_INFO_SIZE + 1] == 0x5a);

            const unsigned char *info = raw + 1;
            CHECK(rd_u32(info, 0x00) == INPUT_LOCALE_INFO_SIZE);
            CHECK(rd_u32(info, 0x04) == 0u);
            CHECK(rd_u64(info, 0x08) == (uint64_t)(uintptr_t)active);
            CHECK(rd_u32(info, 0x10) == 0x0409u);
            CHECK(rd_u32(info, 0x14) == 1252u);
            CHECK(rd_u32(info, 0x18) == 0u);
            CHECK(rd_u32(info, 0x1c) == 0u);

            WCHAR got_name[16];
            memcpy(got_name, info + 0x20, sizeof(got_name));
            CHECK(got_name[15] == 0);
            CHECK(memcmp(got_name, exp_name, sizeof(got_name)) == 0);
        }

        // Unknown / non-canonical HKLs fail with ERROR_INVALID_HANDLE (6) without mutating output.
        HKL bad_hkls[3] = {
            (HKL)(uintptr_t)0x12345678u,
            (HKL)(uintptr_t)0x0407u,
            (HKL)(uintptr_t)0x0001000004090409ULL,
        };
        for (size_t bi = 0; bi < sizeof(bad_hkls) / sizeof(bad_hkls[0]); ++bi) {
            memset(raw, 0x5a, sizeof(raw));
            wr_u32(raw, 1, INPUT_LOCALE_INFO_SIZE);
            SetLastError(0);
            CHECK(!NtUserGetInputLocaleInfo(bad_hkls[bi], raw + 1));
            CHECK(GetLastError() == ERROR_INVALID_HANDLE);
            CHECK(raw[5] == 0x5a);
        }

        // NULL output and mismatched cbSize fail with ERROR_INVALID_PARAMETER (87).
        SetLastError(0);
        CHECK(!NtUserGetInputLocaleInfo(NULL, NULL));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        uint32_t bad_sizes[3] = { 0u, 0x38u, 0x44u };
        for (size_t si = 0; si < sizeof(bad_sizes) / sizeof(bad_sizes[0]); ++si) {
            memset(raw, 0x5a, sizeof(raw));
            wr_u32(raw, 1, bad_sizes[si]);
            SetLastError(0);
            CHECK(!NtUserGetInputLocaleInfo(NULL, raw + 1));
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK(raw[5] == 0x5a);
        }

        // Read-only output buffer fails with ERROR_NOACCESS (998).
        SetLastError(0);
        CHECK(!NtUserGetInputLocaleInfo(NULL, ro_page));
        CHECK(GetLastError() == ERROR_NOACCESS);
    }

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    puts("PASS zero_user66");
    return 0;
}
