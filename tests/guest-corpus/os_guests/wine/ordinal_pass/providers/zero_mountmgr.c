// Dynamic Win64 guest assertions for guest-local MountPointManager KObject,
// IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED (0x6dc018),
// IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_DELETED (0x6dc01c),
// IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH (0x6d0030),
// IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS (0x6d0034),
// and kernelbase.dll!NotifyMountMgr.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define MM_IOCTL_CREATED        0x006dc018u
#define MM_IOCTL_DELETED        0x006dc01cu
#define MM_IOCTL_QUERY_PATH     0x006d0030u
#define MM_IOCTL_QUERY_PATHS    0x006d0034u
#define MM_IOCTL_UNKNOWN        0x006d00fcu

#ifndef DDD_REMOVE_DEFINITION
#define DDD_REMOVE_DEFINITION   0x00000002u
#endif
#ifndef ERROR_NOT_A_REPARSE_POINT
#define ERROR_NOT_A_REPARSE_POINT 4390u
#endif

typedef VOID (WINAPI *NotifyMountMgrFn)(LPCWSTR dir, LPCWSTR vol, BOOL adding);

static DWORD harddisk_vol_for_drive(WCHAR drive) {
    WCHAR up = (drive >= L'a' && drive <= L'z') ? (WCHAR)(drive - L'a' + L'A') : drive;
    if (up == L'C') return 1u;
    if (up == L'Z') return 2u;
    return 3u + (DWORD)(up - L'A');
}

static size_t build_target_name(BYTE *dst, size_t cap, LPCWSTR name) {
    size_t chars = wcslen(name);
    size_t bytes = chars * sizeof(WCHAR);
    size_t total = 2u + bytes + sizeof(WCHAR);
    if (total > cap || bytes > 0xFFFFu) return 0u;
    WORD len16 = (WORD)bytes;
    memcpy(dst, &len16, sizeof(len16));
    memcpy(dst + 2u, name, bytes);
    WORD nul = 0u;
    memcpy(dst + 2u + bytes, &nul, sizeof(nul));
    return total;
}

static size_t build_volume_mount_point(BYTE *dst, size_t cap, LPCWSTR src, LPCWSTR tgt) {
    size_t src_bytes = wcslen(src) * sizeof(WCHAR);
    size_t tgt_bytes = wcslen(tgt) * sizeof(WCHAR);
    size_t total = 8u + src_bytes + tgt_bytes;
    if (total > cap || src_bytes > 0xFFFFu || tgt_bytes > 0xFFFFu || (8u + src_bytes) > 0xFFFFu) {
        return 0u;
    }
    WORD hdr[4];
    hdr[0] = 8u;
    hdr[1] = (WORD)src_bytes;
    hdr[2] = (WORD)(8u + src_bytes);
    hdr[3] = (WORD)tgt_bytes;
    memcpy(dst, hdr, sizeof(hdr));
    memcpy(dst + 8u, src, src_bytes);
    memcpy(dst + 8u + src_bytes, tgt, tgt_bytes);
    return total;
}

static BOOL multi_sz_contains_ci(const WCHAR *msz, DWORD byte_len, LPCWSTR needle) {
    if (byte_len < 4u || (byte_len & 1u) != 0u) return FALSE;
    size_t total_chars = byte_len / sizeof(WCHAR);
    if (msz[total_chars - 1u] != 0 || msz[total_chars - 2u] != 0) return FALSE;
    size_t pos = 0u;
    while (pos < total_chars && msz[pos] != 0) {
        size_t slen = wcslen(msz + pos);
        if (_wcsicmp(msz + pos, needle) == 0) return TRUE;
        pos += slen + 1u;
    }
    return FALSE;
}

static DWORD multi_sz_count(const WCHAR *msz, DWORD byte_len) {
    if (byte_len < 4u || (byte_len & 1u) != 0u) return 0u;
    size_t total_chars = byte_len / sizeof(WCHAR);
    DWORD count = 0u;
    size_t pos = 0u;
    while (pos < total_chars && msz[pos] != 0) {
        size_t slen = wcslen(msz + pos);
        count++;
        pos += slen + 1u;
    }
    return count;
}

// Two-step odd-aligned probe + full read for IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH[S].
static BOOL query_dos_paths_odd(
    HANDLE mgr,
    DWORD ioctl,
    LPCWSTR target,
    WCHAR *out_msz,
    DWORD out_msz_chars,
    DWORD *out_msz_bytes,
    DWORD *out_err
) {
    BYTE in_raw[520];
    memset(in_raw, 0x5A, sizeof(in_raw));
    size_t in_len = build_target_name(in_raw + 1, sizeof(in_raw) - 2u, target);
    if (in_len == 0u) {
        *out_err = ERROR_INVALID_PARAMETER;
        return FALSE;
    }

    BYTE probe[10];
    memset(probe, 0xAB, sizeof(probe));
    BYTE ret_buf[6];
    memset(ret_buf, 0xCC, sizeof(ret_buf));

    BOOL ok = DeviceIoControl(
        mgr,
        ioctl,
        in_raw + 1,
        (DWORD)in_len,
        probe + 1,
        8u,
        (LPDWORD)(ret_buf + 1),
        NULL
    );
    DWORD got = 0u;
    memcpy(&got, ret_buf + 1, sizeof(got));
    if (ret_buf[0] != 0xCC || ret_buf[5] != 0xCC) {
        *out_err = ERROR_INVALID_DATA;
        return FALSE;
    }

    if (ok) {
        DWORD msz_bytes = 0u;
        memcpy(&msz_bytes, probe + 1, sizeof(msz_bytes));
        if (probe[0] != 0xAB || probe[9] != 0xAB || got != 4u + msz_bytes ||
            msz_bytes > out_msz_chars * sizeof(WCHAR)) {
            *out_err = ERROR_INVALID_DATA;
            return FALSE;
        }
        memcpy(out_msz, probe + 5, msz_bytes);
        *out_msz_bytes = msz_bytes;
        *out_err = 0u;
        return TRUE;
    }

    DWORD err = GetLastError();
    if (err != ERROR_MORE_DATA) {
        *out_err = err;
        return FALSE;
    }
    if (got != 4u || probe[0] != 0xAB || probe[5] != 0xAB || probe[9] != 0xAB) {
        *out_err = ERROR_INVALID_DATA;
        return FALSE;
    }
    DWORD msz_bytes = 0u;
    memcpy(&msz_bytes, probe + 1, sizeof(msz_bytes));
    if (msz_bytes < 4u || (msz_bytes & 1u) != 0u || msz_bytes > out_msz_chars * sizeof(WCHAR)) {
        *out_err = ERROR_INSUFFICIENT_BUFFER;
        return FALSE;
    }

    DWORD total = 4u + msz_bytes;
    BYTE *full = (BYTE *)malloc(total + 2u);
    if (!full) {
        *out_err = ERROR_NOT_ENOUGH_MEMORY;
        return FALSE;
    }
    memset(full, 0xDD, total + 2u);
    ok = DeviceIoControl(
        mgr,
        ioctl,
        in_raw + 1,
        (DWORD)in_len,
        full + 1,
        total,
        (LPDWORD)(ret_buf + 1),
        NULL
    );
    DWORD err2 = ok ? 0u : GetLastError();
    memcpy(&got, ret_buf + 1, sizeof(got));
    BOOL valid = ok &&
                 got == total &&
                 full[0] == 0xDD &&
                 full[total + 1u] == 0xDD &&
                 ret_buf[0] == 0xCC &&
                 ret_buf[5] == 0xCC;
    if (valid) {
        DWORD msz_bytes2 = 0u;
        memcpy(&msz_bytes2, full + 1, sizeof(msz_bytes2));
        if (msz_bytes2 != msz_bytes) {
            valid = FALSE;
        } else {
            memcpy(out_msz, full + 5, msz_bytes);
            *out_msz_bytes = msz_bytes;
        }
    }
    free(full);
    if (!valid) {
        *out_err = ok ? ERROR_INVALID_DATA : err2;
        return FALSE;
    }
    *out_err = 0u;
    return TRUE;
}

static void to_lower_wide(WCHAR *dst, LPCWSTR src) {
    size_t i = 0u;
    for (; src[i] != 0; i++) {
        WCHAR c = src[i];
        if (c >= L'A' && c <= L'Z') c = (WCHAR)(c - L'A' + L'a');
        dst[i] = c;
    }
    dst[i] = 0;
}

int main(void) {
    HMODULE kb = LoadLibraryA("kernelbase.dll");
    HMODULE k32 = LoadLibraryA("kernel32.dll");
    CHECK(kb && k32);
    CHECK(is_port_builtin(kb) && is_port_builtin(k32));

    NotifyMountMgrFn pNotifyMountMgr =
        (NotifyMountMgrFn)(void *)GetProcAddress(kb, "NotifyMountMgr");
    CHECK(pNotifyMountMgr != NULL);
    CHECK(GetProcAddress(k32, "NotifyMountMgr") == NULL);
    pNotifyMountMgr(NULL, NULL, FALSE);

    // 1. MountPointManager open validation (disposition + subpath).
    CHECK(CreateFileW(L"\\\\.\\MountPointManager", 0u, FILE_SHARE_READ | FILE_SHARE_WRITE,
                      NULL, CREATE_ALWAYS, 0u, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(CreateFileW(L"\\\\.\\MountPointManager\\sub", 0u, FILE_SHARE_READ | FILE_SHARE_WRITE,
                      NULL, OPEN_EXISTING, 0u, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_NAME);

    HANDLE h_query = CreateFileW(
        L"\\\\.\\MountPointManager",
        0u,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL,
        OPEN_EXISTING,
        0u,
        NULL
    );
    CHECK(h_query != INVALID_HANDLE_VALUE);

    HANDLE h_rw = CreateFileW(
        L"\\\\.\\MountPointManager",
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL,
        OPEN_EXISTING,
        0u,
        NULL
    );
    CHECK(h_rw != INVALID_HANDLE_VALUE);
    HANDLE self = GetCurrentProcess(), limited = NULL, escalated = NULL;
    CHECK(DuplicateHandle(self, h_rw, self, &limited, GENERIC_READ, FALSE, 0));
    CHECK(!DuplicateHandle(self, limited, self, &escalated, GENERIC_WRITE, FALSE, 0));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    DWORD ignored = 0;
    CHECK(!DeviceIoControl(limited, MM_IOCTL_CREATED, NULL, 0, NULL, 0, &ignored, NULL));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(CloseHandle(limited));

    // 2. Baseline query on live volume targets (both \Device\HarddiskVolume1 and \??\Volume{...}).
    WCHAR vol_guid[64];
    CHECK(GetVolumeNameForVolumeMountPointW(L"C:\\", vol_guid, 64u) == TRUE);

    WCHAR nt_vol_guid[64];
    size_t vlen = wcslen(vol_guid);
    CHECK(vlen > 10u && vol_guid[0] == L'\\' && vol_guid[1] == L'\\' &&
          vol_guid[2] == L'?' && vol_guid[3] == L'\\');
    swprintf(nt_vol_guid, 64u, L"\\??\\%ls", vol_guid + 4);
    if (nt_vol_guid[wcslen(nt_vol_guid) - 1u] == L'\\') {
        nt_vol_guid[wcslen(nt_vol_guid) - 1u] = 0;
    }

    WCHAR msz[2048];
    DWORD msz_bytes = 0u;
    DWORD qerr = 0u;
    CHECK(query_dos_paths_odd(
        h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume1",
        msz, 2048u, &msz_bytes, &qerr));
    CHECK(multi_sz_contains_ci(msz, msz_bytes, L"C:"));

    CHECK(query_dos_paths_odd(
        h_query, MM_IOCTL_QUERY_PATHS, nt_vol_guid,
        msz, 2048u, &msz_bytes, &qerr));
    CHECK(multi_sz_contains_ci(msz, msz_bytes, L"C:"));

    CHECK(query_dos_paths_odd(
        h_query, MM_IOCTL_QUERY_PATH, L"\\Device\\HarddiskVolume1",
        msz, 2048u, &msz_bytes, &qerr));
    CHECK(multi_sz_count(msz, msz_bytes) == 1u);

    // Overlapped completion on IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS.
    {
        BYTE target_buf[128];
        size_t tlen = build_target_name(target_buf, sizeof(target_buf), L"\\Device\\HarddiskVolume1");
        CHECK(tlen > 0u);
        BYTE out_buf[256];
        HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(ev != NULL);
        OVERLAPPED ov;
        memset(&ov, 0, sizeof(ov));
        ov.hEvent = ev;
        CHECK(DeviceIoControl(
            h_query, MM_IOCTL_QUERY_PATHS, target_buf, (DWORD)tlen,
            out_buf, sizeof(out_buf), NULL, &ov) == TRUE);
        CHECK(ov.Internal == 0u && ov.InternalHigh >= 12u);
        CHECK(WaitForSingleObject(ev, 0u) == WAIT_OBJECT_0);
        CHECK(CloseHandle(ev));
    }

    // 3. Negative access, IOCTL, handle-type, target, and buffer checks.
    {
        BYTE packed[256];
        size_t plen = build_volume_mount_point(packed, sizeof(packed), L"\\??\\C:\\mm_nope", nt_vol_guid);
        CHECK(plen > 0u);
        DWORD ret = 0u;
        CHECK(DeviceIoControl(h_query, MM_IOCTL_CREATED, packed, (DWORD)plen, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);

        CHECK(DeviceIoControl(h_rw, MM_IOCTL_UNKNOWN, NULL, 0u, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_FUNCTION);

        BYTE tbuf[128];
        size_t tlen = build_target_name(tbuf, sizeof(tbuf), L"\\Device\\HarddiskVolume1");
        BYTE obuf[64];
        CHECK(DeviceIoControl(h_query, MM_IOCTL_QUERY_PATHS, tbuf, (DWORD)tlen, obuf, sizeof(obuf), NULL, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        BYTE tiny[3] = { 0xEE, 0xEE, 0xEE };
        CHECK(DeviceIoControl(h_query, MM_IOCTL_QUERY_PATHS, tbuf, (DWORD)tlen, tiny, 3u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(tiny[0] == 0xEE && tiny[1] == 0xEE && tiny[2] == 0xEE);

        // Non-MountPointManager handle rejects MountMgr IOCTL.
        HANDLE h_nul = CreateFileW(L"NUL", GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                   NULL, OPEN_EXISTING, 0u, NULL);
        CHECK(h_nul != INVALID_HANDLE_VALUE);
        CHECK(DeviceIoControl(h_nul, MM_IOCTL_QUERY_PATHS, tbuf, (DWORD)tlen, obuf, sizeof(obuf), &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_FUNCTION);
        CHECK(CloseHandle(h_nul));

        // Unknown targets fail with ERROR_FILE_NOT_FOUND.
        CHECK(!query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume99",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(qerr == ERROR_FILE_NOT_FOUND);

        CHECK(!query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\??\\Volume{00000000-0000-0000-0000-000000000000}",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(qerr == ERROR_FILE_NOT_FOUND);

        // Malformed MOUNTMGR_TARGET_NAME / MOUNTMGR_VOLUME_MOUNT_POINT.
        BYTE bad_target[4] = { 0, 0, 0, 0 };
        CHECK(DeviceIoControl(h_query, MM_IOCTL_QUERY_PATHS, bad_target, 4u, obuf, sizeof(obuf), &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        BYTE bad_mp_short[6] = { 8, 0, 2, 0, 10, 0 };
        CHECK(DeviceIoControl(h_rw, MM_IOCTL_CREATED, bad_mp_short, 6u, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        BYTE bad_mp_off[12] = { 4, 0, 2, 0, 8, 0, 2, 0, 'A', 0, 'B', 0 };
        CHECK(DeviceIoControl(h_rw, MM_IOCTL_CREATED, bad_mp_off, 12u, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        BYTE bad_mp_odd[12] = { 8, 0, 3, 0, 10, 0, 2, 0, 'A', 0, 'B', 0 };
        CHECK(DeviceIoControl(h_rw, MM_IOCTL_CREATED, bad_mp_odd, 12u, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // 4. Prepare unique guest directories and a regular file under temp root.
    WCHAR temp_dir[MAX_PATH];
    DWORD tdir_len = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tdir_len >= 3u && tdir_len < MAX_PATH - 64u && temp_dir[1] == L':');
    while (tdir_len > 2u && temp_dir[tdir_len - 1u] == L'\\') {
        temp_dir[--tdir_len] = 0;
    }

    DWORD pid = GetCurrentProcessId();
    WCHAR dir_plain[MAX_PATH], dir_plain_slash[MAX_PATH], dir_plain_lower[MAX_PATH];
    WCHAR dir_real[MAX_PATH], dir_real_slash[MAX_PATH], nt_dir_real[MAX_PATH];
    WCHAR dir_missing[MAX_PATH], nt_dir_missing[MAX_PATH];
    WCHAR file_path[MAX_PATH], nt_file_path[MAX_PATH];

    swprintf(dir_plain, MAX_PATH, L"%ls\\zmm_plain_%lu", temp_dir, (unsigned long)pid);
    swprintf(dir_plain_slash, MAX_PATH, L"%ls\\", dir_plain);
    to_lower_wide(dir_plain_lower, dir_plain);

    swprintf(dir_real, MAX_PATH, L"%ls\\zmm_real_%lu", temp_dir, (unsigned long)pid);
    swprintf(dir_real_slash, MAX_PATH, L"%ls\\", dir_real);
    swprintf(nt_dir_real, MAX_PATH, L"\\??\\%ls", dir_real);

    swprintf(dir_missing, MAX_PATH, L"%ls\\zmm_missing_%lu", temp_dir, (unsigned long)pid);
    swprintf(nt_dir_missing, MAX_PATH, L"\\??\\%ls", dir_missing);

    swprintf(file_path, MAX_PATH, L"%ls\\zmm_file_%lu.txt", temp_dir, (unsigned long)pid);
    swprintf(nt_file_path, MAX_PATH, L"\\??\\%ls", file_path);

    CHECK(CreateDirectoryW(dir_plain, NULL));
    CHECK(CreateDirectoryW(dir_real, NULL));
    HANDLE hf = CreateFileW(file_path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    CHECK(CloseHandle(hf));

    // 5. NotifyMountMgr positive add/delete with odd-aligned wide strings;
    //    must NOT create an actual mount link in dos.rs.
    {
        size_t bytes = (wcslen(dir_plain_slash) + 1u) * sizeof(WCHAR);
        BYTE odd_dir[MAX_PATH * 2 + 4];
        memset(odd_dir, 0x77, sizeof(odd_dir));
        memcpy(odd_dir + 1, dir_plain_slash, bytes);

        SetLastError(0x13572468u);
        pNotifyMountMgr((LPCWSTR)(odd_dir + 1), vol_guid, TRUE);
        CHECK(GetLastError() == 0x13572468u);
        CHECK(odd_dir[0] == 0x77 && odd_dir[1u + bytes] == 0x77);

        CHECK(query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume1",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(multi_sz_contains_ci(msz, msz_bytes, dir_plain));

        // Actual mount link MUST NOT exist.
        WCHAR probe_vol[64];
        CHECK(GetVolumeNameForVolumeMountPointW(dir_plain_slash, probe_vol, 64u) == FALSE);
        CHECK(GetLastError() == ERROR_NOT_A_REPARSE_POINT);

        // Case-insensitive delete removes notification.
        pNotifyMountMgr(dir_plain_lower, vol_guid, FALSE);
        CHECK(query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume1",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(!multi_sz_contains_ci(msz, msz_bytes, dir_plain));
    }

    // 6. SetVolumeMountPointW / DeleteVolumeMountPointW notify MountMgr outside lock;
    //    MountMgr delete does not remove actual link; raw IOCTL 0x6dc018/0x6dc01c works.
    {
        CHECK(SetVolumeMountPointW(dir_real_slash, vol_guid) == TRUE);
        CHECK(query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume1",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(multi_sz_contains_ci(msz, msz_bytes, dir_real));

        pNotifyMountMgr(dir_real_slash, vol_guid, FALSE);
        CHECK(query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume1",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(!multi_sz_contains_ci(msz, msz_bytes, dir_real));

        // Actual link in dos.rs is still intact.
        WCHAR probe_vol[64];
        CHECK(GetVolumeNameForVolumeMountPointW(dir_real_slash, probe_vol, 64u) == TRUE);

        // Re-add via odd-aligned raw IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED.
        BYTE odd_mp[640];
        memset(odd_mp, 0x33, sizeof(odd_mp));
        size_t plen = build_volume_mount_point(odd_mp + 1, sizeof(odd_mp) - 2u, nt_dir_real, nt_vol_guid);
        CHECK(plen > 0u);
        DWORD ret = 99u;
        CHECK(DeviceIoControl(
            h_rw, MM_IOCTL_CREATED, odd_mp + 1, (DWORD)plen, NULL, 0u, &ret, NULL) == TRUE);
        CHECK(ret == 0u && odd_mp[0] == 0x33 && odd_mp[1u + plen] == 0x33);

        CHECK(query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume1",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(multi_sz_contains_ci(msz, msz_bytes, dir_real));

        // DeleteVolumeMountPointW removes both actual link and MountMgr notification.
        CHECK(DeleteVolumeMountPointW(dir_real_slash) == TRUE);
        CHECK(query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume1",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(!multi_sz_contains_ci(msz, msz_bytes, dir_real));

        // Second raw delete on absent entry fails with ERROR_FILE_NOT_FOUND.
        CHECK(DeviceIoControl(
            h_rw, MM_IOCTL_DELETED, odd_mp + 1, (DWORD)plen, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    }

    // 7. DefineDosDevice (volume=false) excluded; SetVolumeMountPoint drive (volume=true) included.
    {
        DWORD mask = GetLogicalDrives();
        WCHAR subst_ch = 0, vol_ch = 0;
        for (WCHAR d = L'D'; d <= L'Y'; d++) {
            if ((mask & (1u << (d - L'A'))) == 0u) {
                if (!subst_ch) subst_ch = d;
                else if (!vol_ch) { vol_ch = d; break; }
            }
        }
        CHECK(subst_ch != 0 && vol_ch != 0);

        WCHAR subst_name[4] = { subst_ch, L':', 0, 0 };
        WCHAR vol_name[4] = { vol_ch, L':', 0, 0 };
        WCHAR vol_slash[5] = { vol_ch, L':', L'\\', 0, 0 };
        WCHAR subst_dev[64], vol_dev[64], subst_folder[64];
        swprintf(subst_dev, 64u, L"\\Device\\HarddiskVolume%lu", (unsigned long)harddisk_vol_for_drive(subst_ch));
        swprintf(vol_dev, 64u, L"\\Device\\HarddiskVolume%lu", (unsigned long)harddisk_vol_for_drive(vol_ch));
        swprintf(subst_folder, 64u, L"\\??\\%ls\\sub", subst_name);

        CHECK(DefineDosDeviceW(0u, subst_name, dir_plain) == TRUE);
        CHECK(SetVolumeMountPointW(vol_slash, vol_guid) == TRUE);

        CHECK(query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume1",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(!multi_sz_contains_ci(msz, msz_bytes, subst_name));
        CHECK(multi_sz_contains_ci(msz, msz_bytes, vol_name));

        CHECK(!query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, subst_dev,
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(qerr == ERROR_FILE_NOT_FOUND);

        CHECK(query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, vol_dev,
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(multi_sz_contains_ci(msz, msz_bytes, vol_name));

        BYTE subst_mp[256];
        size_t slen = build_volume_mount_point(subst_mp, sizeof(subst_mp), subst_folder, nt_vol_guid);
        DWORD ret = 0u;
        CHECK(DeviceIoControl(h_rw, MM_IOCTL_CREATED, subst_mp, (DWORD)slen, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_PATH_NOT_FOUND);

        CHECK(DeleteVolumeMountPointW(vol_slash) == TRUE);
        CHECK(DefineDosDeviceW(DDD_REMOVE_DEFINITION, subst_name, NULL) == TRUE);

        CHECK(query_dos_paths_odd(
            h_query, MM_IOCTL_QUERY_PATHS, L"\\Device\\HarddiskVolume1",
            msz, 2048u, &msz_bytes, &qerr));
        CHECK(!multi_sz_contains_ci(msz, msz_bytes, vol_name));
    }

    // 8. Negative folder/volume validation checks.
    {
        DWORD ret = 0u;
        BYTE mp[640];
        size_t plen;

        // Non-existent folder.
        plen = build_volume_mount_point(mp, sizeof(mp), nt_dir_missing, nt_vol_guid);
        CHECK(DeviceIoControl(h_rw, MM_IOCTL_CREATED, mp, (DWORD)plen, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_PATH_NOT_FOUND);

        // Regular file (not a directory).
        plen = build_volume_mount_point(mp, sizeof(mp), nt_file_path, nt_vol_guid);
        CHECK(DeviceIoControl(h_rw, MM_IOCTL_CREATED, mp, (DWORD)plen, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        // Bare drive root.
        plen = build_volume_mount_point(mp, sizeof(mp), L"\\??\\C:\\", nt_vol_guid);
        CHECK(DeviceIoControl(h_rw, MM_IOCTL_CREATED, mp, (DWORD)plen, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_NAME);

        // Traversal path.
        plen = build_volume_mount_point(mp, sizeof(mp), L"\\??\\C:\\a\\..\\b", nt_vol_guid);
        CHECK(DeviceIoControl(h_rw, MM_IOCTL_CREATED, mp, (DWORD)plen, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_NAME);

        // Unknown volume GUID.
        plen = build_volume_mount_point(
            mp, sizeof(mp), nt_dir_real, L"\\??\\Volume{00000000-0000-0000-0000-000000000000}");
        CHECK(DeviceIoControl(h_rw, MM_IOCTL_CREATED, mp, (DWORD)plen, NULL, 0u, &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);

        // NULL pointers to NotifyMountMgr are safe no-ops.
        pNotifyMountMgr(NULL, vol_guid, TRUE);
        pNotifyMountMgr(dir_plain_slash, NULL, TRUE);
        pNotifyMountMgr(NULL, NULL, FALSE);
    }

    // 9. Close handles and clean up filesystem artifacts.
    CHECK(CloseHandle(h_query));
    CHECK(CloseHandle(h_rw));
    {
        BYTE tbuf[128];
        size_t tlen = build_target_name(tbuf, sizeof(tbuf), L"\\Device\\HarddiskVolume1");
        BYTE obuf[64];
        DWORD ret = 0u;
        CHECK(DeviceIoControl(h_query, MM_IOCTL_QUERY_PATHS, tbuf, (DWORD)tlen, obuf, sizeof(obuf), &ret, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    }

    CHECK(DeleteFileW(file_path));
    CHECK(RemoveDirectoryW(dir_plain));
    CHECK(RemoveDirectoryW(dir_real));

    puts("PASS zero_mountmgr");
    return 0;
}
