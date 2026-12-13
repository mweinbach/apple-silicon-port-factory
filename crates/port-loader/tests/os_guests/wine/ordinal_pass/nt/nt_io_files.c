#undef _WIN32_WINNT
#include "check.h"

typedef struct { USHORT len, max; WCHAR *buf; } unicode_t;
typedef struct { ULONG len; HANDLE root; unicode_t *name; ULONG flags; void *sec, *qos; } oa_t;
typedef struct { union { LONG status; void *ptr; }; ULONG_PTR info; } iosb_t;

typedef LONG (WINAPI *delete_file_t)(const oa_t *);
typedef LONG (WINAPI *lock_file_t)(
    HANDLE, HANDLE, void *, void *, void *,
    const LONGLONG *, const LONGLONG *, const ULONG *, BYTE, BYTE
);
typedef LONG (WINAPI *unlock_file_t)(HANDLE, void *, const LONGLONG *, const LONGLONG *, const ULONG *);
typedef LONG (WINAPI *query_ea_t)(HANDLE, void *, void *, ULONG, BYTE, const void *, ULONG, const ULONG *, BYTE);
typedef LONG (WINAPI *set_ea_t)(HANDLE, void *, const void *, ULONG);
typedef LONG (WINAPI *set_vol_t)(HANDLE, void *, const void *, ULONG, ULONG);

#define GET(type, fn) type fn = (type)(void *)GetProcAddress(nt, #fn); CHECK(fn)

static ULONG align4(ULONG n) { return (n + 3u) & ~3u; }

static ULONG write_full_ea(BYTE *dst, BYTE flags, const char *name, const char *val, int has_next) {
    ULONG nlen = (ULONG)strlen(name);
    ULONG vlen = (ULONG)strlen(val);
    ULONG raw = 8u + nlen + 1u + vlen;
    ULONG next = has_next ? align4(raw) : 0u;
    USHORT v16 = (USHORT)vlen;
    memcpy(dst, &next, 4);
    dst[4] = flags;
    dst[5] = (BYTE)nlen;
    memcpy(dst + 6, &v16, 2);
    memcpy(dst + 8, name, nlen + 1u);
    memcpy(dst + 8 + nlen + 1u, val, vlen);
    if (has_next && next > raw) memset(dst + raw, 0, next - raw);
    return has_next ? next : raw;
}

static ULONG write_get_ea(BYTE *dst, const char *name, int has_next) {
    ULONG nlen = (ULONG)strlen(name);
    ULONG raw = 5u + nlen + 1u;
    ULONG next = has_next ? align4(raw) : 0u;
    memcpy(dst, &next, 4);
    dst[4] = (BYTE)nlen;
    memcpy(dst + 5, name, nlen + 1u);
    if (has_next && next > raw) memset(dst + raw, 0, next - raw);
    return has_next ? next : raw;
}

static void init_nt_path(WCHAR *dst, const WCHAR *win_path, unicode_t *us) {
    wcscpy(dst, L"\\??\\");
    wcscat(dst, win_path);
    size_t n = wcslen(dst);
    us->len = (USHORT)(n * 2);
    us->max = (USHORT)((n + 1) * 2);
    us->buf = dst;
}

static void join_path(WCHAR *dst, const WCHAR *base, const WCHAR *leaf) {
    wcscpy(dst, base);
    size_t n = wcslen(dst);
    if (n > 0 && dst[n - 1] != L'\\') wcscat(dst, L"\\");
    wcscat(dst, leaf);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    GET(delete_file_t, NtDeleteFile);
    GET(lock_file_t, NtLockFile);
    GET(unlock_file_t, NtUnlockFile);
    typedef LONG (WINAPI *query_info_t)(HANDLE, void *, void *, ULONG, ULONG);
    GET(query_info_t, NtQueryInformationFile);
    GET(query_ea_t, NtQueryEaFile);
    GET(set_ea_t, NtSetEaFile);
    GET(set_vol_t, NtSetVolumeInformationFile);

    WCHAR tmp[MAX_PATH], root_dir[MAX_PATH], data_path[MAX_PATH], sub_dir[MAX_PATH], child_path[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, tmp));
    join_path(root_dir, tmp, L"nt_io_files_dir");
    CHECK(CreateDirectoryW(root_dir, NULL));
    join_path(data_path, root_dir, L"data.bin");
    join_path(sub_dir, root_dir, L"sub");
    join_path(child_path, sub_dir, L"child.txt");

    HANDLE a = CreateFileW(
        data_path, GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, CREATE_ALWAYS, 0, NULL
    );
    CHECK(a != INVALID_HANDLE_VALUE);
    DWORD wrote = 0;
    static const char payload[] = "0123456789abcdef";
    CHECK(WriteFile(a, payload, 16, &wrote, NULL) && wrote == 16);

    HANDLE b = CreateFileW(
        data_path, GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0, NULL
    );
    HANDLE ro = CreateFileW(
        data_path, GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0, NULL
    );
    HANDLE wo = CreateFileW(
        data_path, GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0, NULL
    );
    HANDLE meta = CreateFileW(
        data_path, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0, NULL
    );
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(b != INVALID_HANDLE_VALUE && ro != INVALID_HANDLE_VALUE &&
          wo != INVALID_HANDLE_VALUE && meta != INVALID_HANDLE_VALUE && ev);

    /* NtLockFile / NtUnlockFile: ABI, Win64 stack slots 9/10, IOSB, shared range table */
    LONGLONG off = 4, len = 6;
    ULONG zkey = 0, nzkey = 5;
    BYTE raw_iosb[18];
    iosb_t io;
    memset(raw_iosb, 0xcc, sizeof(raw_iosb));
    CHECK((ULONG)NtUnlockFile(a, NULL, &off, &len, NULL) == 0xc0000005u);
    CHECK((ULONG)NtLockFile(meta, NULL, NULL, NULL, raw_iosb + 1, &off, &len, NULL, 1, 1) == 0xc0000022u);
    CHECK(raw_iosb[1] == 0xcc && raw_iosb[16] == 0xcc);
    CHECK((ULONG)NtLockFile(a, NULL, NULL, NULL, raw_iosb + 1, &off, &len, &nzkey, 1, 1) == 0xc00000bbu);

    CHECK((ULONG)NtUnlockFile(a, raw_iosb + 1, &off, &len, &zkey) == 0xc000007eu);
    memcpy(&io, raw_iosb + 1, sizeof(io));
    CHECK((ULONG)io.status == 0xc000007eu && io.info == 0 && raw_iosb[0] == 0xcc && raw_iosb[17] == 0xcc);

    SetLastError(0x5432);
    CHECK(NtLockFile(a, ev, NULL, NULL, raw_iosb + 1, &off, &len, &zkey, 1, 1) == 0);
    CHECK(GetLastError() == 0x5432);
    memcpy(&io, raw_iosb + 1, sizeof(io));
    CHECK(io.status == 0 && io.info == 0 && WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);

    BYTE rbuf[4];
    DWORD got = 0;
    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    ov.Offset = 4;
    CHECK(!ReadFile(b, rbuf, 4, &got, &ov) && GetLastError() == ERROR_LOCK_VIOLATION);
    CHECK((ULONG)NtLockFile(b, NULL, NULL, NULL, raw_iosb + 1, &off, &len, NULL, 1, 0) == 0xc0000055u);
    CHECK((ULONG)NtUnlockFile(b, raw_iosb + 1, &off, &len, NULL) == 0xc000007eu);
    /* A queued lock owns a 16-byte IOSB, not a Win32 OVERLAPPED.
       Cancel by the real IOSB and then grant the next request on unlock. */
    typedef LONG (WINAPI *cancel_t)(HANDLE, const void *, void *);
    GET(cancel_t, NtCancelIoFileEx);
    HANDLE waiter = CreateFileW(data_path, GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, NULL);
    CHECK(waiter != INVALID_HANDLE_VALUE);
    BYTE queued[18];
    memset(queued, 0x5a, sizeof(queued));
    CHECK(NtLockFile(waiter, ev, NULL, NULL, queued+1, &off, &len, NULL, 0, 1) == 0x103);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);
    CHECK((ULONG)NtCancelIoFileEx(waiter, queued+2, raw_iosb+1) == 0xc0000225u);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);
    CHECK(!NtCancelIoFileEx(waiter, queued+1, raw_iosb+1));
    CHECK(WaitForSingleObject(ev, 2000) == WAIT_OBJECT_0);
    memcpy(&io, queued+1, sizeof(io));
    CHECK((ULONG)io.status == 0xc0000120u && io.info == 0);
    CHECK(NtLockFile(waiter, ev, NULL, NULL, queued+1, &off, &len, NULL, 0, 1) == 0x103);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);
    CHECK(NtUnlockFile(a, raw_iosb + 1, &off, &len, NULL) == 0);
    CHECK(WaitForSingleObject(ev, 2000) == WAIT_OBJECT_0);
    memcpy(&io, queued+1, sizeof(io));
    CHECK(io.status == 0 && io.info == 0 && queued[0] == 0x5a && queued[17] == 0x5a);
    CHECK(!NtUnlockFile(waiter, raw_iosb+1, &off, &len, NULL));
    CHECK(CloseHandle(waiter));

    /* Separate Win64 stack slots 9 (fail_immediately=1) and 10 (exclusive=0): shared locks coexist */
    CHECK(NtLockFile(a, NULL, NULL, NULL, raw_iosb + 1, &off, &len, NULL, 1, 0) == 0);
    CHECK(NtLockFile(b, NULL, NULL, NULL, raw_iosb + 1, &off, &len, NULL, 1, 0) == 0);
    CHECK((ULONG)NtLockFile(b, NULL, NULL, NULL, raw_iosb + 1, &off, &len, NULL, 1, 1) == 0xc0000055u);
    CHECK(NtUnlockFile(a, raw_iosb + 1, &off, &len, NULL) == 0);
    CHECK(NtUnlockFile(b, raw_iosb + 1, &off, &len, NULL) == 0);

    /* NtQueryEaFile / NtSetEaFile: handle checks, zeroing, cursor, Win64 stack slot 9 restart, EaList */
    BYTE ea_out[130];
    memset(ea_out, 0xdd, sizeof(ea_out));
    memset(raw_iosb, 0xaa, sizeof(raw_iosb));
    CHECK((ULONG)NtQueryEaFile(INVALID_HANDLE_VALUE, raw_iosb + 1, ea_out + 1, 64, 1, NULL, 0, NULL, 0) == 0xc0000024u);
    CHECK(raw_iosb[1] == 0xaa && ea_out[1] == 0xdd);
    CHECK((ULONG)NtQueryEaFile((HANDLE)(ULONG_PTR)0xdeadbeef, raw_iosb + 1, ea_out + 1, 64, 1, NULL, 0, NULL, 0) == 0xc0000008u);
    CHECK((ULONG)NtQueryEaFile(ro, raw_iosb + 1, ea_out + 1, 16, 1, NULL, 0, NULL, 0) == 0xc0000052u);
    CHECK(raw_iosb[1] == 0xaa && ea_out[1] == 0 && ea_out[16] == 0 && ea_out[17] == 0xdd);

    BYTE set_buf[80];
    ULONG p1 = write_full_ea(set_buf + 1, 0x80, "alpha", "one", 1);
    ULONG p2 = write_full_ea(set_buf + 1 + p1, 0x00, "beta", "two2", 0);
    CHECK((ULONG)NtSetEaFile(ro, raw_iosb + 1, set_buf + 1, p1 + p2) == 0xc0000022u);
    CHECK((ULONG)NtQueryEaFile(wo, raw_iosb + 1, ea_out + 1, 64, 1, NULL, 0, NULL, 0) == 0xc0000022u);
    CHECK(NtSetEaFile(a, raw_iosb + 1, set_buf + 1, p1 + p2) == 0);
    memcpy(&io, raw_iosb + 1, sizeof(io));
    CHECK(io.status == 0 && io.info == 0);

    BYTE file_info[1025];
    ULONG packed;
    CHECK(!NtQueryInformationFile(b, raw_iosb + 1, file_info + 1, 4, 7));
    memcpy(&packed, file_info + 1, 4);
    CHECK(packed == p1 + p2);
    CHECK(!NtQueryInformationFile(b, raw_iosb + 1, file_info + 1, 1024, 18));
    memcpy(&packed, file_info + 73, 4);
    CHECK(packed == p1 + p2);

    CHECK((ULONG)NtQueryEaFile(b, raw_iosb + 1, ea_out + 1, 4, 1, NULL, 0, NULL, 0) == 0xc0000023u);
    CHECK(NtQueryEaFile(b, raw_iosb + 1, ea_out + 1, 64, 1, NULL, 0, NULL, 0) == 0);
    CHECK(ea_out[1 + 4] == 0x80 && !memcmp(ea_out + 1 + 8, "ALPHA\0one", 9));
    CHECK(NtQueryEaFile(b, raw_iosb + 1, ea_out + 1, 64, 1, NULL, 0, NULL, 0) == 0);
    CHECK(ea_out[1 + 4] == 0 && !memcmp(ea_out + 1 + 8, "BETA\0two2", 9));
    CHECK((ULONG)NtQueryEaFile(b, raw_iosb + 1, ea_out + 1, 64, 1, NULL, 0, NULL, 0) == 0x80000012u);

    /* RestartScan=1 in Win64 stack slot 9 enumerates both entries in one buffer */
    CHECK(NtQueryEaFile(b, raw_iosb + 1, ea_out + 1, 64, 0, NULL, 0, NULL, 1) == 0);
    ULONG next_off = 0;
    memcpy(&next_off, ea_out + 1, 4);
    CHECK(next_off == 20 && !memcmp(ea_out + 1 + next_off + 8, "BETA\0two2", 9));

    /* Filtered EaList query including missing entry (EaValueLength == 0) */
    BYTE get_buf[48];
    ULONG g1 = write_get_ea(get_buf + 1, "beta", 1);
    ULONG g2 = write_get_ea(get_buf + 1 + g1, "none", 0);
    CHECK(NtQueryEaFile(b, raw_iosb + 1, ea_out + 1, 64, 0, get_buf + 1, g1 + g2, NULL, 0) == 0);
    memcpy(&next_off, ea_out + 1, 4);
    USHORT miss_len = 99;
    memcpy(&miss_len, ea_out + 1 + next_off + 6, 2);
    CHECK(!memcmp(ea_out + 1 + 8, "BETA\0two2", 9) && !memcmp(ea_out + 1 + next_off + 8, "NONE\0", 5) && miss_len == 0);

    /* Delete ALPHA with zero value length and verify file data stayed intact */
    ULONG del_len = write_full_ea(set_buf + 1, 0, "alpha", "", 0);
    CHECK(NtSetEaFile(a, raw_iosb + 1, set_buf + 1, del_len) == 0);
    ULONG idx2 = 2;
    CHECK((ULONG)NtQueryEaFile(b, raw_iosb + 1, ea_out + 1, 64, 1, NULL, 0, &idx2, 0) == 0xc0000051u);

    char check_data[16] = {0};
    ov.Offset = 0;
    CHECK(ReadFile(b, check_data, 16, &got, &ov) && got == 16 && !memcmp(check_data, payload, 16));

    /* NtSetVolumeInformationFile: guest virtual label, access and class checks */
    WCHAR orig_label[64] = {0}, cur_label[64] = {0};
    CHECK(GetVolumeInformationW(NULL, orig_label, 64, NULL, NULL, NULL, NULL, 0));
    BYTE vol_buf[80];
    static const WCHAR new_label[] = L"NTIOVOL";
    ULONG lbl_bytes = (ULONG)(wcslen(new_label) * sizeof(WCHAR));
    memcpy(vol_buf + 1, &lbl_bytes, 4);
    memcpy(vol_buf + 5, new_label, lbl_bytes);
    CHECK((ULONG)NtSetVolumeInformationFile(ro, raw_iosb + 1, vol_buf + 1, 4 + lbl_bytes, 2) == 0xc0000022u);
    CHECK((ULONG)NtSetVolumeInformationFile(a, raw_iosb + 1, vol_buf + 1, 4 + lbl_bytes, 3) == 0xc0000003u);
    CHECK((ULONG)NtSetVolumeInformationFile(a, raw_iosb + 1, vol_buf + 1, 4 + lbl_bytes, 6) == 0xc00000bbu);
    SetLastError(0x7654);
    CHECK(NtSetVolumeInformationFile(a, raw_iosb + 1, vol_buf + 1, 4 + lbl_bytes, 2) == 0);
    CHECK(GetLastError() == 0x7654);
    CHECK(GetVolumeInformationW(NULL, cur_label, 64, NULL, NULL, NULL, NULL, 0));
    CHECK(!wcscmp(cur_label, new_label));

    static const WCHAR bad_label[] = L"BAD*LBL";
    ULONG bad_bytes = (ULONG)(wcslen(bad_label) * sizeof(WCHAR));
    memcpy(vol_buf + 1, &bad_bytes, 4);
    memcpy(vol_buf + 5, bad_label, bad_bytes);
    CHECK((ULONG)NtSetVolumeInformationFile(a, raw_iosb + 1, vol_buf + 1, 4 + bad_bytes, 2) == 0xc0000086u);

    ULONG orig_bytes = (ULONG)(wcslen(orig_label) * sizeof(WCHAR));
    memcpy(vol_buf + 1, &orig_bytes, 4);
    memcpy(vol_buf + 5, orig_label, orig_bytes);
    CHECK(NtSetVolumeInformationFile(a, raw_iosb + 1, vol_buf + 1, 4 + orig_bytes, 2) == 0);

    /* NtDeleteFile: sharing violation, file delete, non-empty dir, RootDirectory relative delete, dir delete */
    WCHAR nt_buf[MAX_PATH + 8];
    unicode_t us;
    oa_t oa = { sizeof(oa), NULL, &us, 0x40, NULL, NULL };
    CHECK((ULONG)NtDeleteFile(NULL) == 0xc0000005u);
    init_nt_path(nt_buf, data_path, &us);
    CHECK((ULONG)NtDeleteFile(&oa) == 0xc0000043u);

    CHECK(CloseHandle(ev) && CloseHandle(meta) && CloseHandle(wo) && CloseHandle(ro) && CloseHandle(b) && CloseHandle(a));
    CHECK(NtDeleteFile(&oa) == 0);
    CHECK((ULONG)NtDeleteFile(&oa) == 0xc0000034u);

    CHECK(CreateDirectoryW(sub_dir, NULL));
    HANDLE ch = CreateFileW(child_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(ch != INVALID_HANDLE_VALUE && CloseHandle(ch));
    init_nt_path(nt_buf, sub_dir, &us);
    CHECK((ULONG)NtDeleteFile(&oa) == 0xc0000101u);

    HANDLE dh = CreateFileW(sub_dir, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                            NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    CHECK(dh != INVALID_HANDLE_VALUE);
    WCHAR rel_name[] = L"child.txt";
    unicode_t rel_us = { sizeof(rel_name) - 2, sizeof(rel_name), rel_name };
    oa_t rel_oa = { sizeof(rel_oa), dh, &rel_us, 0x40, NULL, NULL };
    CHECK(NtDeleteFile(&rel_oa) == 0);
    CHECK(CloseHandle(dh));
    CHECK(NtDeleteFile(&oa) == 0);

    init_nt_path(nt_buf, root_dir, &us);
    CHECK(NtDeleteFile(&oa) == 0);

    puts("PASS nt_io_files");
    return 0;
}
