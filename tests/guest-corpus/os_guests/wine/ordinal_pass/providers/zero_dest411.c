// Dynamic Win64 guest checks for windows.storage.dll named-only export
// STORAGE_ClearDestinationsForAllApps (HRESULT(DWORD flags), no ordinal #540)
// covering the bounded Win11 custom-destination subset in an isolated guest
// FOLDERID_Recent\CustomDestinations directory.
#undef _WIN32_WINNT
#include "check.h"

#define KF_FLAG_DONT_UNEXPAND_VAL 0x2000u
#define HR_DEST_AGGREGATE ((HRESULT)0x80040F05L)

#define DEST_FLAG_AUTOMATIC 0x0001u
#define DEST_FLAG_INVALID_4 0x0004u
#define DEST_FLAG_CLEAR_CUSTOM 0x0100u
#define DEST_FLAG_REWRITE_KNOWN 0x0200u
#define DEST_FLAG_CLEAR_BOTH 0x0300u

typedef HRESULT (WINAPI *pfn_clear_dests)(DWORD flags);
typedef HRESULT (WINAPI *pfn_sh_set_known_folder_path)(
    const GUID *rfid, DWORD dwFlags, HANDLE hToken, LPCWSTR pszPath);

typedef LONG (WINAPI *pfn_reg_open_w)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *pfn_reg_query_w)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_del_val_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

static const GUID k_folderid_recent = {
    0xAE50C081u, 0xEBD2u, 0x438Au, {0x86, 0x55, 0x8A, 0x09, 0x2E, 0x34, 0x98, 0x7A}};

static const WCHAR k_usf_key[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";

// Valid known-category .customDestinations-ms binaries:
// six little-endian DWORDs [version=2, count=1, reserved=0, catType=1, kdc, 0xBABFFBAB].
static const uint32_t k_valid_kdc1[6] = {2u, 1u, 0u, 1u, 1u, 0xBABFFBABu};
static const uint32_t k_valid_kdc2[6] = {2u, 1u, 0u, 1u, 2u, 0xBABFFBABu};
static const uint32_t k_bad_footer[6] = {2u, 1u, 0u, 1u, 1u, 0xDEADBEEFu};
static const uint32_t k_unsupported_cat[6] = {2u, 1u, 0u, 0u, 1u, 0xBABFFBABu};
static const uint32_t k_short_payload[2] = {2u, 1u};
static const char k_unrelated_data[] = "unrelated-dest411";

static BOOL join_path(WCHAR *out, size_t cap, const WCHAR *dir, const WCHAR *leaf) {
    int n = swprintf(out, cap, L"%ls\\%ls", dir, leaf);
    return n > 0 && (size_t)n < cap;
}

static BOOL write_all(const WCHAR *path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    DWORD written = 0u;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    if (!CloseHandle(h)) {
        ok = FALSE;
    }
    return ok;
}

static BOOL file_exists(const WCHAR *path) {
    DWORD attrs = GetFileAttributesW(path);
    return attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0u;
}

static BOOL file_missing(const WCHAR *path) {
    return GetFileAttributesW(path) == INVALID_FILE_ATTRIBUTES;
}

static BOOL verify_bytes(const WCHAR *path, const void *expected, DWORD expected_len) {
    BYTE buf[64];
    if (expected_len > sizeof(buf) - 1u) {
        return FALSE;
    }
    HANDLE h = CreateFileW(
        path,
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    DWORD hi = 0u;
    DWORD lo = GetFileSize(h, &hi);
    if (lo != expected_len || hi != 0u) {
        CloseHandle(h);
        return FALSE;
    }
    DWORD nread = 0u;
    BOOL ok = ReadFile(h, buf, sizeof(buf), &nread, NULL)
        && nread == expected_len
        && memcmp(buf, expected, expected_len) == 0;
    if (!CloseHandle(h)) {
        ok = FALSE;
    }
    return ok;
}

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(ws != NULL && adv != NULL);

    // Named-only export: STORAGE_ClearDestinationsForAllApps; no ordinal #540.
    pfn_clear_dests p_clear =
        (pfn_clear_dests)(void *)GetProcAddress(ws, "STORAGE_ClearDestinationsForAllApps");
    CHECK(p_clear != NULL);
    CHECK(GetProcAddress(ws, MAKEINTRESOURCEA(540)) == NULL);

    pfn_sh_set_known_folder_path p_set_kf =
        (pfn_sh_set_known_folder_path)(void *)GetProcAddress(ws, "SHSetKnownFolderPath");
    CHECK(p_set_kf != NULL);

    pfn_reg_open_w p_reg_open = (pfn_reg_open_w)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    pfn_reg_query_w p_reg_query = (pfn_reg_query_w)(void *)GetProcAddress(adv, "RegQueryValueExW");
    pfn_reg_set_w p_reg_set = (pfn_reg_set_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    pfn_reg_del_val_w p_reg_del_val =
        (pfn_reg_del_val_w)(void *)GetProcAddress(adv, "RegDeleteValueW");
    pfn_reg_close p_reg_close = (pfn_reg_close)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(p_reg_open && p_reg_query && p_reg_set && p_reg_del_val && p_reg_close);

    // Snapshot any prior HKCU\...\User Shell Folders\Recent value for clean restoration.
    BOOL had_prev_recent = FALSE;
    DWORD prev_recent_type = 0u;
    BYTE prev_recent_data[MAX_PATH * sizeof(WCHAR)];
    DWORD prev_recent_cb = (DWORD)sizeof(prev_recent_data);
    {
        HKEY hk = NULL;
        if (p_reg_open(HKEY_CURRENT_USER, k_usf_key, 0u, KEY_READ, &hk) == ERROR_SUCCESS) {
            if (p_reg_query(
                    hk, L"Recent", NULL, &prev_recent_type, prev_recent_data, &prev_recent_cb)
                == ERROR_SUCCESS) {
                had_prev_recent = TRUE;
            }
            p_reg_close(hk);
        }
    }

    // Build an isolated fresh guest-temp directory strictly under guest C:\... (no host paths).
    WCHAR tmp_root[MAX_PATH];
    memset(tmp_root, 0, sizeof(tmp_root));
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_root);
    CHECK(tlen >= 3u && tlen < MAX_PATH - 120u);
    CHECK((tmp_root[0] == L'C' || tmp_root[0] == L'c')
        && tmp_root[1] == L':' && tmp_root[2] == L'\\');
    if (tmp_root[tlen - 1u] != L'\\') {
        tmp_root[tlen] = L'\\';
        tmp_root[tlen + 1u] = 0;
    }

    WCHAR recent_dir[MAX_PATH];
    WCHAR custom_dir[MAX_PATH];
    BOOL created_recent = FALSE;
    DWORD pid = GetCurrentProcessId();
    DWORD tick = GetTickCount();
    for (DWORD attempt = 0u; attempt < 32u; ++attempt) {
        int n = swprintf(
            recent_dir, MAX_PATH, L"%lszd411_%lu_%lu_%lu",
            tmp_root, (unsigned long)pid, (unsigned long)tick, (unsigned long)attempt);
        CHECK(n > 0 && (size_t)n < MAX_PATH);
        if (CreateDirectoryW(recent_dir, NULL)) {
            created_recent = TRUE;
            break;
        }
        CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
    }
    CHECK(created_recent);
    CHECK(join_path(custom_dir, MAX_PATH, recent_dir, L"CustomDestinations"));
    CHECK(CreateDirectoryW(custom_dir, NULL));

    CHECK(p_set_kf(&k_folderid_recent, KF_FLAG_DONT_UNEXPAND_VAL, NULL, recent_dir) == S_OK);

    WCHAR kdc1_path[MAX_PATH];
    WCHAR kdc2_path[MAX_PATH];
    WCHAR bad_footer_path[MAX_PATH];
    WCHAR unsup_path[MAX_PATH];
    WCHAR short_path[MAX_PATH];
    WCHAR locked_path[MAX_PATH];
    WCHAR after_lock_path[MAX_PATH];
    WCHAR keep_path[MAX_PATH];

    CHECK(join_path(kdc1_path, MAX_PATH, custom_dir, L"zz_kdc1.customDestinations-ms"));
    CHECK(join_path(kdc2_path, MAX_PATH, custom_dir, L"zz_kdc2.customDestinations-ms"));
    CHECK(join_path(bad_footer_path, MAX_PATH, custom_dir, L"00_bad_footer.customDestinations-ms"));
    CHECK(join_path(unsup_path, MAX_PATH, custom_dir, L"01_unsup.customDestinations-ms"));
    CHECK(join_path(short_path, MAX_PATH, custom_dir, L"02_short.customDestinations-ms"));
    CHECK(join_path(locked_path, MAX_PATH, custom_dir, L"00_locked.customDestinations-ms"));
    CHECK(join_path(after_lock_path, MAX_PATH, custom_dir, L"zz_after_lock.customDestinations-ms"));
    CHECK(join_path(keep_path, MAX_PATH, custom_dir, L"keep_unrelated.txt"));

    const DWORD k_unrelated_len = (DWORD)(sizeof(k_unrelated_data) - 1u);
    CHECK(write_all(keep_path, k_unrelated_data, k_unrelated_len));

    // 1. Flag validation: 0 and 4 -> E_INVALIDARG; automatic request 1 -> E_NOTIMPL.
    CHECK(write_all(kdc1_path, k_valid_kdc1, (DWORD)sizeof(k_valid_kdc1)));
    CHECK(write_all(kdc2_path, k_valid_kdc2, (DWORD)sizeof(k_valid_kdc2)));

    CHECK(p_clear(0u) == E_INVALIDARG);
    CHECK(p_clear(DEST_FLAG_INVALID_4) == E_INVALIDARG);
    CHECK(p_clear(DEST_FLAG_AUTOMATIC) == E_NOTIMPL);

    CHECK(verify_bytes(kdc1_path, k_valid_kdc1, (DWORD)sizeof(k_valid_kdc1)));
    CHECK(verify_bytes(kdc2_path, k_valid_kdc2, (DWORD)sizeof(k_valid_kdc2)));
    CHECK(verify_bytes(keep_path, k_unrelated_data, k_unrelated_len));

    // 2. 0x200 rewrites valid known-only files with unchanged bytes; unrelated preserved.
    CHECK(p_clear(DEST_FLAG_REWRITE_KNOWN) == S_OK);
    CHECK(verify_bytes(kdc1_path, k_valid_kdc1, (DWORD)sizeof(k_valid_kdc1)));
    CHECK(verify_bytes(kdc2_path, k_valid_kdc2, (DWORD)sizeof(k_valid_kdc2)));
    CHECK(verify_bytes(keep_path, k_unrelated_data, k_unrelated_len));

    // 3. 0x100 deletes valid known-only files (both kdc=1 and kdc=2); unrelated preserved.
    CHECK(p_clear(DEST_FLAG_CLEAR_CUSTOM) == S_OK);
    CHECK(file_missing(kdc1_path));
    CHECK(file_missing(kdc2_path));
    CHECK(verify_bytes(keep_path, k_unrelated_data, k_unrelated_len));

    // 4. 0x300 deletes valid known-only files as well; unrelated preserved.
    CHECK(write_all(kdc1_path, k_valid_kdc1, (DWORD)sizeof(k_valid_kdc1)));
    CHECK(write_all(kdc2_path, k_valid_kdc2, (DWORD)sizeof(k_valid_kdc2)));
    CHECK(p_clear(DEST_FLAG_CLEAR_BOTH) == S_OK);
    CHECK(file_missing(kdc1_path));
    CHECK(file_missing(kdc2_path));
    CHECK(verify_bytes(keep_path, k_unrelated_data, k_unrelated_len));

    // 5. Malformed footer / unsupported category / truncated payload:
    //    returns 0x80040F05 aggregate while continuing valid files and preserving
    //    invalid and unrelated files.
    CHECK(write_all(bad_footer_path, k_bad_footer, (DWORD)sizeof(k_bad_footer)));
    CHECK(write_all(unsup_path, k_unsupported_cat, (DWORD)sizeof(k_unsupported_cat)));
    CHECK(write_all(short_path, k_short_payload, (DWORD)sizeof(k_short_payload)));
    CHECK(write_all(kdc1_path, k_valid_kdc1, (DWORD)sizeof(k_valid_kdc1)));
    CHECK(write_all(kdc2_path, k_valid_kdc2, (DWORD)sizeof(k_valid_kdc2)));

    CHECK(p_clear(DEST_FLAG_REWRITE_KNOWN) == HR_DEST_AGGREGATE);
    CHECK(verify_bytes(bad_footer_path, k_bad_footer, (DWORD)sizeof(k_bad_footer)));
    CHECK(verify_bytes(unsup_path, k_unsupported_cat, (DWORD)sizeof(k_unsupported_cat)));
    CHECK(verify_bytes(short_path, k_short_payload, (DWORD)sizeof(k_short_payload)));
    CHECK(verify_bytes(kdc1_path, k_valid_kdc1, (DWORD)sizeof(k_valid_kdc1)));
    CHECK(verify_bytes(kdc2_path, k_valid_kdc2, (DWORD)sizeof(k_valid_kdc2)));
    CHECK(verify_bytes(keep_path, k_unrelated_data, k_unrelated_len));

    CHECK(p_clear(DEST_FLAG_CLEAR_CUSTOM) == HR_DEST_AGGREGATE);
    CHECK(file_missing(kdc1_path));
    CHECK(file_missing(kdc2_path));
    CHECK(verify_bytes(bad_footer_path, k_bad_footer, (DWORD)sizeof(k_bad_footer)));
    CHECK(verify_bytes(unsup_path, k_unsupported_cat, (DWORD)sizeof(k_unsupported_cat)));
    CHECK(verify_bytes(short_path, k_short_payload, (DWORD)sizeof(k_short_payload)));
    CHECK(verify_bytes(keep_path, k_unrelated_data, k_unrelated_len));

    CHECK(DeleteFileW(bad_footer_path));
    CHECK(DeleteFileW(unsup_path));
    CHECK(DeleteFileW(short_path));

    // 6. Exclusive-open file -> 0x80040F05 aggregate while continuing valid files,
    //    preserving the locked file and unrelated files.
    CHECK(write_all(locked_path, k_valid_kdc1, (DWORD)sizeof(k_valid_kdc1)));
    CHECK(write_all(after_lock_path, k_valid_kdc2, (DWORD)sizeof(k_valid_kdc2)));

    HANDLE h_lock = CreateFileW(
        locked_path,
        GENERIC_READ | GENERIC_WRITE,
        0u,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL);
    CHECK(h_lock != INVALID_HANDLE_VALUE);

    CHECK(p_clear(DEST_FLAG_REWRITE_KNOWN) == HR_DEST_AGGREGATE);
    CHECK(file_exists(locked_path));
    CHECK(verify_bytes(after_lock_path, k_valid_kdc2, (DWORD)sizeof(k_valid_kdc2)));
    CHECK(verify_bytes(keep_path, k_unrelated_data, k_unrelated_len));

    CHECK(p_clear(DEST_FLAG_CLEAR_BOTH) == HR_DEST_AGGREGATE);
    CHECK(file_missing(after_lock_path));
    CHECK(file_exists(locked_path));
    CHECK(verify_bytes(keep_path, k_unrelated_data, k_unrelated_len));

    CHECK(CloseHandle(h_lock));
    CHECK(verify_bytes(locked_path, k_valid_kdc1, (DWORD)sizeof(k_valid_kdc1)));

    // Once unlocked, valid file is deleted cleanly with S_OK.
    CHECK(p_clear(DEST_FLAG_CLEAR_CUSTOM) == S_OK);
    CHECK(file_missing(locked_path));
    CHECK(verify_bytes(keep_path, k_unrelated_data, k_unrelated_len));

    // Clean up files, isolated directories, and FOLDERID_Recent redirection.
    CHECK(DeleteFileW(keep_path));
    CHECK(RemoveDirectoryW(custom_dir));
    CHECK(RemoveDirectoryW(recent_dir));

    {
        HKEY hk = NULL;
        if (p_reg_open(HKEY_CURRENT_USER, k_usf_key, 0u, KEY_WRITE, &hk) == ERROR_SUCCESS) {
            if (had_prev_recent) {
                CHECK(p_reg_set(
                    hk, L"Recent", 0u, prev_recent_type, prev_recent_data, prev_recent_cb)
                    == ERROR_SUCCESS);
            } else {
                p_reg_del_val(hk, L"Recent");
            }
            p_reg_close(hk);
        }
    }

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_dest411");
    return 0;
}
