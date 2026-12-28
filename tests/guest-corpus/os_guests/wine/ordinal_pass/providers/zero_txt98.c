// Verified Win64 dynamic guest test for retail-verified setupapi.dll exports:
//   pSetupAppendStringToMultiSz,
//   AppendStringToMultiSz,
//   ReadAsciiOrUnicodeTextFile,
//   DestroyTextFileReadBuffer,
//   GetCurrentDriverSigningPolicy.
// Strictly guest-local: restores all temporary guest registry, device-node,
// non-interactive mode, and filesystem state before exiting.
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
#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_INVALID_DATA
#define ERROR_INVALID_DATA 13u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_FILE_INVALID
#define ERROR_FILE_INVALID 1006u
#endif
#ifndef ERROR_NO_SUCH_DEVINST
#define ERROR_NO_SUCH_DEVINST 0xE000020Bu
#endif

#define CR_SUCCESS       0u
#define CR_BUFFER_SMALL  0x1Au
#define CM_DRP_HARDWAREID 2u

#define DRIVERSIGN_NONE     0u
#define DRIVERSIGN_WARNING  1u
#define DRIVERSIGN_BLOCKING 2u

typedef struct {
    PCWSTR TextBuffer;
    DWORD  TextBufferSize;
    HANDLE FileHandle;
    HANDLE MappingHandle;
    PVOID  BaseAddress;
} TEXTFILE_READ_BUFFER_W64;

_Static_assert(sizeof(TEXTFILE_READ_BUFFER_W64) == 0x28, "TEXTFILE_READ_BUFFER_W64 size");
_Static_assert(offsetof(TEXTFILE_READ_BUFFER_W64, TextBuffer) == 0x00, "TextBuffer offset");
_Static_assert(offsetof(TEXTFILE_READ_BUFFER_W64, TextBufferSize) == 0x08, "TextBufferSize offset");
_Static_assert(offsetof(TEXTFILE_READ_BUFFER_W64, FileHandle) == 0x10, "FileHandle offset");
_Static_assert(offsetof(TEXTFILE_READ_BUFFER_W64, MappingHandle) == 0x18, "MappingHandle offset");
_Static_assert(offsetof(TEXTFILE_READ_BUFFER_W64, BaseAddress) == 0x20, "BaseAddress offset");

typedef struct {
    DWORD     cbSize;
    BYTE      ClassGuid[16];
    DWORD     DevInst;
    ULONG_PTR Reserved;
} SP_DEVINFO_DATA_W64;

_Static_assert(sizeof(SP_DEVINFO_DATA_W64) == 32, "SP_DEVINFO_DATA_W64 size");
_Static_assert(offsetof(SP_DEVINFO_DATA_W64, DevInst) == 20, "DevInst offset");

typedef DWORD (WINAPI *AppendStringToMultiSzFn)(HKEY, PCWSTR, DWORD, PCWSTR, PCWSTR, BOOL);
typedef DWORD (WINAPI *ReadAsciiOrUnicodeTextFileFn)(HANDLE, void *, PVOID);
typedef BOOL  (WINAPI *DestroyTextFileReadBufferFn)(void *);
typedef DWORD (WINAPI *GetCurrentDriverSigningPolicyFn)(BOOL);

typedef DWORD (WINAPI *QueryMultiSzValueToArrayFn)(HKEY, PCWSTR, PCWSTR, LPWSTR **, PDWORD, BOOL);
typedef VOID  (WINAPI *FreeStringArrayFn)(LPWSTR *, DWORD);
typedef BOOL  (WINAPI *SetupGetNonInteractiveModeFn)(VOID);
typedef BOOL  (WINAPI *SetupSetNonInteractiveModeFn)(BOOL);

typedef HANDLE (WINAPI *SetupDiCreateDeviceInfoListFn)(const BYTE *, HWND);
typedef BOOL   (WINAPI *SetupDiCreateDeviceInfoWFn)(HANDLE, PCWSTR, const BYTE *, PCWSTR, HWND, DWORD, void *);
typedef BOOL   (WINAPI *SetupDiRegisterDeviceInfoFn)(HANDLE, void *, DWORD, uintptr_t, PVOID, void *);
typedef BOOL   (WINAPI *SetupDiRemoveDeviceFn)(HANDLE, const void *);
typedef BOOL   (WINAPI *SetupDiDestroyDeviceInfoListFn)(HANDLE);
typedef DWORD  (WINAPI *CM_Get_DevNode_Registry_PropertyWFn)(DWORD, DWORD, PDWORD, PVOID, PDWORD, DWORD);

typedef LONG (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LONG (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegDeleteKeyWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

typedef struct {
    HKEY root;
    const WCHAR *subkey;
    const WCHAR *value;
    BOOL had;
    DWORD ty;
    BYTE data[64];
    DWORD len;
} SavedRegValue;

static void save_reg_value(
    SavedRegValue *slot,
    HKEY root,
    const WCHAR *subkey,
    const WCHAR *value,
    RegOpenKeyExWFn open_fn,
    RegQueryValueExWFn query_fn,
    RegCloseKeyFn close_fn
) {
    memset(slot, 0, sizeof(*slot));
    slot->root = root;
    slot->subkey = subkey;
    slot->value = value;
    slot->len = sizeof(slot->data);
    HKEY h = NULL;
    if (open_fn(root, subkey, 0, KEY_READ, &h) == ERROR_SUCCESS) {
        if (query_fn(h, value, NULL, &slot->ty, slot->data, &slot->len) == ERROR_SUCCESS) {
            slot->had = TRUE;
        }
        close_fn(h);
    }
}

static void restore_reg_value(
    const SavedRegValue *slot,
    RegCreateKeyExWFn create_fn,
    RegOpenKeyExWFn open_fn,
    RegSetValueExWFn set_fn,
    RegDeleteValueWFn del_fn,
    RegCloseKeyFn close_fn
) {
    HKEY h = NULL;
    if (slot->had) {
        DWORD disp = 0;
        if (create_fn(slot->root, slot->subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) == ERROR_SUCCESS) {
            (void)set_fn(h, slot->value, 0, slot->ty, slot->data, slot->len);
            close_fn(h);
        }
    } else if (open_fn(slot->root, slot->subkey, 0, KEY_WRITE, &h) == ERROR_SUCCESS) {
        (void)del_fn(h, slot->value);
        close_fn(h);
    }
}

static void join_temp_path(WCHAR *dst, const WCHAR *dir, const WCHAR *leaf) {
    wcscpy(dst, dir);
    size_t n = wcslen(dst);
    if (n > 0 && dst[n - 1] != L'\\') {
        wcscat(dst, L"\\");
    }
    wcscat(dst, leaf);
}

static int write_temp_bytes(const WCHAR *path, const void *bytes, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    if (len > 0) {
        DWORD written = 0;
        CHECK(WriteFile(h, bytes, len, &written, NULL) && written == len);
    }
    CHECK(CloseHandle(h));
    return 0;
}

static int check_wide_slice(const WCHAR *got, DWORD got_len, const WCHAR *expected) {
    size_t exp_len = wcslen(expected);
    CHECK((size_t)got_len == exp_len);
    CHECK(memcmp(got, expected, exp_len * sizeof(WCHAR)) == 0);
    return 0;
}

int main(void) {
    HMODULE k32   = GetModuleHandleA("kernel32.dll");
    HMODULE setup = LoadLibraryA("setupapi.dll");
    HMODULE adv   = LoadLibraryA("advapi32.dll");
    CHECK(k32 && setup && adv);
    CHECK(is_port_builtin(k32) && is_port_builtin(setup) && is_port_builtin(adv));

    BIND(setup, pSetupAppendStringToMultiSz,   AppendStringToMultiSzFn);
    BIND(setup, AppendStringToMultiSz,         AppendStringToMultiSzFn);
    BIND(setup, ReadAsciiOrUnicodeTextFile,    ReadAsciiOrUnicodeTextFileFn);
    BIND(setup, DestroyTextFileReadBuffer,     DestroyTextFileReadBufferFn);
    BIND(setup, GetCurrentDriverSigningPolicy, GetCurrentDriverSigningPolicyFn);

    BIND(setup, QueryMultiSzValueToArray,      QueryMultiSzValueToArrayFn);
    BIND(setup, FreeStringArray,               FreeStringArrayFn);
    BIND(setup, SetupGetNonInteractiveMode,    SetupGetNonInteractiveModeFn);
    BIND(setup, SetupSetNonInteractiveMode,    SetupSetNonInteractiveModeFn);
    BIND(setup, SetupDiCreateDeviceInfoList,   SetupDiCreateDeviceInfoListFn);
    BIND(setup, SetupDiCreateDeviceInfoW,      SetupDiCreateDeviceInfoWFn);
    BIND(setup, SetupDiRegisterDeviceInfo,     SetupDiRegisterDeviceInfoFn);
    BIND(setup, SetupDiRemoveDevice,           SetupDiRemoveDeviceFn);
    BIND(setup, SetupDiDestroyDeviceInfoList,  SetupDiDestroyDeviceInfoListFn);
    BIND(setup, CM_Get_DevNode_Registry_PropertyW, CM_Get_DevNode_Registry_PropertyWFn);

    BIND(adv, RegCreateKeyExW,  RegCreateKeyExWFn);
    BIND(adv, RegOpenKeyExW,    RegOpenKeyExWFn);
    BIND(adv, RegQueryValueExW, RegQueryValueExWFn);
    BIND(adv, RegSetValueExW,   RegSetValueExWFn);
    BIND(adv, RegDeleteValueW,  RegDeleteValueWFn);
    BIND(adv, RegDeleteKeyW,    RegDeleteKeyWFn);
    BIND(adv, RegCloseKey,      RegCloseKeyFn);

    // 1. pSetupAppendStringToMultiSz & AppendStringToMultiSz: registry + dedup + unaligned + type check.
    {
        const WCHAR *sub = L"Software\\PortZeroTxt98Reg";
        const WCHAR *val = L"Filters";

        CHECK(pSetupAppendStringToMultiSz(HKEY_CURRENT_USER, sub, 0, val, NULL, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(AppendStringToMultiSz(HKEY_CURRENT_USER, sub, 0, val, L"", TRUE) == ERROR_INVALID_PARAMETER);

        CHECK(pSetupAppendStringToMultiSz(HKEY_CURRENT_USER, sub, 0, val, L"Alpha", FALSE) == ERROR_SUCCESS);
        CHECK(AppendStringToMultiSz(HKEY_CURRENT_USER, sub, 0, val, L"alpha", FALSE) == ERROR_SUCCESS);
        CHECK(AppendStringToMultiSz(HKEY_CURRENT_USER, sub, 0, val, L"Beta", FALSE) == ERROR_SUCCESS);
        CHECK(pSetupAppendStringToMultiSz(HKEY_CURRENT_USER, sub, 0, val, L"alpha", TRUE) == ERROR_SUCCESS);

        // Direct HKEY (SubKeyName == NULL) + unaligned UTF-16 input string.
        HKEY h = NULL;
        CHECK(RegOpenKeyExW(HKEY_CURRENT_USER, sub, 0, KEY_READ | KEY_SET_VALUE, &h) == ERROR_SUCCESS);
        const WCHAR *gamma = L"Gamma";
        unsigned char raw_str[1 + 6 * sizeof(WCHAR) + 1];
        memset(raw_str, 0xA5, sizeof(raw_str));
        memcpy(raw_str + 1, gamma, 6 * sizeof(WCHAR));
        CHECK(pSetupAppendStringToMultiSz(h, NULL, 0, val, (PCWSTR)(const void *)(raw_str + 1), FALSE) == ERROR_SUCCESS);
        CHECK(raw_str[0] == 0xA5 && raw_str[sizeof(raw_str) - 1] == 0xA5);

        LPWSTR *arr = NULL;
        DWORD count = 0;
        CHECK(QueryMultiSzValueToArray(HKEY_CURRENT_USER, sub, val, &arr, &count, TRUE) == ERROR_SUCCESS);
        CHECK(count == 4 && arr != NULL);
        CHECK(wcscmp(arr[0], L"Alpha") == 0);
        CHECK(wcscmp(arr[1], L"Beta") == 0);
        CHECK(wcscmp(arr[2], L"alpha") == 0);
        CHECK(wcscmp(arr[3], L"Gamma") == 0);
        FreeStringArray(arr, count);

        // Non-REG_MULTI_SZ value returns ERROR_INVALID_DATA without clobbering.
        DWORD dw = 0x12345678u;
        CHECK(RegSetValueExW(h, L"DwordItem", 0, REG_DWORD, (const BYTE *)&dw, sizeof(dw)) == ERROR_SUCCESS);
        CHECK(pSetupAppendStringToMultiSz(h, NULL, 0, L"DwordItem", L"Nope", FALSE) == ERROR_INVALID_DATA);
        DWORD got_ty = 0, got_dw = 0, got_len = sizeof(got_dw);
        CHECK(RegQueryValueExW(h, L"DwordItem", NULL, &got_ty, (LPBYTE)&got_dw, &got_len) == ERROR_SUCCESS);
        CHECK(got_ty == REG_DWORD && got_dw == 0x12345678u);

        CHECK(RegCloseKey(h) == ERROR_SUCCESS);
        (void)RegDeleteKeyW(HKEY_CURRENT_USER, sub);
    }

    // 2. pSetupAppendStringToMultiSz & AppendStringToMultiSz: DevInst property routing.
    {
        const BYTE cls_guid[16] = {
            0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98,
            0xA9, 0xBA, 0xCB, 0xDC, 0xED, 0xFE, 0x0F, 0x10
        };
        HANDLE set = SetupDiCreateDeviceInfoList(cls_guid, NULL);
        CHECK(set != INVALID_HANDLE_VALUE);

        SP_DEVINFO_DATA_W64 dev;
        memset(&dev, 0, sizeof(dev));
        dev.cbSize = sizeof(dev);
        CHECK(SetupDiCreateDeviceInfoW(set, L"ZeroTxt98Dev", cls_guid, NULL, NULL, 1u, &dev));
        CHECK(SetupDiRegisterDeviceInfo(set, &dev, 0u, 0u, NULL, NULL));
        CHECK(dev.DevInst != 0u);

        CHECK(pSetupAppendStringToMultiSz(NULL, NULL, dev.DevInst, L"hardwareid", L"ROOT\\ZERO_TXT98_A", FALSE) == ERROR_SUCCESS);
        CHECK(pSetupAppendStringToMultiSz(NULL, NULL, dev.DevInst, L"HardwareID", L"root\\zero_txt98_a", FALSE) == ERROR_SUCCESS);
        CHECK(AppendStringToMultiSz(NULL, NULL, dev.DevInst, L"HardwareID", L"ROOT\\ZERO_TXT98_B", FALSE) == ERROR_SUCCESS);

        DWORD prop_ty = 0, prop_len = 0;
        CHECK(CM_Get_DevNode_Registry_PropertyW(dev.DevInst, CM_DRP_HARDWAREID, &prop_ty, NULL, &prop_len, 0u) == CR_BUFFER_SMALL);
        CHECK(prop_ty == REG_MULTI_SZ && prop_len > 4u && prop_len <= 512u);
        WCHAR prop_buf[256];
        memset(prop_buf, 0, sizeof(prop_buf));
        CHECK(CM_Get_DevNode_Registry_PropertyW(dev.DevInst, CM_DRP_HARDWAREID, &prop_ty, prop_buf, &prop_len, 0u) == CR_SUCCESS);
        CHECK(wcscmp(prop_buf, L"ROOT\\ZERO_TXT98_A") == 0);
        const WCHAR *second = prop_buf + wcslen(prop_buf) + 1;
        CHECK(wcscmp(second, L"ROOT\\ZERO_TXT98_B") == 0);
        CHECK(second[wcslen(second) + 1] == 0);

        CHECK(pSetupAppendStringToMultiSz(NULL, NULL, 0xDEADBEEFu, L"HardwareID", L"ROOT\\BAD", FALSE) == ERROR_NO_SUCH_DEVINST);

        CHECK(SetupDiRemoveDevice(set, &dev));
        CHECK(SetupDiDestroyDeviceInfoList(set));
    }

    // 3. ReadAsciiOrUnicodeTextFile & DestroyTextFileReadBuffer: ANSI, UTF-16 BOM, UTF-16 no-BOM, empty, unaligned.
    {
        WCHAR temp_dir[MAX_PATH];
        DWORD td_len = GetTempPathW(MAX_PATH, temp_dir);
        CHECK(td_len > 0 && td_len < MAX_PATH - 40);

        WCHAR p_ansi[MAX_PATH], p_bom[MAX_PATH], p_nobom[MAX_PATH], p_empty[MAX_PATH];
        join_temp_path(p_ansi,  temp_dir, L"zero_txt98_ansi.txt");
        join_temp_path(p_bom,   temp_dir, L"zero_txt98_bom.txt");
        join_temp_path(p_nobom, temp_dir, L"zero_txt98_nobom.txt");
        join_temp_path(p_empty, temp_dir, L"zero_txt98_empty.txt");

        const char *ansi_src = "[Version]\r\nSignature=\"$Windows NT$\"\r\n";
        const WCHAR *ansi_exp = L"[Version]\r\nSignature=\"$Windows NT$\"\r\n";
        CHECK(write_temp_bytes(p_ansi, ansi_src, (DWORD)strlen(ansi_src)) == 0);

        const WCHAR *bom_text = L"Hello Txt98 BOM\r\n";
        size_t bom_chars = wcslen(bom_text);
        WCHAR bom_raw[64];
        bom_raw[0] = 0xFEFFu;
        memcpy(bom_raw + 1, bom_text, bom_chars * sizeof(WCHAR));
        CHECK(write_temp_bytes(p_bom, bom_raw, (DWORD)((bom_chars + 1) * sizeof(WCHAR))) == 0);

        const WCHAR *nobom_text = L"Plain Txt98 UTF16\r\n";
        size_t nobom_chars = wcslen(nobom_text);
        CHECK(write_temp_bytes(p_nobom, nobom_text, (DWORD)(nobom_chars * sizeof(WCHAR))) == 0);
        CHECK(write_temp_bytes(p_empty, "", 0u) == 0);

        // Invalid output pointer / invalid handle rejection.
        CHECK(ReadAsciiOrUnicodeTextFile(INVALID_HANDLE_VALUE, NULL, NULL) == ERROR_INVALID_PARAMETER);
        unsigned char raw_buf[1 + sizeof(TEXTFILE_READ_BUFFER_W64) + 1];
        memset(raw_buf, 0xC3, sizeof(raw_buf));
        void *unaligned = raw_buf + 1;
        CHECK(ReadAsciiOrUnicodeTextFile(INVALID_HANDLE_VALUE, unaligned, NULL) == ERROR_INVALID_HANDLE);
        CHECK(raw_buf[0] == 0xC3 && raw_buf[sizeof(raw_buf) - 1] == 0xC3);
        CHECK(DestroyTextFileReadBuffer(NULL) == FALSE);

        // ANSI file -> MyMalloc-owned UTF-16 buffer, FileHandle == INVALID_HANDLE_VALUE, source handle closed.
        HANDLE h_ansi = CreateFileW(p_ansi, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(h_ansi != INVALID_HANDLE_VALUE);
        CHECK(ReadAsciiOrUnicodeTextFile(h_ansi, unaligned, NULL) == ERROR_SUCCESS);
        CHECK(raw_buf[0] == 0xC3 && raw_buf[sizeof(raw_buf) - 1] == 0xC3);
        TEXTFILE_READ_BUFFER_W64 r;
        memcpy(&r, unaligned, sizeof(r));
        CHECK(r.FileHandle == INVALID_HANDLE_VALUE);
        CHECK(r.TextBuffer != NULL);
        CHECK(check_wide_slice(r.TextBuffer, r.TextBufferSize, ansi_exp) == 0);
        CHECK(CloseHandle(h_ansi) == FALSE);
        CHECK(DestroyTextFileReadBuffer(unaligned) == TRUE);

        // UTF-16LE with BOM -> strips 0xFEFF, maps file in place, transfers handles to buffer.
        memset(raw_buf, 0x5A, sizeof(raw_buf));
        HANDLE h_bom = CreateFileW(p_bom, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(h_bom != INVALID_HANDLE_VALUE);
        CHECK(ReadAsciiOrUnicodeTextFile(h_bom, unaligned, NULL) == ERROR_SUCCESS);
        CHECK(raw_buf[0] == 0x5A && raw_buf[sizeof(raw_buf) - 1] == 0x5A);
        memcpy(&r, unaligned, sizeof(r));
        CHECK(r.FileHandle == h_bom);
        CHECK(r.MappingHandle != NULL && r.BaseAddress != NULL);
        CHECK((uintptr_t)r.TextBuffer == (uintptr_t)r.BaseAddress + 2u);
        CHECK(check_wide_slice(r.TextBuffer, r.TextBufferSize, bom_text) == 0);
        CHECK(DestroyTextFileReadBuffer(unaligned) == TRUE);
        CHECK(DestroyTextFileReadBuffer(unaligned) == FALSE);

        // UTF-16LE without BOM -> IsTextUnicode detects UTF-16, BaseAddress == TextBuffer.
        memset(raw_buf, 0x77, sizeof(raw_buf));
        HANDLE h_nobom = CreateFileW(p_nobom, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(h_nobom != INVALID_HANDLE_VALUE);
        CHECK(ReadAsciiOrUnicodeTextFile(h_nobom, unaligned, NULL) == ERROR_SUCCESS);
        memcpy(&r, unaligned, sizeof(r));
        CHECK(r.FileHandle == h_nobom);
        CHECK((uintptr_t)r.TextBuffer == (uintptr_t)r.BaseAddress);
        CHECK(check_wide_slice(r.TextBuffer, r.TextBufferSize, nobom_text) == 0);
        CHECK(DestroyTextFileReadBuffer(unaligned) == TRUE);

        // Empty 0-byte file -> ERROR_FILE_INVALID (1006), closes handle, leaves output untouched.
        memset(raw_buf, 0x99, sizeof(raw_buf));
        HANDLE h_empty = CreateFileW(p_empty, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(h_empty != INVALID_HANDLE_VALUE);
        CHECK(ReadAsciiOrUnicodeTextFile(h_empty, unaligned, NULL) == ERROR_FILE_INVALID);
        for (size_t i = 0; i < sizeof(raw_buf); i++) {
            CHECK(raw_buf[i] == 0x99);
        }
        CHECK(CloseHandle(h_empty) == FALSE);

        (void)DeleteFileW(p_ansi);
        (void)DeleteFileW(p_bom);
        (void)DeleteFileW(p_nobom);
        (void)DeleteFileW(p_empty);
    }

    // 4. GetCurrentDriverSigningPolicy: defaults, HKLM REG_BINARY, HKCU Policy/GPO precedence, non-interactive mode.
    {
        const WCHAR *drv_sys = L"Software\\Microsoft\\Driver Signing";
        const WCHAR *non_sys = L"Software\\Microsoft\\Non-Driver Signing";
        const WCHAR *drv_gpo = L"Software\\Policies\\Microsoft\\Windows NT\\Driver Signing";
        const WCHAR *non_gpo = L"Software\\Policies\\Microsoft\\Windows NT\\Non-Driver Signing";

        BOOL orig_ni = SetupGetNonInteractiveMode();
        SavedRegValue saved[6];
        save_reg_value(&saved[0], HKEY_LOCAL_MACHINE, drv_sys, L"Policy", RegOpenKeyExW, RegQueryValueExW, RegCloseKey);
        save_reg_value(&saved[1], HKEY_LOCAL_MACHINE, non_sys, L"Policy", RegOpenKeyExW, RegQueryValueExW, RegCloseKey);
        save_reg_value(&saved[2], HKEY_CURRENT_USER,  drv_sys, L"Policy", RegOpenKeyExW, RegQueryValueExW, RegCloseKey);
        save_reg_value(&saved[3], HKEY_CURRENT_USER,  non_sys, L"Policy", RegOpenKeyExW, RegQueryValueExW, RegCloseKey);
        save_reg_value(&saved[4], HKEY_CURRENT_USER,  drv_gpo, L"BehaviorOnFailedVerify", RegOpenKeyExW, RegQueryValueExW, RegCloseKey);
        save_reg_value(&saved[5], HKEY_CURRENT_USER,  non_gpo, L"BehaviorOnFailedVerify", RegOpenKeyExW, RegQueryValueExW, RegCloseKey);

        SetupSetNonInteractiveMode(FALSE);
        for (int i = 0; i < 6; i++) {
            HKEY h = NULL;
            if (RegOpenKeyExW(saved[i].root, saved[i].subkey, 0, KEY_WRITE, &h) == ERROR_SUCCESS) {
                (void)RegDeleteValueW(h, saved[i].value);
                RegCloseKey(h);
            }
        }

        // Clean defaults: Driver = WARNING (1), Non-Driver = NONE (0).
        CHECK(GetCurrentDriverSigningPolicy(TRUE) == DRIVERSIGN_WARNING);
        CHECK(GetCurrentDriverSigningPolicy(FALSE) == DRIVERSIGN_NONE);

        // HKLM REG_BINARY overrides default floors.
        HKEY h = NULL;
        DWORD disp = 0;
        BYTE b0 = 0, b1 = 1;
        CHECK(RegCreateKeyExW(HKEY_LOCAL_MACHINE, drv_sys, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(h, L"Policy", 0, REG_BINARY, &b0, 1u) == ERROR_SUCCESS);
        RegCloseKey(h);
        CHECK(RegCreateKeyExW(HKEY_LOCAL_MACHINE, non_sys, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(h, L"Policy", 0, REG_BINARY, &b1, 1u) == ERROR_SUCCESS);
        RegCloseKey(h);
        CHECK(GetCurrentDriverSigningPolicy(TRUE) == DRIVERSIGN_NONE);
        CHECK(GetCurrentDriverSigningPolicy(FALSE) == DRIVERSIGN_WARNING);

        // HKCU user Policy raises effective level via max(sys, user).
        DWORD dw2 = 2u, dw1 = 1u, dw_bad = 3u;
        CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, drv_sys, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(h, L"Policy", 0, REG_DWORD, (const BYTE *)&dw2, sizeof(dw2)) == ERROR_SUCCESS);
        RegCloseKey(h);
        CHECK(GetCurrentDriverSigningPolicy(TRUE) == DRIVERSIGN_BLOCKING);

        // HKCU GPO BehaviorOnFailedVerify takes precedence over HKCU Policy.
        CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, drv_gpo, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(h, L"BehaviorOnFailedVerify", 0, REG_DWORD, (const BYTE *)&dw1, sizeof(dw1)) == ERROR_SUCCESS);
        CHECK(GetCurrentDriverSigningPolicy(TRUE) == DRIVERSIGN_WARNING);

        // Out-of-range GPO value falls back to HKCU Policy (2).
        CHECK(RegSetValueExW(h, L"BehaviorOnFailedVerify", 0, REG_DWORD, (const BYTE *)&dw_bad, sizeof(dw_bad)) == ERROR_SUCCESS);
        RegCloseKey(h);
        CHECK(GetCurrentDriverSigningPolicy(TRUE) == DRIVERSIGN_BLOCKING);

        // Non-interactive mode forces DRIVERSIGN_BLOCKING (2) for both Driver and Non-Driver.
        SetupSetNonInteractiveMode(TRUE);
        CHECK(GetCurrentDriverSigningPolicy(TRUE) == DRIVERSIGN_BLOCKING);
        CHECK(GetCurrentDriverSigningPolicy(FALSE) == DRIVERSIGN_BLOCKING);

        // Restore original state.
        SetupSetNonInteractiveMode(orig_ni);
        for (int i = 0; i < 6; i++) {
            restore_reg_value(&saved[i], RegCreateKeyExW, RegOpenKeyExW, RegSetValueExW, RegDeleteValueW, RegCloseKey);
        }
    }

    puts("PASS zero_txt98");
    return 0;
}
