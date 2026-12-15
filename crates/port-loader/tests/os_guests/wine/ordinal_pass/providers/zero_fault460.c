// Dynamic Win64 guest test for hardened guest-local WS2003 SP2 x64 faultrep.dll
// queue producers:
//   - ReportFaultToQueue(const SFaultRepInfo *pfri) -> EFaultRepRetVal
//   - ReportEREvent(DWORD eet, LPCWSTR wszDump, const SEventInfo *pei) -> EFaultRepRetVal
//
// Strictly guest-local & isolated:
// - Overrides HKEY_LOCAL_MACHINE via RegOverridePredefKey to a temporary key
//   under HKEY_USERS and restores/deletes it on exit.
// - Never enumerates registry values to delete arbitrary file paths.
// - Verifies input/PID/TID/loaded-exe validation, policy/setup/corrupt-registry
//   gating, misaligned Win64 ABI handling, real dbghelp MDMP dump creation
//   without runtime heap leakage, exact 0x68-byte SQueueEntry serialization,
//   eviction of untouched owned dumps while preserving unrelated outside files,
//   unowned UserDumps files, sibling .hdmp files, and replaced owned dumps,
//   plus ReportEREvent queueing and policy/setup gating.
#undef _WIN32_WINNT
#include "check.h"

#define GCHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "FAIL: line %d: %s (last error %lu)\n", __LINE__, #expr, GetLastError()); \
    rc = 1; \
    goto cleanup; \
} } while (0)

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    GCHECK(p_##name != NULL)

#define FRRV_OK_VAL         0u
#define FRRV_OK_QUEUED_VAL  2u
#define FRRV_ERR_VAL        3u
#define FRRV_ERR_NO_DW_VAL  4u

#define EET_KERNEL_FAULT    0u
#define EET_SHUTDOWN        1u
#define EET_USE_EVENT_INFO  2u

#define G_ERROR_INVALID_DATA 13u

#define QUEUE_ENTRY_HDR_SZ  0x68u
#define FAULT_REP_INFO_SZ   0x40u
#define EVENT_INFO_FULL_SZ  0x78u

#define MAX_TRACKED_FILES   16

typedef DWORD (WINAPI *fn_ReportFaultToQueue)(const void *);
typedef DWORD (WINAPI *fn_ReportEREvent)(DWORD, LPCWSTR, const void *);
typedef UINT  (WINAPI *fn_GetSystemWindowsDirectoryW)(LPWSTR, UINT);

typedef LONG  (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG  (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG  (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG  (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG  (WINAPI *fn_RegEnumValueW)(
    HKEY, DWORD, LPWSTR, LPDWORD, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG  (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG  (WINAPI *fn_RegCloseKey)(HKEY);
typedef LONG  (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);
typedef LONG  (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);

static DWORD rd_u32(const BYTE *p, size_t off) {
    DWORD v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static UINT64 rd_u64(const BYTE *p, size_t off) {
    UINT64 v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static WORD rd_u16(const BYTE *p, size_t off) {
    WORD v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(BYTE *p, size_t off, DWORD v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(BYTE *p, size_t off, UINT64 v) {
    memcpy(p + off, &v, sizeof(v));
}

static int join_w(WCHAR *dst, size_t cap, LPCWSTR a, LPCWSTR b) {
    size_t alen = wcslen(a);
    size_t blen = wcslen(b);
    while (alen > 0 && (a[alen - 1] == L'\\' || a[alen - 1] == L'/')) {
        alen--;
    }
    if (alen + 1 + blen + 1 > cap) {
        return 0;
    }
    memcpy(dst, a, alen * sizeof(WCHAR));
    dst[alen] = L'\\';
    memcpy(dst + alen + 1, b, (blen + 1) * sizeof(WCHAR));
    return 1;
}

static int format_tagged_w(WCHAR *dst, size_t cap, LPCWSTR prefix, DWORD tag, LPCWSTR suffix) {
    static const WCHAR hex[] = L"0123456789ABCDEF";
    size_t plen = wcslen(prefix);
    size_t slen = wcslen(suffix);
    if (plen + 8 + slen + 1 > cap) {
        return 0;
    }
    memcpy(dst, prefix, plen * sizeof(WCHAR));
    for (int i = 0; i < 8; i++) {
        dst[plen + (size_t)i] = hex[(tag >> (28 - i * 4)) & 0xFu];
    }
    memcpy(dst + plen + 8, suffix, (slen + 1) * sizeof(WCHAR));
    return 1;
}

static int starts_with_ci(LPCWSTR str, LPCWSTR prefix) {
    size_t plen = wcslen(prefix);
    return _wcsnicmp(str, prefix, plen) == 0;
}

static void track_file(WCHAR tracked[MAX_TRACKED_FILES][MAX_PATH], int *count, LPCWSTR path) {
    if (!path || !path[0] || *count >= MAX_TRACKED_FILES) {
        return;
    }
    for (int i = 0; i < *count; i++) {
        if (_wcsicmp(tracked[i], path) == 0) {
            return;
        }
    }
    size_t len = wcslen(path);
    if (len >= MAX_PATH) {
        return;
    }
    memcpy(tracked[*count], path, (len + 1) * sizeof(WCHAR));
    (*count)++;
}

static int write_file_bytes(LPCWSTR path, const void *data, DWORD len) {
    HANDLE hf = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD wr = 0;
    int ok = WriteFile(hf, data, len, &wr, NULL) && wr == len;
    if (!CloseHandle(hf)) {
        ok = 0;
    }
    return ok;
}

static int verify_file_exact(LPCWSTR path, const void *expected, DWORD len) {
    HANDLE hf = CreateFileW(
        path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (hf == INVALID_HANDLE_VALUE) {
        return 0;
    }
    BYTE buf[128];
    if (len > sizeof(buf) - 1) {
        CloseHandle(hf);
        return 0;
    }
    DWORD got = 0;
    int ok = ReadFile(hf, buf, sizeof(buf), &got, NULL)
        && got == len
        && memcmp(buf, expected, len) == 0;
    CloseHandle(hf);
    return ok;
}

static void build_fault_info(
    BYTE out[FAULT_REP_INFO_SZ],
    DWORD pid,
    DWORD is64,
    DWORD tid,
    UINT64 fault_addr,
    UINT64 exe_path_ptr,
    UINT64 pep_ptr,
    DWORD ex_code,
    UINT64 ex_param,
    DWORD hook_flag
) {
    memset(out, 0, FAULT_REP_INFO_SZ);
    wr_u32(out, 0x00, pid);
    wr_u32(out, 0x04, is64);
    wr_u32(out, 0x08, tid);
    wr_u64(out, 0x10, fault_addr);
    wr_u64(out, 0x18, exe_path_ptr);
    wr_u64(out, 0x20, pep_ptr);
    wr_u32(out, 0x28, ex_code);
    wr_u64(out, 0x30, ex_param);
    wr_u32(out, 0x38, hook_flag);
}

static int verify_mdmp_with_exception_stream(
    LPCWSTR dump_path,
    UINT64 forbidden_addr,
    const BYTE *forbidden_bytes,
    size_t forbidden_len
) {
    HANDLE hf = CreateFileW(dump_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (hf == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD fsize = GetFileSize(hf, NULL);
    if (fsize == INVALID_FILE_SIZE || fsize < 32u || fsize > (4u * 1024u * 1024u)) {
        CloseHandle(hf);
        return 0;
    }
    BYTE *buf = (BYTE *)HeapAlloc(GetProcessHeap(), 0, fsize);
    if (!buf) {
        CloseHandle(hf);
        return 0;
    }
    DWORD got = 0;
    if (!ReadFile(hf, buf, fsize, &got, NULL) || got != fsize) {
        HeapFree(GetProcessHeap(), 0, buf);
        CloseHandle(hf);
        return 0;
    }
    CloseHandle(hf);

    if (memcmp(buf, "MDMP", 4) != 0 || rd_u16(buf, 4) != 0xA793u) {
        HeapFree(GetProcessHeap(), 0, buf);
        return 0;
    }
    DWORD num_streams = rd_u32(buf, 8);
    DWORD dir_rva = rd_u32(buf, 12);
    if (num_streams < 6u || num_streams > 64u || dir_rva < 32u
        || (size_t)dir_rva + (size_t)num_streams * 12u > fsize) {
        HeapFree(GetProcessHeap(), 0, buf);
        return 0;
    }

    int found_exc_stream = 0;
    for (DWORD i = 0; i < num_streams; i++) {
        size_t off = (size_t)dir_rva + (size_t)i * 12u;
        DWORD stype = rd_u32(buf, off);
        DWORD ssz = rd_u32(buf, off + 4);
        DWORD srva = rd_u32(buf, off + 8);
        if (stype == 6u && ssz > 0u) {
            found_exc_stream = 1;
        }
        if (stype == 5u && forbidden_addr != 0ULL && ssz >= 4u
            && (size_t)srva + ssz <= fsize) {
            DWORD count = rd_u32(buf, srva);
            for (DWORD j = 0; j < count; j++) {
                size_t eoff = (size_t)srva + 4u + (size_t)j * 16u;
                if (eoff + 16u > fsize) {
                    break;
                }
                UINT64 start = rd_u64(buf, eoff);
                DWORD mlen = rd_u32(buf, eoff + 8);
                if (forbidden_addr >= start && forbidden_addr < start + (UINT64)mlen) {
                    HeapFree(GetProcessHeap(), 0, buf);
                    return 0;
                }
            }
        }
    }

    if (forbidden_bytes && forbidden_len > 0 && fsize >= forbidden_len) {
        for (size_t pos = 0; pos + forbidden_len <= fsize; pos++) {
            if (memcmp(buf + pos, forbidden_bytes, forbidden_len) == 0) {
                HeapFree(GetProcessHeap(), 0, buf);
                return 0;
            }
        }
    }
    if (forbidden_addr != 0ULL && fsize >= 8u) {
        BYTE addr_le[8];
        wr_u64(addr_le, 0, forbidden_addr);
        for (size_t pos = 0; pos + 8u <= fsize; pos++) {
            if (memcmp(buf + pos, addr_le, 8u) == 0) {
                HeapFree(GetProcessHeap(), 0, buf);
                return 0;
            }
        }
    }

    HeapFree(GetProcessHeap(), 0, buf);
    return found_exc_stream;
}

static int set_hklm_dword(
    fn_RegCreateKeyExW p_create,
    fn_RegSetValueExW p_set,
    fn_RegCloseKey p_close,
    LPCWSTR subkey,
    LPCWSTR name,
    DWORD val
) {
    HKEY hk = NULL;
    if (p_create(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_SET_VALUE, NULL, &hk, NULL)
        != ERROR_SUCCESS) {
        return 0;
    }
    LONG st = p_set(hk, name, 0, REG_DWORD, (const BYTE *)&val, 4);
    p_close(hk);
    return st == ERROR_SUCCESS;
}

static int del_hklm_val(
    fn_RegOpenKeyExW p_open,
    fn_RegDeleteValueW p_del,
    fn_RegCloseKey p_close,
    LPCWSTR subkey,
    LPCWSTR name
) {
    HKEY hk = NULL;
    if (p_open(HKEY_LOCAL_MACHINE, subkey, 0, KEY_SET_VALUE, &hk) != ERROR_SUCCESS) {
        return 1;
    }
    (void)p_del(hk, name);
    p_close(hk);
    return 1;
}

int main(void) {
    int rc = 0;
    HMODULE k32 = NULL;
    HMODULE adv = NULL;
    HMODULE fr  = NULL;
    fn_RegOverridePredefKey p_RegOverridePredefKey = NULL;
    fn_RegDeleteTreeW p_RegDeleteTreeW = NULL;
    int hklm_overridden = 0;
    WCHAR iso_key_name[128];
    iso_key_name[0] = 0;

    WCHAR tracked_files[MAX_TRACKED_FILES][MAX_PATH];
    int tracked_count = 0;
    void *heap_secret = NULL;

    k32 = GetModuleHandleW(L"kernel32.dll");
    adv = LoadLibraryW(L"advapi32.dll");
    fr  = LoadLibraryW(L"faultrep.dll");
    GCHECK(k32 && adv && fr);
    GCHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(fr));

    BIND(fr,  ReportFaultToQueue, fn_ReportFaultToQueue);
    BIND(fr,  ReportEREvent, fn_ReportEREvent);
    BIND(k32, GetSystemWindowsDirectoryW, fn_GetSystemWindowsDirectoryW);

    BIND(adv, RegCreateKeyExW, fn_RegCreateKeyExW);
    BIND(adv, RegOpenKeyExW, fn_RegOpenKeyExW);
    BIND(adv, RegSetValueExW, fn_RegSetValueExW);
    BIND(adv, RegQueryValueExW, fn_RegQueryValueExW);
    BIND(adv, RegEnumValueW, fn_RegEnumValueW);
    BIND(adv, RegDeleteValueW, fn_RegDeleteValueW);
    BIND(adv, RegCloseKey, fn_RegCloseKey);
    p_RegOverridePredefKey =
        (fn_RegOverridePredefKey)(void *)GetProcAddress(adv, "RegOverridePredefKey");
    p_RegDeleteTreeW =
        (fn_RegDeleteTreeW)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    GCHECK(p_RegOverridePredefKey != NULL && p_RegDeleteTreeW != NULL);

    DWORD pid = GetCurrentProcessId();
    DWORD tid = GetCurrentThreadId();
    DWORD tag = pid ^ (GetTickCount() << 8);

    // Isolate HKEY_LOCAL_MACHINE completely so no real registry state is touched.
    {
        GCHECK(format_tagged_w(iso_key_name, 128, L"FaultRepGuest460_", tag, L""));
        HKEY h_iso = NULL;
        DWORD disp = 0;
        GCHECK(p_RegCreateKeyExW(
            HKEY_USERS, iso_key_name, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_iso, &disp)
            == ERROR_SUCCESS);
        GCHECK(disp == 1u);
        GCHECK(p_RegOverridePredefKey(HKEY_LOCAL_MACHINE, h_iso) == ERROR_SUCCESS);
        hklm_overridden = 1;
        GCHECK(p_RegCloseKey(h_iso) == ERROR_SUCCESS);
    }

    WCHAR exe_path[MAX_PATH];
    DWORD exe_len = GetModuleFileNameW(NULL, exe_path, MAX_PATH);
    GCHECK(exe_len > 0 && exe_len < MAX_PATH);
    LPCWSTR exe_leaf = wcsrchr(exe_path, L'\\');
    exe_leaf = exe_leaf ? (exe_leaf + 1) : exe_path;

    WCHAR win_dir[MAX_PATH];
    UINT wlen = p_GetSystemWindowsDirectoryW(win_dir, MAX_PATH);
    GCHECK(wlen > 0 && wlen < MAX_PATH - 64);

    WCHAR user_dumps_dir[MAX_PATH];
    GCHECK(join_w(user_dumps_dir, MAX_PATH, win_dir, L"PCHealth\\ErrorRep\\UserDumps"));

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    GCHECK(tlen > 0 && tlen < MAX_PATH - 64);

    // 1. ReportFaultToQueue negative & identity checks.
    SetLastError(0);
    GCHECK(p_ReportFaultToQueue(NULL) == FRRV_ERR_NO_DW_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    GCHECK(p_ReportFaultToQueue((const void *)(uintptr_t)0x1234) == FRRV_ERR_NO_DW_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE fri[FAULT_REP_INFO_SZ];
    build_fault_info(fri, 0, 1, tid, 0, (UINT64)(uintptr_t)exe_path, 0, 0, 0, 0);
    GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    build_fault_info(fri, pid, 1, tid, 0, 0, 0, 0, 0, 0);
    GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    build_fault_info(fri, pid, 1, tid, 0, (UINT64)(uintptr_t)L"C:\\Apps\\", 0, 0, 0, 0);
    GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    build_fault_info(fri, pid, 1, tid, 0, (UINT64)(uintptr_t)L"C:\\Apps\\CON", 0, 0, 0, 0);
    GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    build_fault_info(fri, pid + 1u, 1, tid, 0, (UINT64)(uintptr_t)exe_path, 0, 0, 0, 0);
    GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
    GCHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Nonexistent non-zero TID must be rejected.
    build_fault_info(fri, pid, 1, 0xDEADBAADu, 0, (UINT64)(uintptr_t)exe_path, 0, 0, 0, 0);
    GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Unmapped EXCEPTION_POINTERS must be rejected.
    build_fault_info(fri, pid, 1, tid, 0, (UINT64)(uintptr_t)exe_path, 0x1000u, 0, 0, 0);
    GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Unloaded/unrelated wszExePath on disk must be rejected (no arbitrary file reads).
    {
        WCHAR other_exe_leaf[64], other_exe_path[MAX_PATH];
        GCHECK(format_tagged_w(other_exe_leaf, 64, L"other460_", tag, L".exe"));
        GCHECK(join_w(other_exe_path, MAX_PATH, temp_dir, other_exe_leaf));
        BYTE fake_pe[256];
        memset(fake_pe, 0, sizeof(fake_pe));
        fake_pe[0] = 'M';
        fake_pe[1] = 'Z';
        wr_u32(fake_pe, 0x3C, 0x80u);
        memcpy(fake_pe + 0x80, "PE\0\0", 4);
        wr_u32(fake_pe, 0x88, 0x5EEDCAFEu);
        GCHECK(write_file_bytes(other_exe_path, fake_pe, sizeof(fake_pe)));
        track_file(tracked_files, &tracked_count, other_exe_path);

        build_fault_info(fri, pid, 1, tid, 0, (UINT64)(uintptr_t)other_exe_path, 0, 0, 0, 0);
        GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
        GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // Policy, exclusion, setup, and corrupt registry gating.
    build_fault_info(fri, pid, 1, tid, 0, (UINT64)(uintptr_t)exe_path, 0, 0, 0, 0);
    {
        LPCWSTR pol = L"Software\\Policies\\Microsoft\\PCHealth\\ErrorReporting";
        LPCWSTR excl = L"Software\\Microsoft\\PCHealth\\ErrorReporting\\ExclusionList";
        LPCWSTR setup = L"System\\Setup";

        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              pol, L"MaxUserQueueSize", 0u));
        GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
        GCHECK(del_hklm_val(p_RegOpenKeyExW, p_RegDeleteValueW, p_RegCloseKey,
                            pol, L"MaxUserQueueSize"));

        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              pol, L"DoReport", 0u));
        GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
        GCHECK(del_hklm_val(p_RegOpenKeyExW, p_RegDeleteValueW, p_RegCloseKey,
                            pol, L"DoReport"));

        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              excl, exe_leaf, 1u));
        GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
        GCHECK(del_hklm_val(p_RegOpenKeyExW, p_RegDeleteValueW, p_RegCloseKey,
                            excl, exe_leaf));

        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              setup, L"SystemSetupInProgress", 1u));
        GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
        GCHECK(del_hklm_val(p_RegOpenKeyExW, p_RegDeleteValueW, p_RegCloseKey,
                            setup, L"SystemSetupInProgress"));

        // Corrupt policy value type fails closed with ERROR_INVALID_DATA.
        HKEY hpol = NULL;
        GCHECK(p_RegCreateKeyExW(
            HKEY_LOCAL_MACHINE, pol, 0, NULL, 0, KEY_SET_VALUE, NULL, &hpol, NULL)
            == ERROR_SUCCESS);
        GCHECK(p_RegSetValueExW(
            hpol, L"MaxUserQueueSize", 0, REG_SZ, (const BYTE *)L"2", 4u) == ERROR_SUCCESS);
        GCHECK(p_ReportFaultToQueue(fri) == FRRV_ERR_NO_DW_VAL);
        GCHECK(GetLastError() == G_ERROR_INVALID_DATA);
        GCHECK(p_RegDeleteValueW(hpol, L"MaxUserQueueSize") == ERROR_SUCCESS);
        GCHECK(p_RegCloseKey(hpol) == ERROR_SUCCESS);
    }

    // 2. Positive ReportFaultToQueue with 1-byte misaligned SFaultRepInfo and
    //    1-byte misaligned UTF-16 exe path plus genuine EXCEPTION_POINTERS.
    BYTE raw_exe[(MAX_PATH + 1) * sizeof(WCHAR) + 1];
    raw_exe[0] = 0xAAu;
    memcpy(raw_exe + 1, exe_path, (exe_len + 1) * sizeof(WCHAR));

    HMODULE self_mod = GetModuleHandleW(NULL);
    GCHECK(self_mod != NULL);
    UINT64 fault_addr = (UINT64)(uintptr_t)&main;
    UINT64 expected_mod_off = fault_addr - (UINT64)(uintptr_t)self_mod;

    EXCEPTION_RECORD er;
    memset(&er, 0, sizeof(er));
    er.ExceptionCode = 0xC0000005u;
    er.ExceptionAddress = (PVOID)(uintptr_t)fault_addr;

    CONTEXT ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.ContextFlags = CONTEXT_CONTROL | CONTEXT_INTEGER;
    ctx.Rip = fault_addr;

    EXCEPTION_POINTERS ep;
    ep.ExceptionRecord = &er;
    ep.ContextRecord = &ctx;

    BYTE raw_fri[FAULT_REP_INFO_SZ + 1];
    raw_fri[0] = 0x55u;
    build_fault_info(
        raw_fri + 1,
        pid,
        1u,
        tid,
        fault_addr,
        (UINT64)(uintptr_t)(raw_exe + 1),
        (UINT64)(uintptr_t)&ep,
        0xC0000005u,
        0x1122334455667788ULL,
        7u
    );

    GCHECK(p_ReportFaultToQueue(raw_fri + 1) == FRRV_OK_QUEUED_VAL);

    // Verify Run\UserFaultCheck value.
    {
        HKEY hrun = NULL;
        GCHECK(p_RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run",
            0, KEY_READ, &hrun) == ERROR_SUCCESS);
        WCHAR cmd[128];
        DWORD ty = 0, cb = sizeof(cmd);
        GCHECK(p_RegQueryValueExW(
            hrun, L"UserFaultCheck", NULL, &ty, (LPBYTE)cmd, &cb) == ERROR_SUCCESS);
        GCHECK(ty == REG_EXPAND_SZ);
        GCHECK(wcscmp(cmd, L"%systemroot%\\system32\\dumprep 0 -u") == 0);
        GCHECK(p_RegCloseKey(hrun) == ERROR_SUCCESS);
    }

    // Verify first UserFaults binary entry and MDMP dump.
    WCHAR first_dump_path[MAX_PATH];
    BYTE first_entry[4096];
    DWORD first_entry_len = sizeof(first_entry);
    {
        HKEY huf = NULL;
        GCHECK(p_RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            L"SOFTWARE\\Microsoft\\PCHealth\\ErrorReporting\\UserFaults",
            0, KEY_READ, &huf) == ERROR_SUCCESS);
        DWORD cch = MAX_PATH, ty = 0;
        GCHECK(p_RegEnumValueW(
            huf, 0, first_dump_path, &cch, NULL, &ty, first_entry, &first_entry_len)
            == ERROR_SUCCESS);
        GCHECK(starts_with_ci(first_dump_path, user_dumps_dir));
        track_file(tracked_files, &tracked_count, first_dump_path);

        GCHECK(ty == REG_BINARY);
        GCHECK(first_entry_len >= QUEUE_ENTRY_HDR_SZ);
        GCHECK(rd_u32(first_entry, 0x00) == first_entry_len);
        GCHECK(rd_u32(first_entry, 0x04) == QUEUE_ENTRY_HDR_SZ);
        UINT64 app_off = rd_u64(first_entry, 0x08);
        UINT64 mod_off = rd_u64(first_entry, 0x10);
        GCHECK(app_off == QUEUE_ENTRY_HDR_SZ);
        GCHECK(mod_off > app_off && mod_off < first_entry_len);
        GCHECK(rd_u64(first_entry, 0x18) == expected_mod_off);
        GCHECK(rd_u32(first_entry, 0x30) == 1u);
        GCHECK(rd_u32(first_entry, 0x48) == 0xC0000005u);
        GCHECK(rd_u64(first_entry, 0x50) == 0x1122334455667788ULL);
        GCHECK(rd_u32(first_entry, 0x60) == 7u);

        SYSTEMTIME st;
        FILETIME ft;
        memcpy(&st, first_entry + 0x34, sizeof(st));
        GCHECK(st.wYear >= 2020u && SystemTimeToFileTime(&st, &ft));

        WCHAR app_buf[MAX_PATH], mod_buf[MAX_PATH];
        size_t app_bytes = (size_t)(mod_off - app_off);
        size_t mod_bytes = (size_t)(first_entry_len - mod_off);
        GCHECK(app_bytes <= sizeof(app_buf) && mod_bytes <= sizeof(mod_buf));
        memset(app_buf, 0, sizeof(app_buf));
        memset(mod_buf, 0, sizeof(mod_buf));
        memcpy(app_buf, first_entry + app_off, app_bytes);
        memcpy(mod_buf, first_entry + mod_off, mod_bytes);
        GCHECK(wcscmp(app_buf, exe_path) == 0);
        GCHECK(_wcsicmp(mod_buf, exe_path) == 0);

        WCHAR dummy[64];
        DWORD dcch = 64;
        GCHECK(p_RegEnumValueW(huf, 1, dummy, &dcch, NULL, NULL, NULL, NULL)
            == ERROR_NO_MORE_ITEMS);
        GCHECK(p_RegCloseKey(huf) == ERROR_SUCCESS);

        GCHECK(verify_mdmp_with_exception_stream(first_dump_path, 0ULL, NULL, 0));
    }

    // 3. Second owned dump with runtime heap addresses in CONTEXT / EXCEPTION_RECORD:
    //    runtime heap pointer and bytes MUST NOT appear in the MDMP dump.
    WCHAR second_dump_path[MAX_PATH];
    BYTE second_entry[4096];
    DWORD second_entry_len = sizeof(second_entry);
    second_dump_path[0] = 0;
    {
        static const BYTE heap_sentinel[] = "GUEST_HEAP_SECRET_460!";
        heap_secret = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 4096);
        GCHECK(heap_secret != NULL);
        memcpy(heap_secret, heap_sentinel, sizeof(heap_sentinel) - 1);
        UINT64 heap_addr = (UINT64)(uintptr_t)heap_secret;

        EXCEPTION_RECORD er_heap;
        memset(&er_heap, 0, sizeof(er_heap));
        er_heap.ExceptionCode = 0xC0000005u;
        er_heap.ExceptionRecord = (PEXCEPTION_RECORD)(uintptr_t)heap_addr;
        er_heap.ExceptionAddress = (PVOID)(uintptr_t)heap_addr;

        CONTEXT ctx_heap;
        memset(&ctx_heap, 0, sizeof(ctx_heap));
        ctx_heap.ContextFlags = CONTEXT_CONTROL | CONTEXT_INTEGER;
        ctx_heap.Rsp = heap_addr;
        ctx_heap.Rip = heap_addr;
        ctx_heap.Rax = heap_addr;

        EXCEPTION_POINTERS ep_heap;
        ep_heap.ExceptionRecord = &er_heap;
        ep_heap.ContextRecord = &ctx_heap;

        BYTE fri_heap[FAULT_REP_INFO_SZ];
        build_fault_info(
            fri_heap,
            pid,
            1u,
            tid,
            heap_addr,
            (UINT64)(uintptr_t)exe_path,
            (UINT64)(uintptr_t)&ep_heap,
            0xC0000005u,
            0x2222u,
            0u
        );
        GCHECK(p_ReportFaultToQueue(fri_heap) == FRRV_OK_QUEUED_VAL);

        HKEY huf = NULL;
        GCHECK(p_RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            L"SOFTWARE\\Microsoft\\PCHealth\\ErrorReporting\\UserFaults",
            0, KEY_READ, &huf) == ERROR_SUCCESS);
        for (DWORD idx = 0; idx < 4; idx++) {
            WCHAR name[MAX_PATH];
            DWORD cch = MAX_PATH, ty = 0, cb = sizeof(second_entry);
            LONG st = p_RegEnumValueW(huf, idx, name, &cch, NULL, &ty, second_entry, &cb);
            if (st == ERROR_NO_MORE_ITEMS) {
                break;
            }
            GCHECK(st == ERROR_SUCCESS);
            if (_wcsicmp(name, first_dump_path) != 0) {
                GCHECK(starts_with_ci(name, user_dumps_dir));
                memcpy(second_dump_path, name, (wcslen(name) + 1) * sizeof(WCHAR));
                second_entry_len = cb;
                track_file(tracked_files, &tracked_count, second_dump_path);
                break;
            }
        }
        GCHECK(p_RegCloseKey(huf) == ERROR_SUCCESS);
        GCHECK(second_dump_path[0] != 0);
        // Host/runtime heap fault_addr must not be stored as ulOffset.
        GCHECK(rd_u64(second_entry, 0x18) == 0ULL);
        GCHECK(verify_mdmp_with_exception_stream(
            second_dump_path, heap_addr, heap_sentinel, sizeof(heap_sentinel) - 1));
    }

    // 4. Hardened queue eviction (MaxUserQueueSize = 2):
    //    - Untouched owned dump (`first_dump_path`) IS evicted from disk.
    //    - Sibling `.hdmp` beside `first_dump_path` MUST be preserved.
    //    - Replaced owned dump (`second_dump_path`) MUST be preserved.
    //    - Unrelated file outside UserDumps named in UserFaults MUST be preserved.
    //    - Unowned file inside UserDumps named in UserFaults MUST be preserved.
    {
        GCHECK(set_hklm_dword(
            p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
            L"Software\\Microsoft\\PCHealth\\ErrorReporting",
            L"MaxUserQueueSize", 2u));

        // Sibling `.hdmp` beside `first_dump_path`.
        WCHAR sibling_hdmp[MAX_PATH];
        size_t flen = wcslen(first_dump_path);
        GCHECK(flen > 5 && flen < MAX_PATH);
        memcpy(sibling_hdmp, first_dump_path, (flen + 1) * sizeof(WCHAR));
        sibling_hdmp[flen - 4] = L'h';
        GCHECK(write_file_bytes(sibling_hdmp, "KEEP_HDMP_460", 13u));
        track_file(tracked_files, &tracked_count, sibling_hdmp);

        // Replace `second_dump_path` with a new file (new inode) at the same path.
        WCHAR moved_orig_leaf[64], moved_orig_path[MAX_PATH];
        GCHECK(format_tagged_w(moved_orig_leaf, 64, L"moved460_", tag, L".mdmp"));
        GCHECK(join_w(moved_orig_path, MAX_PATH, temp_dir, moved_orig_leaf));
        GCHECK(MoveFileExW(second_dump_path, moved_orig_path, MOVEFILE_REPLACE_EXISTING));
        track_file(tracked_files, &tracked_count, moved_orig_path);
        GCHECK(write_file_bytes(second_dump_path, "KEEP_REPLACED_460", 17u));

        // Unrelated file outside UserDumps + unowned file inside UserDumps.
        WCHAR out_leaf[64], out_path[MAX_PATH];
        GCHECK(format_tagged_w(out_leaf, 64, L"keep_out460_", tag, L".txt"));
        GCHECK(join_w(out_path, MAX_PATH, temp_dir, out_leaf));
        GCHECK(write_file_bytes(out_path, "KEEP_OUTSIDE_460", 16u));
        track_file(tracked_files, &tracked_count, out_path);

        WCHAR unowned_leaf[64], unowned_path[MAX_PATH];
        GCHECK(format_tagged_w(unowned_leaf, 64, L"unowned460_", tag, L".mdmp"));
        GCHECK(join_w(unowned_path, MAX_PATH, user_dumps_dir, unowned_leaf));
        GCHECK(write_file_bytes(unowned_path, "KEEP_UNOWNED_460", 16u));
        track_file(tracked_files, &tracked_count, unowned_path);

        BYTE e_evict[4096], e_replace[4096], e_unowned[4096];
        memcpy(e_evict, first_entry, first_entry_len);
        memcpy(e_replace, second_entry, second_entry_len);
        memcpy(e_unowned, first_entry, first_entry_len);
        WORD y2019 = 2019u, y2020 = 2020u, y2021 = 2021u;
        memcpy(e_unowned + 0x34, &y2019, sizeof(y2019));
        memcpy(e_evict + 0x34, &y2020, sizeof(y2020));
        memcpy(e_replace + 0x34, &y2021, sizeof(y2021));

        HKEY huf = NULL;
        GCHECK(p_RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            L"SOFTWARE\\Microsoft\\PCHealth\\ErrorReporting\\UserFaults",
            0, KEY_READ | KEY_WRITE, &huf) == ERROR_SUCCESS);
        GCHECK(p_RegSetValueExW(
            huf, first_dump_path, 0, REG_BINARY, e_evict, first_entry_len) == ERROR_SUCCESS);
        GCHECK(p_RegSetValueExW(
            huf, second_dump_path, 0, REG_BINARY, e_replace, second_entry_len) == ERROR_SUCCESS);
        GCHECK(p_RegSetValueExW(
            huf, unowned_path, 0, REG_BINARY, e_unowned, first_entry_len) == ERROR_SUCCESS);
        GCHECK(p_RegSetValueExW(
            huf, out_path, 0, REG_BINARY, (const BYTE *)"bad!", 4u) == ERROR_SUCCESS);

        // Two fresh faults evict corrupt + unowned (2019) + owned_evict (2020) +
        // owned_replaced (2021), leaving exactly 2 fresh entries.
        GCHECK(p_ReportFaultToQueue(raw_fri + 1) == FRRV_OK_QUEUED_VAL);
        GCHECK(p_ReportFaultToQueue(raw_fri + 1) == FRRV_OK_QUEUED_VAL);

        DWORD count = 0;
        for (;;) {
            WCHAR name[MAX_PATH];
            DWORD cch = MAX_PATH;
            LONG st = p_RegEnumValueW(huf, count, name, &cch, NULL, NULL, NULL, NULL);
            if (st == ERROR_NO_MORE_ITEMS) {
                break;
            }
            GCHECK(st == ERROR_SUCCESS);
            GCHECK(starts_with_ci(name, user_dumps_dir));
            GCHECK(_wcsicmp(name, first_dump_path) != 0);
            GCHECK(_wcsicmp(name, second_dump_path) != 0);
            GCHECK(_wcsicmp(name, unowned_path) != 0);
            GCHECK(_wcsicmp(name, out_path) != 0);
            track_file(tracked_files, &tracked_count, name);
            count++;
        }
        GCHECK(count == 2u);
        GCHECK(p_RegCloseKey(huf) == ERROR_SUCCESS);

        // Untouched owned dump evicted; sibling .hdmp, replaced dump, outside file,
        // and unowned UserDumps file MUST all survive intact.
        GCHECK(GetFileAttributesW(first_dump_path) == INVALID_FILE_ATTRIBUTES);
        GCHECK(verify_file_exact(sibling_hdmp, "KEEP_HDMP_460", 13u));
        GCHECK(verify_file_exact(second_dump_path, "KEEP_REPLACED_460", 17u));
        GCHECK(verify_file_exact(out_path, "KEEP_OUTSIDE_460", 16u));
        GCHECK(verify_file_exact(unowned_path, "KEEP_UNOWNED_460", 16u));

        GCHECK(del_hklm_val(
            p_RegOpenKeyExW, p_RegDeleteValueW, p_RegCloseKey,
            L"Software\\Microsoft\\PCHealth\\ErrorReporting",
            L"MaxUserQueueSize"));
    }

    // 5. ReportEREvent negative, positive, setup/policy, and corrupt-registry checks.
    SetLastError(0);
    GCHECK(p_ReportEREvent(3u, NULL, NULL) == FRRV_ERR_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    GCHECK(p_ReportEREvent(EET_KERNEL_FAULT, NULL, NULL) == FRRV_ERR_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    GCHECK(p_ReportEREvent(EET_KERNEL_FAULT, L"", NULL) == FRRV_ERR_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    GCHECK(p_ReportEREvent(EET_USE_EVENT_INFO, NULL, NULL) == FRRV_ERR_VAL);
    GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    {
        BYTE ei[EVENT_INFO_FULL_SZ];
        memset(ei, 0, sizeof(ei));
        wr_u32(ei, 0x00, EVENT_INFO_FULL_SZ);
        wr_u64(ei, 0x08, (UINT64)(uintptr_t)L"Ev460");
        wr_u64(ei, 0x20, (UINT64)(uintptr_t)L"Title460");
        wr_u64(ei, 0x30, (UINT64)(uintptr_t)L"/stage2/ev460");
        GCHECK(p_ReportEREvent(EET_USE_EVENT_INFO, NULL, ei) == FRRV_ERR_NO_DW_VAL);

        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              L"System\\Setup", L"SystemSetupInProgress", 1u));
        GCHECK(p_ReportEREvent(EET_USE_EVENT_INFO, NULL, ei) == FRRV_ERR_VAL);
        GCHECK(del_hklm_val(p_RegOpenKeyExW, p_RegDeleteValueW, p_RegCloseKey,
                            L"System\\Setup", L"SystemSetupInProgress"));

        wr_u32(ei, 0x00, 0x10u);
        GCHECK(p_ReportEREvent(EET_USE_EVENT_INFO, NULL, ei) == FRRV_ERR_VAL);
        GCHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // Positive kernel fault queue with 1-byte misaligned UTF-16 path.
    LPCWSTR kdump = L"C:\\Windows\\Minidump\\Mini460_guest.dmp";
    BYTE raw_kdump[128];
    raw_kdump[0] = 0xCCu;
    memcpy(raw_kdump + 1, kdump, (wcslen(kdump) + 1) * sizeof(WCHAR));
    GCHECK(p_ReportEREvent(EET_KERNEL_FAULT, (LPCWSTR)(raw_kdump + 1), NULL) == FRRV_OK_VAL);

    {
        HKEY hk = NULL;
        GCHECK(p_RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            L"SOFTWARE\\Microsoft\\PCHealth\\ErrorReporting\\KernelFaults",
            0, KEY_READ | KEY_WRITE, &hk) == ERROR_SUCCESS);
        BYTE ft_bytes[8];
        DWORD ty = 0, cb = sizeof(ft_bytes);
        GCHECK(p_RegQueryValueExW(hk, kdump, NULL, &ty, ft_bytes, &cb) == ERROR_SUCCESS);
        GCHECK(ty == REG_BINARY && cb == 8u && rd_u64(ft_bytes, 0) != 0ULL);
        GCHECK(p_RegCloseKey(hk) == ERROR_SUCCESS);
    }

    // Positive shutdown event queue.
    LPCWSTR sdump = L"C:\\Windows\\PCHealth\\ErrorRep\\QSignoff\\shut460_guest.dat";
    GCHECK(p_ReportEREvent(EET_SHUTDOWN, sdump, NULL) == FRRV_OK_VAL);
    {
        HKEY hk = NULL;
        GCHECK(p_RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            L"SOFTWARE\\Microsoft\\PCHealth\\ErrorReporting\\ShutdownEvents",
            0, KEY_READ | KEY_WRITE, &hk) == ERROR_SUCCESS);
        BYTE ft_bytes[8];
        DWORD ty = 0, cb = sizeof(ft_bytes);
        GCHECK(p_RegQueryValueExW(hk, sdump, NULL, &ty, ft_bytes, &cb) == ERROR_SUCCESS);
        GCHECK(ty == REG_BINARY && cb == 8u && rd_u64(ft_bytes, 0) != 0ULL);
        GCHECK(p_RegCloseKey(hk) == ERROR_SUCCESS);
    }

    // Verify KernelFaultCheck and ShutdownEventCheck in Run.
    {
        HKEY hrun = NULL;
        GCHECK(p_RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run",
            0, KEY_READ, &hrun) == ERROR_SUCCESS);
        WCHAR buf[128];
        DWORD ty = 0, cb = sizeof(buf);
        GCHECK(p_RegQueryValueExW(
            hrun, L"KernelFaultCheck", NULL, &ty, (LPBYTE)buf, &cb) == ERROR_SUCCESS);
        GCHECK(ty == REG_EXPAND_SZ && wcscmp(buf, L"%systemroot%\\system32\\dumprep 0 -k") == 0);

        cb = sizeof(buf);
        GCHECK(p_RegQueryValueExW(
            hrun, L"ShutdownEventCheck", NULL, &ty, (LPBYTE)buf, &cb) == ERROR_SUCCESS);
        GCHECK(ty == REG_EXPAND_SZ && wcscmp(buf, L"%systemroot%\\system32\\dumprep 0 -s") == 0);
        GCHECK(p_RegCloseKey(hrun) == ERROR_SUCCESS);
    }

    // Policy gating: DoReport=0 and IncludeKernelFaults=0 refuse without queueing.
    {
        LPCWSTR pol = L"Software\\Policies\\Microsoft\\PCHealth\\ErrorReporting";
        LPCWSTR gated = L"C:\\Windows\\Minidump\\Gated460.dmp";
        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              pol, L"DoReport", 0u));
        GCHECK(p_ReportEREvent(EET_KERNEL_FAULT, gated, NULL) == FRRV_ERR_NO_DW_VAL);
        GCHECK(del_hklm_val(p_RegOpenKeyExW, p_RegDeleteValueW, p_RegCloseKey,
                            pol, L"DoReport"));

        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              pol, L"IncludeKernelFaults", 0u));
        GCHECK(p_ReportEREvent(EET_KERNEL_FAULT, gated, NULL) == FRRV_ERR_NO_DW_VAL);
        GCHECK(del_hklm_val(p_RegOpenKeyExW, p_RegDeleteValueW, p_RegCloseKey,
                            pol, L"IncludeKernelFaults"));

        // ShowUI=0 + DoReport=1: frrvErrNoDW outside setup, queues during setup.
        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              pol, L"ShowUI", 0u));
        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              pol, L"DoReport", 1u));
        GCHECK(p_ReportEREvent(EET_KERNEL_FAULT, gated, NULL) == FRRV_ERR_NO_DW_VAL);

        GCHECK(set_hklm_dword(p_RegCreateKeyExW, p_RegSetValueExW, p_RegCloseKey,
                              L"System\\Setup", L"SystemSetupInProgress", 1u));
        GCHECK(p_ReportEREvent(EET_KERNEL_FAULT, gated, NULL) == FRRV_OK_VAL);

        // Corrupt SystemSetupInProgress type fails closed with ERROR_INVALID_DATA.
        HKEY hsetup = NULL;
        GCHECK(p_RegCreateKeyExW(
            HKEY_LOCAL_MACHINE, L"System\\Setup", 0, NULL, 0, KEY_SET_VALUE, NULL, &hsetup, NULL)
            == ERROR_SUCCESS);
        GCHECK(p_RegSetValueExW(
            hsetup, L"SystemSetupInProgress", 0, REG_SZ, (const BYTE *)L"0", 4u)
            == ERROR_SUCCESS);
        GCHECK(p_ReportEREvent(EET_KERNEL_FAULT, gated, NULL) == FRRV_ERR_VAL);
        GCHECK(GetLastError() == G_ERROR_INVALID_DATA);
        GCHECK(p_RegCloseKey(hsetup) == ERROR_SUCCESS);
    }

cleanup:
    if (heap_secret) {
        HeapFree(GetProcessHeap(), 0, heap_secret);
    }
    // Delete ONLY explicit test files created by this fixture; never delete
    // arbitrary paths read from registry enumeration.
    for (int i = 0; i < tracked_count; i++) {
        (void)DeleteFileW(tracked_files[i]);
    }
    if (hklm_overridden && p_RegOverridePredefKey) {
        (void)p_RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL);
    }
    if (iso_key_name[0] && p_RegDeleteTreeW) {
        (void)p_RegDeleteTreeW(HKEY_USERS, iso_key_name);
    }
    if (fr) {
        (void)FreeLibrary(fr);
    }
    if (adv) {
        (void)FreeLibrary(adv);
    }
    if (rc == 0) {
        puts("PASS zero_fault460");
    }
    return rc;
}
