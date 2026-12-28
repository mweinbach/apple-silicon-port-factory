// Dynamic Win64 guest test for bluetoothapis.dll radio software-switch export
// (radio196):
//   BthpIsRadioSoftwareEnabled
//
// Also confirms withheld inert/hardware exports remain distinct non-NULL
// exception thunks:
//   BthpIsConnectableByDefault, BthpIsDiscoverableByDefault, BthpIsDiscoverable
//
// Strictly guest-local: uses an isolated sandbox directory under GetTempPathW,
// writes temporary non-PE and exportless PE64 DLL fixtures, exercises HKLM
// BTHPORT\Parameters\Radio Support\SupportDLL (REG_SZ & REG_EXPAND_SZ, env var
// expansion, relative/missing/overlong rejection), live guest
// IsBluetoothRadioEnabled callback dispatch (TRUE, FALSE, Win32 error, NULL,
// odd-aligned buffer with sentinels, and 0x4000 guard-page boundaries), and
// cleans up all registry keys, env vars, files, and directories before exit.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(lib, type, name) \
    type p_##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p_##name != NULL)

#define PAGE_STRIDE 0x4000u

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS 0u
#endif
#ifndef ERROR_PATH_NOT_FOUND
#define ERROR_PATH_NOT_FOUND 3u
#endif
#ifndef ERROR_NOT_READY
#define ERROR_NOT_READY 21u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_PROC_NOT_FOUND
#define ERROR_PROC_NOT_FOUND 127u
#endif
#ifndef ERROR_BAD_EXE_FORMAT
#define ERROR_BAD_EXE_FORMAT 193u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif

#ifndef HKEY_LOCAL_MACHINE
#define HKEY_LOCAL_MACHINE ((HKEY)(ULONG_PTR)0x80000002u)
#endif
#ifndef KEY_ALL_ACCESS
#define KEY_ALL_ACCESS 0x000F003Fu
#endif
#ifndef REG_SZ
#define REG_SZ 1u
#endif
#ifndef REG_EXPAND_SZ
#define REG_EXPAND_SZ 2u
#endif
#ifndef REG_BINARY
#define REG_BINARY 3u
#endif
#ifndef REG_DWORD
#define REG_DWORD 4u
#endif

typedef DWORD (WINAPI *fn_BthpIsRadioSoftwareEnabled)(BOOL *pfEnabled);
typedef DWORD (WINAPI *fn_BthpEnableRadioSoftware)(BOOL enabled);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, DWORD, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *fn_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static const WCHAR RADIO_SUPPORT_KEY[] =
    L"System\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Radio Support";

static volatile int g_cb_mode = 0;
static volatile DWORD g_cb_calls = 0;
static void *volatile g_cb_last_ptr = NULL;

__declspec(dllexport) DWORD WINAPI BluetoothEnableRadio(BOOL enabled) {
    if (enabled != TRUE && enabled != FALSE) return ERROR_INVALID_PARAMETER;
    g_cb_mode = enabled ? 0 : 1;
    return ERROR_SUCCESS;
}

__declspec(dllexport) DWORD WINAPI IsBluetoothRadioEnabled(BOOL *pfEnabled) {
    g_cb_calls++;
    g_cb_last_ptr = (void *)pfEnabled;
    if (pfEnabled == NULL) {
        return ERROR_INVALID_PARAMETER;
    }
    if (g_cb_mode == 0) {
        BOOL val = TRUE;
        memcpy(pfEnabled, &val, sizeof(val));
        return ERROR_SUCCESS;
    }
    if (g_cb_mode == 1) {
        BOOL val = FALSE;
        memcpy(pfEnabled, &val, sizeof(val));
        return ERROR_SUCCESS;
    }
    return ERROR_NOT_READY;
}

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

static void put_u64(BYTE *p, uint64_t v) {
    put_u32(p, (uint32_t)(v & 0xFFFFFFFFu));
    put_u32(p + 4, (uint32_t)(v >> 32));
}

static void format_hex8_w(WCHAR *dst, DWORD v) {
    static const WCHAR hex[16] = {
        L'0', L'1', L'2', L'3', L'4', L'5', L'6', L'7',
        L'8', L'9', L'A', L'B', L'C', L'D', L'E', L'F'
    };
    for (int i = 7; i >= 0; i--) {
        dst[7 - i] = hex[(v >> (i * 4)) & 0xFu];
    }
    dst[8] = L'\0';
}

static int join_w(WCHAR *dst, size_t cap, const WCHAR *dir, const WCHAR *leaf) {
    size_t dlen = wcslen(dir);
    size_t llen = wcslen(leaf);
    while (dlen > 0 && (dir[dlen - 1] == L'\\' || dir[dlen - 1] == L'/')) {
        dlen--;
    }
    if (dlen + 1 + llen + 1 > cap) {
        dst[0] = L'\0';
        return 0;
    }
    memcpy(dst, dir, dlen * sizeof(WCHAR));
    dst[dlen++] = L'\\';
    memcpy(dst + dlen, leaf, (llen + 1) * sizeof(WCHAR));
    return 1;
}

static int write_file_bytes(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(fh, data, len, &written, NULL) && written == len;
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

static int write_minimal_exportless_dll64(LPCWSTR path) {
    BYTE img[0x2000];
    memset(img, 0, sizeof(img));

    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3C, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84, 0x8664u); // AMD64
    put_u16(img + 0x86, 1u);      // .text
    put_u32(img + 0x88, 0x67001960u);
    put_u16(img + 0x94, 0xF0u);   // SizeOfOptionalHeader
    put_u16(img + 0x96, 0x2022u); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE | DLL

    const size_t opt = 0x98u;
    put_u16(img + opt, 0x020Bu);          // PE32+
    put_u32(img + opt + 16, 0x1000u);     // AddressOfEntryPoint = DllMain
    put_u32(img + opt + 20, 0x1000u);     // BaseOfCode
    put_u64(img + opt + 24, 0x182100000ULL);
    put_u32(img + opt + 32, 0x1000u);     // SectionAlignment
    put_u32(img + opt + 36, 0x1000u);     // FileAlignment
    put_u16(img + opt + 40, 6u);
    put_u16(img + opt + 48, 6u);
    put_u32(img + opt + 56, 0x2000u);     // SizeOfImage
    put_u32(img + opt + 60, 0x400u);      // SizeOfHeaders
    put_u16(img + opt + 68, 3u);          // CUI
    put_u16(img + opt + 70, 0x0160u);     // DYNAMIC_BASE | NX_COMPAT | HIGH_ENTROPY_VA
    put_u32(img + opt + 108, 16u);        // NumberOfRvaAndSizes

    const size_t sec0 = opt + 0xF0u;
    memcpy(img + sec0, ".text", 5);
    put_u32(img + sec0 + 8, 0x1000u);
    put_u32(img + sec0 + 12, 0x1000u);
    put_u32(img + sec0 + 16, 0x1000u);
    put_u32(img + sec0 + 20, 0x1000u);
    put_u32(img + sec0 + 36, 0x60000020u); // CODE | EXECUTE | READ

    // DllMain @ RVA 0x1000: mov eax, 1; ret
    static const BYTE kDllMain[] = { 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3 };
    memcpy(img + 0x1000u, kDllMain, sizeof(kDllMain));

    return write_file_bytes(path, img, (DWORD)sizeof(img));
}

static int set_support_reg_raw(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    DWORD ty,
    const BYTE *data,
    DWORD cb
) {
    HKEY hkey = NULL;
    if (pCreate(HKEY_LOCAL_MACHINE, RADIO_SUPPORT_KEY, 0, NULL, 0,
                KEY_ALL_ACCESS, NULL, &hkey, NULL) != (LONG)ERROR_SUCCESS) {
        return 0;
    }
    LONG rc = pSet(hkey, L"SupportDLL", 0, ty, data, cb);
    pClose(hkey);
    return rc == (LONG)ERROR_SUCCESS ? 1 : 0;
}

static int set_support_reg_str(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    DWORD ty,
    LPCWSTR val
) {
    DWORD cb = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    return set_support_reg_raw(pCreate, pSet, pClose, ty, (const BYTE *)val, cb);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE bt = LoadLibraryW(L"bluetoothapis.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE self = GetModuleHandleW(NULL);
    CHECK(k32 != NULL && bt != NULL && adv != NULL && self != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(bt) && is_port_builtin(adv));

    BIND(bt, fn_BthpIsRadioSoftwareEnabled, BthpIsRadioSoftwareEnabled);
    BIND(bt, fn_BthpEnableRadioSoftware, BthpEnableRadioSoftware);
    BIND(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    BIND(adv, fn_RegSetValueExW, RegSetValueExW);
    BIND(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    BIND(adv, fn_RegCloseKey, RegCloseKey);

    /* Confirm withheld inert/hardware exports remain distinct non-NULL thunks. */
    {
        static const char *const withheld[] = {
            "BthpIsConnectableByDefault",
            "BthpIsDiscoverableByDefault",
            "BthpIsDiscoverable"
        };
        for (size_t i = 0; i < sizeof(withheld) / sizeof(withheld[0]); i++) {
            FARPROC fp = GetProcAddress(bt, withheld[i]);
            CHECK(fp != NULL);
            CHECK((void *)fp != (void *)p_BthpIsRadioSoftwareEnabled);
        }
    }

    /* Confirm this guest .exe exports IsBluetoothRadioEnabled and obtain its path. */
    CHECK(GetProcAddress(self, "IsBluetoothRadioEnabled") != NULL);
    WCHAR self_path[MAX_PATH];
    DWORD self_len = GetModuleFileNameW(NULL, self_path, MAX_PATH);
    CHECK(self_len > 0 && self_len < MAX_PATH);

    WCHAR self_dir[MAX_PATH];
    WCHAR self_leaf[MAX_PATH];
    {
        const WCHAR *sep = NULL;
        for (const WCHAR *q = self_path; *q; q++) {
            if (*q == L'\\' || *q == L'/') sep = q;
        }
        CHECK(sep != NULL && sep > self_path && sep[1] != L'\0');
        size_t dlen = (size_t)(sep - self_path);
        CHECK(dlen < MAX_PATH);
        memcpy(self_dir, self_path, dlen * sizeof(WCHAR));
        self_dir[dlen] = L'\0';
        wcscpy(self_leaf, sep + 1);
    }

    /* Create isolated guest temp sandbox. */
    WCHAR base_tmp[MAX_PATH];
    DWORD bt_len = GetTempPathW(MAX_PATH, base_tmp);
    CHECK(bt_len > 0 && bt_len < MAX_PATH - 48);

    WCHAR tag_hex[12];
    format_hex8_w(tag_hex, GetCurrentProcessId() ^ (GetTickCount() << 16));
    WCHAR leaf_dir[32];
    wcscpy(leaf_dir, L"radio196_");
    wcscat(leaf_dir, tag_hex);

    WCHAR sandbox[MAX_PATH];
    CHECK(join_w(sandbox, MAX_PATH, base_tmp, leaf_dir));
    CHECK(CreateDirectoryW(sandbox, NULL));

    WCHAR missing_dll[MAX_PATH];
    WCHAR corrupt_dll[MAX_PATH];
    WCHAR noexport_dll[MAX_PATH];
    CHECK(join_w(missing_dll, MAX_PATH, sandbox, L"missing.dll"));
    CHECK(join_w(corrupt_dll, MAX_PATH, sandbox, L"corrupt.dll"));
    CHECK(join_w(noexport_dll, MAX_PATH, sandbox, L"noexport.dll"));

    static const BYTE kCorrupt[] = "NOT_A_VALID_PE64_IMAGE";
    CHECK(write_file_bytes(corrupt_dll, kCorrupt, (DWORD)(sizeof(kCorrupt) - 1u)));
    CHECK(write_minimal_exportless_dll64(noexport_dll));

    /* Clean any stale Radio Support key first. */
    (void)p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, RADIO_SUPPORT_KEY);

    /* 1. Negative registry & path validation -> ERROR_PATH_NOT_FOUND (3). */
    {
        BOOL enabled = (BOOL)0x55555555;
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PATH_NOT_FOUND);
        CHECK(enabled == (BOOL)0x55555555);

        /* Key exists without SupportDLL value. */
        HKEY hkey = NULL;
        CHECK(p_RegCreateKeyExW(HKEY_LOCAL_MACHINE, RADIO_SUPPORT_KEY, 0, NULL, 0,
                                KEY_ALL_ACCESS, NULL, &hkey, NULL) == (LONG)ERROR_SUCCESS);
        CHECK(p_RegCloseKey(hkey) == (LONG)ERROR_SUCCESS);
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PATH_NOT_FOUND);

        /* Wrong registry types. */
        DWORD dw_val = 1u;
        CHECK(set_support_reg_raw(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_DWORD, (const BYTE *)&dw_val, sizeof(dw_val)));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PATH_NOT_FOUND);

        CHECK(set_support_reg_raw(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_BINARY, (const BYTE *)self_path,
                                  (DWORD)((self_len + 1u) * sizeof(WCHAR))));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PATH_NOT_FOUND);

        /* Empty, relative, and non-existent absolute paths. */
        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_SZ, L""));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PATH_NOT_FOUND);

        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_SZ, L"support.dll"));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PATH_NOT_FOUND);

        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_SZ, L"sub\\support.dll"));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PATH_NOT_FOUND);

        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_SZ, missing_dll));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PATH_NOT_FOUND);

        /* Expanded path >= 260 WCHARs (including NUL) is rejected. */
        WCHAR long_seg[262];
        for (int i = 0; i < 260; i++) long_seg[i] = L'a';
        long_seg[260] = L'\0';
        CHECK(SetEnvironmentVariableW(L"BTH_RADIO196_LONG", long_seg));
        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_EXPAND_SZ, L"C:\\%BTH_RADIO196_LONG%\\x.dll"));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PATH_NOT_FOUND);
        CHECK(SetEnvironmentVariableW(L"BTH_RADIO196_LONG", NULL));
        CHECK(enabled == (BOOL)0x55555555);
        CHECK(g_cb_calls == 0u);
    }

    /* 2. Existing non-PE file -> LoadLibraryExW error (ERROR_BAD_EXE_FORMAT);
     *    valid PE64 DLL without export -> FreeLibrary + ERROR_PROC_NOT_FOUND. */
    {
        BOOL enabled = (BOOL)0x33333333;
        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_SZ, corrupt_dll));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_BAD_EXE_FORMAT);
        CHECK(p_BthpEnableRadioSoftware(TRUE) == ERROR_PATH_NOT_FOUND);
        CHECK(enabled == (BOOL)0x33333333);

        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_SZ, noexport_dll));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_PROC_NOT_FOUND);
        CHECK(p_BthpEnableRadioSoftware(FALSE) == ERROR_PATH_NOT_FOUND);
        CHECK(enabled == (BOOL)0x33333333);
        CHECK(g_cb_calls == 0u);
    }

    /* 3. Positive guest callback dispatch: REG_SZ, REG_EXPAND_SZ, REG_SZ env expansion,
     *    TRUE/FALSE, custom Win32 error, NULL pfEnabled, unaligned buffer, guard pages. */
    {
        CHECK(SetEnvironmentVariableW(L"BTH_RADIO196_DIR", self_dir));
        WCHAR env_spec[MAX_PATH];
        wcscpy(env_spec, L"%BTH_RADIO196_DIR%\\");
        CHECK(wcslen(env_spec) + wcslen(self_leaf) + 1u < MAX_PATH);
        wcscat(env_spec, self_leaf);

        /* 3a. REG_SZ direct path -> TRUE. */
        BOOL enabled = FALSE;
        g_cb_mode = 0;
        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_SZ, self_path));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_SUCCESS);
        CHECK(enabled == TRUE);
        CHECK(g_cb_calls == 1u);
        CHECK(g_cb_last_ptr == (void *)&enabled);

        /* 3b. REG_EXPAND_SZ env expansion -> FALSE. */
        g_cb_mode = 1;
        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_EXPAND_SZ, env_spec));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_SUCCESS);
        CHECK(enabled == FALSE);
        CHECK(g_cb_calls == 2u);

        /* 3c. REG_SZ also expands env vars (matches retail _GetRadioSupportPath). */
        g_cb_mode = 0;
        CHECK(set_support_reg_str(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                                  REG_SZ, env_spec));
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_SUCCESS);
        CHECK(enabled == TRUE);
        CHECK(g_cb_calls == 3u);

        /* 3d. Custom Win32 error returned by SupportDLL is propagated intact. */
        g_cb_mode = 2;
        enabled = (BOOL)0x12345678;
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_NOT_READY);
        CHECK(enabled == (BOOL)0x12345678);
        CHECK(g_cb_calls == 4u);

        /* 3e. NULL pfEnabled forwarded to SupportDLL callback. */
        g_cb_mode = 0;
        CHECK(p_BthpIsRadioSoftwareEnabled(NULL) == ERROR_INVALID_PARAMETER);
        CHECK(g_cb_calls == 5u);
        CHECK(g_cb_last_ptr == NULL);

        /* 3f. Odd-aligned pfEnabled buffer with sentinel bytes. */
        BYTE raw[16];
        memset(raw, 0xA5, sizeof(raw));
        BOOL *unaligned = (BOOL *)(void *)(raw + 1);
        g_cb_mode = 0;
        CHECK(p_BthpIsRadioSoftwareEnabled(unaligned) == ERROR_SUCCESS);
        CHECK(raw[0] == 0xA5u);
        BOOL got_unaligned = FALSE;
        memcpy(&got_unaligned, raw + 1, sizeof(got_unaligned));
        CHECK(got_unaligned == TRUE);
        CHECK(raw[1 + sizeof(BOOL)] == 0xA5u);
        CHECK(g_cb_calls == 6u);

        /* 3g. 0x4000 guard-page boundary: tail writable succeeds, guard & straddle fail. */
        BYTE *region = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u,
                                            MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(region != NULL);
        BYTE *guard = region + PAGE_STRIDE;
        DWORD old_prot = 0;
        CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

        BOOL *tail_ok = (BOOL *)(void *)(guard - sizeof(BOOL));
        *tail_ok = FALSE;
        g_cb_mode = 0;
        CHECK(p_BthpIsRadioSoftwareEnabled(tail_ok) == ERROR_SUCCESS);
        CHECK(*tail_ok == TRUE);
        CHECK(g_cb_calls == 7u);

        CHECK(p_BthpIsRadioSoftwareEnabled((BOOL *)(void *)guard) == ERROR_NOACCESS);
        CHECK(p_BthpIsRadioSoftwareEnabled((BOOL *)(void *)(guard - 2)) == ERROR_NOACCESS);
        CHECK(g_cb_calls == 7u);

        CHECK(VirtualFree(region, 0, MEM_RELEASE));
        CHECK(p_BthpEnableRadioSoftware(FALSE) == ERROR_SUCCESS);
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_SUCCESS && !enabled);
        CHECK(p_BthpEnableRadioSoftware(0x100) == ERROR_INVALID_PARAMETER);
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_SUCCESS && !enabled);
        CHECK(p_BthpEnableRadioSoftware(TRUE) == ERROR_SUCCESS);
        CHECK(p_BthpIsRadioSoftwareEnabled(&enabled) == ERROR_SUCCESS && enabled);
        CHECK(SetEnvironmentVariableW(L"BTH_RADIO196_DIR", NULL));
    }

    /* Cleanup registry, sandbox files/dir, and libraries. */
    CHECK(p_RegDeleteTreeW(HKEY_LOCAL_MACHINE, RADIO_SUPPORT_KEY) == (LONG)ERROR_SUCCESS);
    CHECK(DeleteFileW(corrupt_dll));
    CHECK(DeleteFileW(noexport_dll));
    CHECK(RemoveDirectoryW(sandbox));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(bt));

    puts("PASS zero_radio196");
    return 0;
}
