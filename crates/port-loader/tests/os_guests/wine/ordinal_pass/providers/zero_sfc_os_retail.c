// Dynamic Win64 guest test for verified guest-local sfc_os.dll retail exports:
//   BeginFileMapEnumeration (retail ord #1, RVA 0x11a0 -> servicingcommon!0x6a940)
//   CloseFileMapEnumeration (retail ord #2, RVA 0x12f0 -> servicingcommon!0x6ad30)
//   GetNextFileMapContent   (retail ord #3, RVA 0x1210 -> servicingcommon!0x6ad70)
// Cross-checks Win64 parameter validation, pre-validation zeroing of outputs,
// PAGE_NOACCESS / PAGE_READONLY pointer safety, missing/empty/corrupt FileMaps
// handling, genuine PcmH v1 .cdf-ms parsing across compact/full TOC & Table 0
// encodings, "." entry skipping, subdirectory skipping, root kinds 0/1/2,
// two-call buffer sizing without cursor advance, unaligned output buffers,
// LastError preservation on success, and handle lifecycle.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

typedef BOOL (WINAPI *fn_BeginFileMapEnumeration)(DWORD, LPCWSTR, HANDLE *);
typedef BOOL (WINAPI *fn_GetNextFileMapContent)(DWORD, HANDLE, SIZE_T, LPVOID, SIZE_T *);
typedef BOOL (WINAPI *fn_CloseFileMapEnumeration)(HANDLE);

static void put_u16_le(BYTE *p, uint16_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put_u32_le(BYTE *p, uint32_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
    p[2] = (BYTE)((v >> 16) & 0xFFu);
    p[3] = (BYTE)((v >> 24) & 0xFFu);
}

static uint64_t get_u64_le(const BYTE *p) {
    uint64_t v = 0;
    for (int i = 0; i < 8; ++i) {
        v |= ((uint64_t)p[i]) << (i * 8);
    }
    return v;
}

static void wstr_copy(WCHAR *dst, size_t cap, const WCHAR *src) {
    size_t i = 0;
    while (src[i] != 0 && i + 1 < cap) {
        dst[i] = src[i];
        ++i;
    }
    dst[i] = 0;
}

static void wstr_append(WCHAR *dst, size_t cap, const WCHAR *src) {
    size_t len = wcslen(dst);
    size_t i = 0;
    while (src[i] != 0 && len + i + 1 < cap) {
        dst[len + i] = src[i];
        ++i;
    }
    dst[len + i] = 0;
}

static void wstr_append_hex32(WCHAR *dst, size_t cap, DWORD val) {
    static const WCHAR hex[16] = {
        L'0', L'1', L'2', L'3', L'4', L'5', L'6', L'7',
        L'8', L'9', L'a', L'b', L'c', L'd', L'e', L'f'
    };
    WCHAR tmp[9];
    for (int i = 0; i < 8; ++i) {
        tmp[i] = hex[(val >> ((7 - i) * 4)) & 0xFu];
    }
    tmp[8] = 0;
    wstr_append(dst, cap, tmp);
}

static void wstr_strip_trailing_slashes(WCHAR *s) {
    size_t len = wcslen(s);
    while (len > 0 && s[len - 1] == L'\\') {
        s[--len] = 0;
    }
}

static int write_all_bytes(const WCHAR *path, const BYTE *data, DWORD len) {
    HANDLE f = CreateFileW(
        path,
        GENERIC_WRITE,
        0,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (f == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(f, data, len, &written, NULL);
    CloseHandle(f);
    return ok && written == len;
}

// Builds a genuine PcmH v1 .cdf-ms FileMap binary blob in out[0..cap].
static DWORD build_cdf_v1(
    BYTE *out,
    DWORD cap,
    const char *map_dir,
    int has_root_kind,
    uint32_t root_kind,
    const char *const *entries,
    uint32_t entry_count,
    BYTE toc_flags,
    BYTE t0_flags
) {
    const char *strs[16];
    uint32_t str_count = 0;
    uint32_t dir_str_id = 0xFFFFFFFFu;
    uint32_t entry_ids[16];

    if (map_dir != NULL) {
        dir_str_id = str_count;
        strs[str_count++] = map_dir;
    }
    for (uint32_t i = 0; i < entry_count; ++i) {
        entry_ids[i] = str_count;
        strs[str_count++] = entries[i];
    }

    BYTE t0_buf[256];
    DWORD t0_len = 0;
    put_u32_le(t0_buf + t0_len, (entry_count << 8) | (uint32_t)t0_flags);
    t0_len += 4;
    if ((t0_flags & 0x40u) == 0u) {
        for (uint32_t i = 0; i < entry_count; ++i) {
            put_u32_le(t0_buf + t0_len, 0x22000000u + i);
            t0_len += 4;
        }
    }
    for (uint32_t i = 0; i < entry_count; ++i) {
        if ((t0_flags & 0x10u) != 0u) {
            put_u16_le(t0_buf + t0_len, (uint16_t)entry_ids[i]);
            t0_len += 2;
        } else {
            put_u32_le(t0_buf + t0_len, entry_ids[i]);
            t0_len += 4;
        }
    }
    for (uint32_t i = 0; i < entry_count; ++i) {
        if ((t0_flags & 0x20u) != 0u) {
            put_u16_le(t0_buf + t0_len, (uint16_t)(i + 1u));
            t0_len += 2;
        } else {
            put_u32_le(t0_buf + t0_len, i + 1u);
            t0_len += 4;
        }
    }

    BYTE t1_buf[16];
    DWORD t1_len = 0;
    int has_t1 = (map_dir != NULL || has_root_kind);
    if (has_t1) {
        put_u32_le(t1_buf + t1_len, dir_str_id);
        t1_len += 4;
        if (has_root_kind) {
            put_u32_le(t1_buf + t1_len, root_kind);
            t1_len += 4;
        }
    }

    uint32_t t0_blob = str_count;
    uint32_t t1_blob = has_t1 ? (str_count + 1u) : 0xFFFFFFFFu;
    uint32_t toc_blob = has_t1 ? (str_count + 2u) : (str_count + 1u);
    uint32_t num_blobs = toc_blob + 1u;

    uint32_t toc_keys[2];
    uint32_t toc_vals[2];
    uint32_t toc_count = 0;
    toc_keys[toc_count] = 0u;
    toc_vals[toc_count] = t0_blob;
    ++toc_count;
    if (has_t1) {
        toc_keys[toc_count] = 1u;
        toc_vals[toc_count] = t1_blob;
        ++toc_count;
    }

    BYTE toc_buf[64];
    DWORD toc_len = 0;
    put_u32_le(toc_buf + toc_len, (toc_count << 8) | (uint32_t)toc_flags);
    toc_len += 4;
    for (uint32_t i = 0; i < toc_count; ++i) {
        if ((toc_flags & 0x10u) != 0u) {
            put_u16_le(toc_buf + toc_len, (uint16_t)toc_keys[i]);
            toc_len += 2;
        } else {
            put_u32_le(toc_buf + toc_len, toc_keys[i]);
            toc_len += 4;
        }
    }
    for (uint32_t i = 0; i < toc_count; ++i) {
        if ((toc_flags & 0x20u) != 0u) {
            put_u16_le(toc_buf + toc_len, (uint16_t)toc_vals[i]);
            toc_len += 2;
        } else {
            put_u32_le(toc_buf + toc_len, toc_vals[i]);
            toc_len += 4;
        }
    }

    const DWORD hdr_size = 0x54u;
    const DWORD blob_tbl_off = hdr_size;
    const DWORD str_tbl_off = blob_tbl_off + num_blobs * 8u;
    DWORD cur = str_tbl_off + str_count * 4u;
    if (cur > cap) {
        return 0;
    }

    memset(out, 0, cur);
    put_u32_le(out + 0x00, 0x486d6350u); // "PcmH"
    put_u32_le(out + 0x04, 1u);
    put_u32_le(out + 0x14, num_blobs);
    put_u32_le(out + 0x18, blob_tbl_off);
    put_u32_le(out + 0x1c, str_count);
    put_u32_le(out + 0x20, str_tbl_off);
    put_u32_le(out + 0x3c, toc_blob);

    for (uint32_t i = 0; i < str_count; ++i) {
        DWORD slen = (DWORD)strlen(strs[i]);
        if (cur + slen > cap) {
            return 0;
        }
        put_u32_le(out + blob_tbl_off + i * 8u + 0u, slen & 0x00FFFFFFu);
        put_u32_le(out + blob_tbl_off + i * 8u + 4u, cur);
        memcpy(out + cur, strs[i], slen);
        cur += slen;
        put_u32_le(out + str_tbl_off + i * 4u, i);
    }

    if (cur + t0_len > cap) return 0;
    put_u32_le(out + blob_tbl_off + t0_blob * 8u + 0u, t0_len & 0x00FFFFFFu);
    put_u32_le(out + blob_tbl_off + t0_blob * 8u + 4u, cur);
    memcpy(out + cur, t0_buf, t0_len);
    cur += t0_len;

    if (has_t1) {
        if (cur + t1_len > cap) return 0;
        put_u32_le(out + blob_tbl_off + t1_blob * 8u + 0u, t1_len & 0x00FFFFFFu);
        put_u32_le(out + blob_tbl_off + t1_blob * 8u + 4u, cur);
        memcpy(out + cur, t1_buf, t1_len);
        cur += t1_len;
    }

    if (cur + toc_len > cap) return 0;
    put_u32_le(out + blob_tbl_off + toc_blob * 8u + 0u, toc_len & 0x00FFFFFFu);
    put_u32_le(out + blob_tbl_off + toc_blob * 8u + 4u, cur);
    memcpy(out + cur, toc_buf, toc_len);
    cur += toc_len;

    return cur;
}

static int content_equals_wstr(const BYTE *record, SIZE_T record_len, const WCHAR *expected) {
    size_t exp_chars = wcslen(expected);
    uint64_t exp_bytes = (uint64_t)(exp_chars * 2u);
    if (record_len < 8u + exp_bytes) {
        return 0;
    }
    if (get_u64_le(record) != exp_bytes) {
        return 0;
    }
    for (size_t i = 0; i < exp_chars; ++i) {
        uint16_t got = (uint16_t)record[8u + i * 2u] | ((uint16_t)record[8u + i * 2u + 1u] << 8);
        if (got != (uint16_t)expected[i]) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE sfc = LoadLibraryW(L"sfc_os.dll");
    CHECK(k32 != NULL && sfc != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(sfc));

    GET(sfc, fn_BeginFileMapEnumeration, BeginFileMapEnumeration);
    GET(sfc, fn_GetNextFileMapContent, GetNextFileMapContent);
    GET(sfc, fn_CloseFileMapEnumeration, CloseFileMapEnumeration);

    /* Parameter validation and pre-zeroing of outputs. */
    SetLastError(0x1111u);
    CHECK(!pBeginFileMapEnumeration(0u, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE unaligned_h[sizeof(HANDLE) + 2];
    memset(unaligned_h, 0xAA, sizeof(unaligned_h));
    HANDLE *ph = (HANDLE *)(void *)(unaligned_h + 1);
    CHECK(!pBeginFileMapEnumeration(2u, NULL, ph));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE h_val = (HANDLE)(uintptr_t)0x1;
    memcpy(&h_val, ph, sizeof(h_val));
    CHECK(h_val == NULL);
    CHECK(unaligned_h[0] == 0xAA && unaligned_h[sizeof(HANDLE) + 1] == 0xAA);

    CHECK(!pBeginFileMapEnumeration(0x80000000u, NULL, ph));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(!pBeginFileMapEnumeration(0u, L"C", ph));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(!pBeginFileMapEnumeration(0u, L"\\??\\C:\\Windows", ph));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    /* Default guest C:\Windows\WinSxS\FileMaps does not fabricate entries. */
    HANDLE h_default = (HANDLE)(uintptr_t)0xDEAD;
    if (!pBeginFileMapEnumeration(0u, NULL, &h_default)) {
        DWORD err = GetLastError();
        CHECK(h_default == NULL);
        CHECK(err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND || err == ERROR_NO_MORE_FILES);
    } else {
        CHECK(h_default != NULL);
        CHECK(pCloseFileMapEnumeration(h_default));
    }

    /* PAGE_NOACCESS / PAGE_READONLY pointer boundary checks. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(!pBeginFileMapEnumeration(0u, NULL, (HANDLE *)(void *)pages));
    CHECK(GetLastError() == ERROR_NOACCESS);

    HANDLE h_probe = (HANDLE)(uintptr_t)0xBEEF;
    CHECK(!pBeginFileMapEnumeration(0u, (LPCWSTR)(void *)(pages + PAGE_STRIDE), &h_probe));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(h_probe == NULL);

    /* GetNextFileMapContent pre-zeroes both *pcbRequired and pvBuffer before checking args. */
    BYTE unaligned_req[sizeof(SIZE_T) + 2];
    memset(unaligned_req, 0xCC, sizeof(unaligned_req));
    SIZE_T *preq = (SIZE_T *)(void *)(unaligned_req + 1);
    BYTE scratch_buf[32];
    memset(scratch_buf, 0xDD, sizeof(scratch_buf));
    CHECK(!pGetNextFileMapContent(1u, (HANDLE)(uintptr_t)0x1234, sizeof(scratch_buf), scratch_buf, preq));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SIZE_T req_val = 99u;
    memcpy(&req_val, preq, sizeof(req_val));
    CHECK(req_val == 0u);
    CHECK(unaligned_req[0] == 0xCC && unaligned_req[sizeof(SIZE_T) + 1] == 0xCC);
    for (size_t i = 0; i < sizeof(scratch_buf); ++i) {
        CHECK(scratch_buf[i] == 0u);
    }

    CHECK(!pGetNextFileMapContent(0u, NULL, 0u, NULL, preq));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetNextFileMapContent(0u, (HANDLE)(uintptr_t)0x1234, 16u, NULL, preq));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetNextFileMapContent(0u, (HANDLE)(uintptr_t)0x1234, 0u, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetNextFileMapContent(0u, (HANDLE)(uintptr_t)0x1234, 0u, NULL, preq));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pGetNextFileMapContent(0u, (HANDLE)(uintptr_t)0x1234, 0u, NULL, (SIZE_T *)(void *)pages));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pGetNextFileMapContent(0u, (HANDLE)(uintptr_t)0x1234, 16u, pages + PAGE_STRIDE, preq));
    CHECK(GetLastError() == ERROR_NOACCESS);

    CHECK(!pCloseFileMapEnumeration(NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pCloseFileMapEnumeration((HANDLE)(uintptr_t)0x1234));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    /* Build isolated guest temp directory tree with genuine PcmH v1 FileMaps. */
    WCHAR raw_temp[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, raw_temp);
    CHECK(tlen > 0u && tlen < MAX_PATH - 64u);
    WCHAR temp_base[MAX_PATH];
    DWORD flen = GetFullPathNameW(raw_temp, MAX_PATH, temp_base, NULL);
    CHECK(flen > 0u && flen < MAX_PATH - 64u);
    wstr_strip_trailing_slashes(temp_base);

    WCHAR root_dir[MAX_PATH];
    wstr_copy(root_dir, MAX_PATH, temp_base);
    wstr_append(root_dir, MAX_PATH, L"\\sfc_fm_");
    wstr_append_hex32(root_dir, MAX_PATH, GetCurrentProcessId());
    wstr_append(root_dir, MAX_PATH, L"_");
    wstr_append_hex32(root_dir, MAX_PATH, GetTickCount());

    WCHAR win_dir[MAX_PATH];
    wstr_copy(win_dir, MAX_PATH, root_dir);
    wstr_append(win_dir, MAX_PATH, L"\\Windows");

    WCHAR winsxs_dir[MAX_PATH];
    wstr_copy(winsxs_dir, MAX_PATH, win_dir);
    wstr_append(winsxs_dir, MAX_PATH, L"\\WinSxS");

    WCHAR fm_dir[MAX_PATH];
    wstr_copy(fm_dir, MAX_PATH, winsxs_dir);
    wstr_append(fm_dir, MAX_PATH, L"\\FileMaps");

    WCHAR sub_dir[MAX_PATH];
    wstr_copy(sub_dir, MAX_PATH, fm_dir);
    wstr_append(sub_dir, MAX_PATH, L"\\ignored_sub");

    CHECK(CreateDirectoryW(root_dir, NULL));
    CHECK(CreateDirectoryW(win_dir, NULL));

    /* Missing WinSxS\FileMaps fails with file/path not found. */
    HANDLE h_enum = (HANDLE)(uintptr_t)0x77;
    CHECK(!pBeginFileMapEnumeration(0u, win_dir, &h_enum));
    CHECK(h_enum == NULL);
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND || GetLastError() == ERROR_PATH_NOT_FOUND);

    CHECK(CreateDirectoryW(winsxs_dir, NULL));
    CHECK(CreateDirectoryW(fm_dir, NULL));
    CHECK(CreateDirectoryW(sub_dir, NULL));

    /* Empty FileMaps (subdirectory only) fails with ERROR_NO_MORE_FILES. */
    CHECK(!pBeginFileMapEnumeration(0u, win_dir, &h_enum));
    CHECK(h_enum == NULL);
    CHECK(GetLastError() == ERROR_NO_MORE_FILES);

    /* Corrupt non-CDF file fails with ERROR_INVALID_PARAMETER. */
    WCHAR bad_file[MAX_PATH];
    wstr_copy(bad_file, MAX_PATH, fm_dir);
    wstr_append(bad_file, MAX_PATH, L"\\00_bad.cdf-ms");
    const BYTE bogus[] = "bad-cdf-header";
    CHECK(write_all_bytes(bad_file, bogus, (DWORD)(sizeof(bogus) - 1u)));
    CHECK(!pBeginFileMapEnumeration(0u, win_dir, &h_enum));
    CHECK(h_enum == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(DeleteFileW(bad_file));

    /* Write 3 valid PcmH v1 .cdf-ms files covering compact/full/mixed encodings and root kinds 1, 2, 0. */
    BYTE cdf_buf[1024];
    WCHAR f1_path[MAX_PATH], f2_path[MAX_PATH], f3_path[MAX_PATH];
    wstr_copy(f1_path, MAX_PATH, fm_dir);
    wstr_append(f1_path, MAX_PATH, L"\\01_sys.cdf-ms");
    wstr_copy(f2_path, MAX_PATH, fm_dir);
    wstr_append(f2_path, MAX_PATH, L"\\02_drv.cdf-ms");
    wstr_copy(f3_path, MAX_PATH, fm_dir);
    wstr_append(f3_path, MAX_PATH, L"\\03_rel.cdf-ms");

    const char *e1[] = { ".", "alpha.dll", "beta.exe" };
    DWORD n1 = build_cdf_v1(cdf_buf, sizeof(cdf_buf), "System32", 1, 1u, e1, 3u, 0x30u, 0x70u);
    CHECK(n1 > 0u && write_all_bytes(f1_path, cdf_buf, n1));

    const char *e2[] = { "gamma.dat" };
    DWORD n2 = build_cdf_v1(cdf_buf, sizeof(cdf_buf), "ProgramData", 1, 2u, e2, 1u, 0x00u, 0x00u);
    CHECK(n2 > 0u && write_all_bytes(f2_path, cdf_buf, n2));

    const char *e3[] = { "delta.bin" };
    DWORD n3 = build_cdf_v1(cdf_buf, sizeof(cdf_buf), "Relative", 1, 0u, e3, 1u, 0x10u, 0x60u);
    CHECK(n3 > 0u && write_all_bytes(f3_path, cdf_buf, n3));

    WCHAR win_dir_slash[MAX_PATH];
    wstr_copy(win_dir_slash, MAX_PATH, win_dir);
    wstr_append(win_dir_slash, MAX_PATH, L"\\");

    /* Bit 0 flag (1) is accepted and LastError is preserved on success. */
    SetLastError(0x5A5Au);
    CHECK(pBeginFileMapEnumeration(1u, win_dir_slash, &h_enum));
    CHECK(h_enum != NULL);
    CHECK(GetLastError() == 0x5A5Au);

    WCHAR exp0[MAX_PATH], exp1[MAX_PATH], exp2[MAX_PATH], exp3[MAX_PATH];
    wstr_copy(exp0, MAX_PATH, L"\\??\\");
    wstr_append(exp0, MAX_PATH, win_dir);
    wstr_append(exp0, MAX_PATH, L"\\System32\\alpha.dll");

    wstr_copy(exp1, MAX_PATH, L"\\??\\");
    wstr_append(exp1, MAX_PATH, win_dir);
    wstr_append(exp1, MAX_PATH, L"\\System32\\beta.exe");

    wstr_copy(exp2, MAX_PATH, L"\\??\\");
    wstr_append(exp2, MAX_PATH, root_dir);
    wstr_append(exp2, MAX_PATH, L"\\ProgramData\\gamma.dat");

    wstr_copy(exp3, MAX_PATH, L"Relative\\delta.bin");

    const WCHAR *expected[4] = { exp0, exp1, exp2, exp3 };

    for (size_t idx = 0; idx < 4u; ++idx) {
        /* 1) Query required size with cbBuffer=0, pvBuffer=NULL. */
        SIZE_T needed = 0u;
        CHECK(!pGetNextFileMapContent(0u, h_enum, 0u, NULL, &needed));
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        CHECK(needed >= 8u + wcslen(expected[idx]) * 2u && needed <= 512u);

        /* 2) Undersized buffer (needed - 1) zeroes buffer, returns ERROR_INSUFFICIENT_BUFFER, does not advance. */
        BYTE small_raw[520];
        memset(small_raw, 0x77, sizeof(small_raw));
        SIZE_T needed2 = 0u;
        CHECK(!pGetNextFileMapContent(0u, h_enum, needed - 1u, small_raw + 1, &needed2));
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        CHECK(needed2 == needed);
        CHECK(small_raw[0] == 0x77 && small_raw[needed] == 0x77);
        for (SIZE_T j = 0; j < needed - 1u; ++j) {
            CHECK(small_raw[1u + j] == 0u);
        }

        /* 3) Exact required size into unaligned buffer succeeds and preserves LastError. */
        BYTE rec_raw[520];
        memset(rec_raw, 0xEE, sizeof(rec_raw));
        SIZE_T out_req = 0u;
        SetLastError(0x6200u + (DWORD)idx);
        CHECK(pGetNextFileMapContent(0u, h_enum, needed, rec_raw + 1, &out_req));
        CHECK(GetLastError() == 0x6200u + (DWORD)idx);
        CHECK(out_req == needed);
        CHECK(rec_raw[0] == 0xEE && rec_raw[1u + needed] == 0xEE);
        CHECK(content_equals_wstr(rec_raw + 1, needed, expected[idx]));
    }

    /* Enumeration exhausted -> ERROR_NO_MORE_FILES. */
    SIZE_T end_req = 123u;
    CHECK(!pGetNextFileMapContent(0u, h_enum, 0u, NULL, &end_req));
    CHECK(GetLastError() == ERROR_NO_MORE_FILES);
    CHECK(end_req == 0u);

    /* Close succeeds preserving LastError; double close fails with ERROR_INVALID_HANDLE. */
    SetLastError(0x7331u);
    CHECK(pCloseFileMapEnumeration(h_enum));
    CHECK(GetLastError() == 0x7331u);
    CHECK(!pCloseFileMapEnumeration(h_enum));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    /* Clean up guest temp tree. */
    CHECK(DeleteFileW(f1_path));
    CHECK(DeleteFileW(f2_path));
    CHECK(DeleteFileW(f3_path));
    CHECK(RemoveDirectoryW(sub_dir));
    CHECK(RemoveDirectoryW(fm_dir));
    CHECK(RemoveDirectoryW(winsxs_dir));
    CHECK(RemoveDirectoryW(win_dir));
    CHECK(RemoveDirectoryW(root_dir));

    puts("PASS zero_sfc_os_retail");
    return 0;
}
