// Verified Win64 dynamic guest test for win32u keyboard layout loading syscall
// backed by win32u/kbd86.rs:
// - NtUserLoadKeyboardLayoutEx
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS 0u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_FLAGS
#define ERROR_INVALID_FLAGS 1004u
#endif
#ifndef ERROR_INVALID_KEYBOARD_HANDLE
#define ERROR_INVALID_KEYBOARD_HANDLE 1457u
#endif

#ifndef KLF_ACTIVATE
#define KLF_ACTIVATE 0x00000001u
#endif
#ifndef KLF_SUBSTITUTE_OK
#define KLF_SUBSTITUTE_OK 0x00000002u
#endif
#ifndef KLF_REORDER
#define KLF_REORDER 0x00000008u
#endif
#define KLF_FAILSAFE_0200 0x00000200u
#define KLF_SHIFTLOCK_BIT 0x20000000u
#define KLF_RESET_BIT     0x40000000u

#define DEFAULT_US_HKL_U32  0x04090409u
#define KBD_TABLES_EX_SIZE  0x318u
#define INPUT_LOCALE_SIZE   0x40u

typedef struct {
    uint16_t Length;
    uint16_t MaximumLength;
    uint32_t Pad;
    WCHAR *Buffer;
} KbdUnicodeString;

typedef char assert_kbd_us_size[(sizeof(KbdUnicodeString) == 16) ? 1 : -1];

typedef HKL (WINAPI *LoadKbdLayoutExFn)(
    HANDLE, DWORD, DWORD, const void *, HKL, const void *, DWORD, UINT);
typedef BOOL (WINAPI *GetInputLocaleInfoFn)(HKL, void *);
typedef HKL (WINAPI *GetKbdLayoutFn)(DWORD);
typedef int (WINAPI *GetKbdLayoutListFn)(int, HKL *);
typedef BOOL (WINAPI *GetKbdLayoutNameWFn)(LPWSTR);

typedef LONG (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *RegQueryValueExWFn)(
    HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *RegSetValueExWFn)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

static void wr_u16(unsigned char *p, size_t off, uint16_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void init_us(KbdUnicodeString *us, WCHAR *buf) {
    size_t n = wcslen(buf);
    us->Length = (uint16_t)(n * sizeof(WCHAR));
    us->MaximumLength = (uint16_t)((n + 1u) * sizeof(WCHAR));
    us->Pad = 0u;
    us->Buffer = buf;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE adv  = LoadLibraryA("advapi32.dll");
    CHECK(w32u && u32 && adv && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserLoadKeyboardLayoutEx, LoadKbdLayoutExFn);
    BIND(w32u, NtUserGetInputLocaleInfo, GetInputLocaleInfoFn);
    BIND(u32, GetKeyboardLayout, GetKbdLayoutFn);
    BIND(u32, GetKeyboardLayoutList, GetKbdLayoutListFn);
    BIND(u32, GetKeyboardLayoutNameW, GetKbdLayoutNameWFn);
    BIND(adv, RegCreateKeyExW, RegCreateKeyExWFn);
    BIND(adv, RegQueryValueExW, RegQueryValueExWFn);
    BIND(adv, RegSetValueExW, RegSetValueExWFn);
    BIND(adv, RegDeleteValueW, RegDeleteValueWFn);
    BIND(adv, RegCloseKey, RegCloseKeyFn);

    // Prepare a real temporary disk file (read handle + write-only handle) and an event.
    WCHAR tmp_dir[260];
    memset(tmp_dir, 0, sizeof(tmp_dir));
    DWORD dir_len = GetTempPathW(260u, tmp_dir);
    CHECK(dir_len > 0u && dir_len < 240u);

    WCHAR file_path[260];
    memset(file_path, 0, sizeof(file_path));
    CHECK(GetTempFileNameW(tmp_dir, L"k86", 0u, file_path) != 0u);

    const char payload[8] = "KBD86OK";
    {
        HANDLE h_init = CreateFileW(
            file_path, GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
            CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h_init != INVALID_HANDLE_VALUE);
        DWORD written = 0u;
        CHECK(WriteFile(h_init, payload, sizeof(payload), &written, NULL));
        CHECK(written == sizeof(payload));
        CHECK(CloseHandle(h_init));
    }

    HANDLE h_read = CreateFileW(
        file_path, GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
        OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h_read != INVALID_HANDLE_VALUE);

    HANDLE h_write_only = CreateFileW(
        file_path, GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
        OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h_write_only != INVALID_HANDLE_VALUE);

    HANDLE h_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(h_event != NULL);

    void *noacc_page = VirtualAlloc(NULL, 4096u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noacc_page != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(noacc_page, 4096u, PAGE_NOACCESS, &old_prot));

    WCHAR us_klid_chars[12] = L"00000409";
    KbdUnicodeString us_klid;
    init_us(&us_klid, us_klid_chars);

    // ------------------------------------------------------------------
    // 1. Positive: load/activate US layout, preserve LastError & hfile,
    //    and interoperate with GetKeyboardLayout / List / Name / LocaleInfo.
    // ------------------------------------------------------------------
    {
        SetLastError(0x1357u);
        HKL loaded = NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &us_klid,
            DEFAULT_US_HKL_U32, KLF_ACTIVATE | KLF_REORDER);
        CHECK(loaded == (HKL)(uintptr_t)DEFAULT_US_HKL_U32);
        CHECK(GetLastError() == 0x1357u);
        CHECK(GetKeyboardLayout(0u) == loaded);

        HKL list[8];
        int count = GetKeyboardLayoutList(8, list);
        CHECK(count >= 1);
        int found = 0;
        for (int i = 0; i < count; ++i) {
            if (list[i] == loaded) {
                found = 1;
            }
        }
        CHECK(found);

        WCHAR layout_name[16];
        memset(layout_name, 0, sizeof(layout_name));
        CHECK(GetKeyboardLayoutNameW(layout_name));
        CHECK(wcscmp(layout_name, L"00000409") == 0);

        unsigned char info[INPUT_LOCALE_SIZE];
        memset(info, 0, sizeof(info));
        wr_u32(info, 0u, INPUT_LOCALE_SIZE);
        CHECK(NtUserGetInputLocaleInfo(loaded, info));
        CHECK(rd_u64(info, 0x08u) == (uint64_t)(uintptr_t)loaded);

        // Caller's file handle must still be open and readable.
        char read_back[8];
        memset(read_back, 0, sizeof(read_back));
        DWORD got = 0u;
        CHECK(ReadFile(h_read, read_back, sizeof(read_back), &got, NULL));
        CHECK(got == sizeof(payload));
        CHECK(memcmp(read_back, payload, sizeof(payload)) == 0);
    }

    // ------------------------------------------------------------------
    // 2. Positive: unaligned UNICODE_STRING & optional 0x318-byte
    //    kbd_tables_ex (uCount < 8) + existing-HKL fast path.
    // ------------------------------------------------------------------
    {
        unsigned char tables_raw[KBD_TABLES_EX_SIZE + 2u];
        memset(tables_raw, 0x5au, sizeof(tables_raw));
        memset(tables_raw + 1u, 0, KBD_TABLES_EX_SIZE);
        wr_u32(tables_raw, 1u, 1u);
        wr_u64(tables_raw, 1u + 0x288u, (uint64_t)(uintptr_t)h_read);

        unsigned char us_raw[sizeof(KbdUnicodeString) + 2u];
        memset(us_raw, 0x3cu, sizeof(us_raw));
        wr_u16(us_raw, 1u + 0u, us_klid.Length);
        wr_u16(us_raw, 1u + 2u, us_klid.MaximumLength);
        wr_u32(us_raw, 1u + 4u, 0u);
        wr_u64(us_raw, 1u + 8u, (uint64_t)(uintptr_t)us_klid.Buffer);

        SetLastError(0x2468u);
        HKL fast = NtUserLoadKeyboardLayoutEx(
            h_read, 0x40u, 0u, tables_raw + 1u,
            (HKL)(uintptr_t)DEFAULT_US_HKL_U32, us_raw + 1u, 0x0409u, 0u);
        CHECK(fast == (HKL)(uintptr_t)DEFAULT_US_HKL_U32);
        CHECK(GetLastError() == 0x2468u);
        CHECK(tables_raw[0] == 0x5au && tables_raw[KBD_TABLES_EX_SIZE + 1u] == 0x5au);
        CHECK(us_raw[0] == 0x3cu && us_raw[sizeof(KbdUnicodeString) + 1u] == 0x3cu);
    }

    // ------------------------------------------------------------------
    // 3. Positive/Negative: HKCU\Keyboard Layout\Substitutes with and
    //    without KLF_SUBSTITUTE_OK.
    // ------------------------------------------------------------------
    {
        HKEY hkey = NULL;
        CHECK(RegCreateKeyExW(
            HKEY_CURRENT_USER, L"Keyboard Layout\\Substitutes", 0u, NULL, 0u,
            KEY_READ | KEY_WRITE, NULL, &hkey, NULL) == ERROR_SUCCESS);

        DWORD prev_type = 0u;
        BYTE prev_data[64];
        DWORD prev_size = sizeof(prev_data);
        int had_prev = (RegQueryValueExW(
            hkey, L"00000407", NULL, &prev_type, prev_data, &prev_size) == ERROR_SUCCESS);

        const WCHAR sub_val[9] = L"00000409";
        CHECK(RegSetValueExW(
            hkey, L"00000407", 0u, REG_SZ,
            (const BYTE *)sub_val, (DWORD)sizeof(sub_val)) == ERROR_SUCCESS);

        WCHAR de_chars[12] = L"00000407";
        KbdUnicodeString de_us;
        init_us(&de_us, de_chars);

        SetLastError(0x3579u);
        HKL sub_hkl = NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &de_us,
            DEFAULT_US_HKL_U32, KLF_SUBSTITUTE_OK | KLF_ACTIVATE);
        CHECK(sub_hkl == (HKL)(uintptr_t)DEFAULT_US_HKL_U32);
        CHECK(GetLastError() == 0x3579u);

        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &de_us,
            DEFAULT_US_HKL_U32, KLF_ACTIVATE) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_KEYBOARD_HANDLE);

        if (had_prev) {
            CHECK(RegSetValueExW(
                hkey, L"00000407", 0u, prev_type, prev_data, prev_size) == ERROR_SUCCESS);
        } else {
            (void)RegDeleteValueW(hkey, L"00000407");
        }
        CHECK(RegCloseKey(hkey) == ERROR_SUCCESS);
    }

    // ------------------------------------------------------------------
    // 4. Negative: forbidden flags, privileged KLF_RESET, KLF_SHIFTLOCK.
    // ------------------------------------------------------------------
    {
        const UINT bad_flags[5] = { 0x20u, 0x40u, 0x400u, 0x01000000u, KLF_RESET_BIT };
        for (size_t i = 0; i < sizeof(bad_flags) / sizeof(bad_flags[0]); ++i) {
            SetLastError(0u);
            CHECK(NtUserLoadKeyboardLayoutEx(
                h_read, 0u, 0u, NULL, NULL, &us_klid,
                DEFAULT_US_HKL_U32, bad_flags[i]) == NULL);
            CHECK(GetLastError() == ERROR_INVALID_FLAGS);
        }

        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &us_klid,
            DEFAULT_US_HKL_U32, KLF_SHIFTLOCK_BIT) == NULL);
        CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    }

    // ------------------------------------------------------------------
    // 5. Negative: UNICODE_STRING probes, misalignment, length & overflow.
    // ------------------------------------------------------------------
    {
        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, NULL, DEFAULT_US_HKL_U32, 0u) == NULL);
        CHECK(GetLastError() == ERROR_NOACCESS);

        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, noacc_page, DEFAULT_US_HKL_U32, 0u) == NULL);
        CHECK(GetLastError() == ERROR_NOACCESS);

        KbdUnicodeString odd_buf = us_klid;
        odd_buf.Buffer = (WCHAR *)((uintptr_t)us_klid_chars + 1u);
        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &odd_buf, DEFAULT_US_HKL_U32, 0u) == NULL);
        CHECK(GetLastError() == ERROR_NOACCESS);

        KbdUnicodeString bad_len = us_klid;
        bad_len.Length = 18u;
        bad_len.MaximumLength = 16u;
        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &bad_len, DEFAULT_US_HKL_U32, 0u) == NULL);
        CHECK(GetLastError() == ERROR_NOACCESS);

        KbdUnicodeString odd_len = us_klid;
        odd_len.Length = 15u;
        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &odd_len, DEFAULT_US_HKL_U32, 0u) == NULL);
        CHECK(GetLastError() == ERROR_NOACCESS);

        WCHAR long_chars[12] = L"000004091";
        KbdUnicodeString long_us;
        init_us(&long_us, long_chars);
        SetLastError(0x4242u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &long_us, DEFAULT_US_HKL_U32, 0u) == NULL);
        CHECK(GetLastError() == 0x4242u);
    }

    // ------------------------------------------------------------------
    // 6. Negative: kbd_tables_ex count/access, invalid hfile, dwKLID & hkl.
    // ------------------------------------------------------------------
    {
        unsigned char bad_tables[KBD_TABLES_EX_SIZE];
        memset(bad_tables, 0, sizeof(bad_tables));
        wr_u32(bad_tables, 0u, 8u);
        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, bad_tables, NULL, &us_klid, DEFAULT_US_HKL_U32, 0u) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, noacc_page, NULL, &us_klid, DEFAULT_US_HKL_U32, 0u) == NULL);
        CHECK(GetLastError() == ERROR_NOACCESS);

        HANDLE bad_handles[4] = { NULL, INVALID_HANDLE_VALUE, h_event, h_write_only };
        for (size_t i = 0; i < sizeof(bad_handles) / sizeof(bad_handles[0]); ++i) {
            SetLastError(0x7777u);
            CHECK(NtUserLoadKeyboardLayoutEx(
                bad_handles[i], 0u, 0u, NULL, NULL, &us_klid, DEFAULT_US_HKL_U32, 0u) == NULL);
            CHECK(GetLastError() == 0u);
        }

        SetLastError(0x7777u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            NULL, 0u, 0u, NULL, NULL, &us_klid, DEFAULT_US_HKL_U32, KLF_FAILSAFE_0200) == NULL);
        CHECK(GetLastError() == 0x7777u);

        SetLastError(0x5151u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &us_klid, 0u, 0u) == NULL);
        CHECK(GetLastError() == 0x5151u);

        SetLastError(0x5252u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, (HKL)(uintptr_t)0x12345678u,
            &us_klid, DEFAULT_US_HKL_U32, 0u) == NULL);
        CHECK(GetLastError() == 0x5252u);

        SetLastError(0u);
        CHECK(NtUserLoadKeyboardLayoutEx(
            h_read, 0u, 0u, NULL, NULL, &us_klid, 0x04070407u, 0u) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_KEYBOARD_HANDLE);
    }

    CHECK(VirtualFree(noacc_page, 0u, MEM_RELEASE));
    CHECK(CloseHandle(h_event));
    CHECK(CloseHandle(h_write_only));
    CHECK(CloseHandle(h_read));
    CHECK(DeleteFileW(file_path));

    puts("PASS zero_kbd86");
    return 0;
}
